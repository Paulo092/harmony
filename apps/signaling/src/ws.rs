use std::sync::{Arc, MutexGuard, PoisonError};
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{RawQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use futures_util::stream::SplitSink;
use futures_util::{SinkExt, StreamExt};
use harmony_protocol::{ClientMessage, ErrorCode, PeerId, Role, RoomId, ServerMessage};
use tokio::sync::{Notify, OwnedSemaphorePermit, mpsc};

use crate::AppState;
use crate::rooms::{Outbox, Rooms};

/// Largest accepted message; SDP offers with several m-lines stay well below this.
const MAX_MESSAGE_BYTES: usize = 64 * 1024;
/// A connection that has not sent `join` by then is closed.
const JOIN_TIMEOUT: Duration = Duration::from_secs(10);
/// A connection that takes longer than this to take one message is closed.
const SEND_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the closing message may take.
const GOODBYE_TIMEOUT: Duration = Duration::from_secs(2);

pub async fn handler(
    ws: WebSocketUpgrade,
    RawQuery(query): RawQuery,
    State(state): State<AppState>,
) -> Response {
    let Ok(permit) = state.connections.clone().try_acquire_owned() else {
        tracing::warn!("too many connections; refusing one");
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let may_host = state.config.may_host(key(query.as_deref()));
    ws.max_message_size(MAX_MESSAGE_BYTES)
        .on_upgrade(move |socket| serve(socket, state, may_host, permit))
}

/// The `key` in `?key=…`, if any.
fn key(query: Option<&str>) -> Option<&str> {
    query?.split('&').find_map(|pair| pair.strip_prefix("key="))
}

async fn serve(socket: WebSocket, state: AppState, may_host: bool, _permit: OwnedSemaphorePermit) {
    let (outbox, queue, full) = Outbox::new();
    let (sink, mut stream) = socket.split();
    // Writing apart from reading: a peer that does not read must not stop
    // us from reading it, or from seeing that its queue is full.
    let stop = Arc::new(Notify::new());
    let mut writer = tokio::spawn(write(sink, queue, stop.clone()));
    let mut session: Option<(RoomId, PeerId)> = None;
    let join_by = tokio::time::Instant::now() + JOIN_TIMEOUT;

    loop {
        tokio::select! {
            incoming = stream.next() => {
                let text = match incoming {
                    Some(Ok(Message::Text(text))) => text,
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                    Some(Ok(_)) => continue,
                };
                let handled = handle(&state, &mut session, may_host, &outbox, text.as_str());
                if let Err(code) = handled {
                    outbox.push(ServerMessage::Error {
                        code,
                        message: code.to_string(),
                    });
                }
            }
            // Room closed (after telling the peer), or the peer stopped reading.
            _ = &mut writer => break,
            () = full.notified() => {
                tracing::warn!(?session, "connection not reading its messages; closing it");
                break;
            }
            () = tokio::time::sleep_until(join_by), if session.is_none() => {
                tracing::info!("connection sent no join in time; closing it");
                break;
            }
        }
    }

    // Let the writer say goodbye, but not wait on a peer that does not read.
    stop.notify_one();
    if tokio::time::timeout(GOODBYE_TIMEOUT, &mut writer)
        .await
        .is_err()
    {
        writer.abort();
    }
    if let Some((room, peer)) = session {
        tracing::info!(%room, %peer, "peer disconnected");
        lock(&state).leave(&room, peer);
    }
}

/// Writes the queue to the connection until the room closes, the
/// connection fails, the peer leaves a message unread for too long, or
/// `stop` (we are closing it).
async fn write(
    mut sink: SplitSink<WebSocket, Message>,
    mut queue: mpsc::Receiver<ServerMessage>,
    stop: Arc<Notify>,
) {
    loop {
        let msg = tokio::select! {
            msg = queue.recv() => match msg {
                Some(msg) => msg,
                None => break,
            },
            () = stop.notified() => break,
        };
        let closing = matches!(msg, ServerMessage::RoomClosed { .. });
        let Ok(json) = serde_json::to_string(&msg) else {
            continue;
        };
        let sent = tokio::time::timeout(SEND_TIMEOUT, sink.send(Message::Text(json.into()))).await;
        if !matches!(sent, Ok(Ok(()))) {
            tracing::warn!("connection not reading its messages; closing it");
            return;
        }
        if closing {
            break;
        }
    }
    // A proper goodbye; fails harmlessly if the other side already left.
    let _ = tokio::time::timeout(GOODBYE_TIMEOUT, sink.send(Message::Close(None))).await;
}

fn handle(
    state: &AppState,
    session: &mut Option<(RoomId, PeerId)>,
    may_host: bool,
    outbox: &Outbox,
    text: &str,
) -> Result<(), ErrorCode> {
    let msg: ClientMessage = serde_json::from_str(text).map_err(|_| ErrorCode::InvalidMessage)?;
    if let Some((room, peer)) = session {
        // relay() rejects a second join with AlreadyJoined.
        return lock(state).relay(room, *peer, msg);
    }
    let ClientMessage::Join { room, role, name } = msg else {
        return Err(ErrorCode::NotJoined);
    };
    if role == Role::Host && !may_host {
        // This server only holds the room of whoever started it: to anyone
        // else, other rooms simply do not exist.
        return Err(ErrorCode::RoomNotFound);
    }
    let ice_servers = state.config.ice_servers();
    let peer = lock(state).join(room.clone(), role, &name, ice_servers, outbox.clone())?;
    tracing::info!(%room, %peer, ?role, "peer joined");
    *session = Some((room, peer));
    Ok(())
}

fn lock(state: &AppState) -> MutexGuard<'_, Rooms> {
    state.rooms.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_key() {
        assert_eq!(key(Some("key=abc")), Some("abc"));
        assert_eq!(key(Some("x=1&key=abc")), Some("abc"));
        assert_eq!(key(Some("x=1")), None);
        assert_eq!(key(None), None);
    }
}
