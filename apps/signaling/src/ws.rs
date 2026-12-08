use std::sync::{MutexGuard, PoisonError};

use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::response::Response;
use harmony_protocol::{ClientMessage, ErrorCode, PeerId, RoomId, ServerMessage};
use tokio::sync::mpsc;

use crate::AppState;
use crate::rooms::{Outbox, Rooms};

/// Largest accepted message; SDP offers with several m-lines stay well below this.
const MAX_MESSAGE_BYTES: usize = 64 * 1024;

pub async fn handler(ws: WebSocketUpgrade, State(state): State<AppState>) -> Response {
    ws.max_message_size(MAX_MESSAGE_BYTES)
        .on_upgrade(move |socket| serve(socket, state))
}

async fn serve(mut socket: WebSocket, state: AppState) {
    let (outbox, mut queue) = mpsc::unbounded_channel();
    let mut session: Option<(RoomId, PeerId)> = None;

    loop {
        tokio::select! {
            incoming = socket.recv() => {
                let text = match incoming {
                    Some(Ok(Message::Text(text))) => text,
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                    Some(Ok(_)) => continue,
                };
                if let Err(code) = handle(&state, &mut session, &outbox, text.as_str()) {
                    let _ = outbox.send(ServerMessage::Error {
                        code,
                        message: code.to_string(),
                    });
                }
            }
            Some(msg) = queue.recv() => {
                let closing = matches!(msg, ServerMessage::RoomClosed { .. });
                if closing {
                    session = None;
                }
                let Ok(json) = serde_json::to_string(&msg) else {
                    continue;
                };
                if socket.send(Message::Text(json.into())).await.is_err() || closing {
                    break;
                }
            }
        }
    }

    if let Some((room, peer)) = session {
        tracing::info!(%room, %peer, "peer disconnected");
        lock(&state).leave(&room, peer);
    }
}

fn handle(
    state: &AppState,
    session: &mut Option<(RoomId, PeerId)>,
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
    let ice_servers = state.config.ice_servers();
    let peer = lock(state).join(room.clone(), role, &name, ice_servers, outbox.clone())?;
    tracing::info!(%room, %peer, ?role, "peer joined");
    *session = Some((room, peer));
    Ok(())
}

fn lock(state: &AppState) -> MutexGuard<'_, Rooms> {
    state.rooms.lock().unwrap_or_else(PoisonError::into_inner)
}
