//! WebSocket client for the signaling server (feature `client`).

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::sync::mpsc;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::{self, Message};

use crate::{ClientMessage, ServerMessage};

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("could not connect to the signaling server: {0}")]
    Connect(Box<tungstenite::Error>),
}

/// Sends messages to the server. Cheap to clone and usable from any thread,
/// including GStreamer streaming threads.
#[derive(Debug, Clone)]
pub struct SignalingSender(mpsc::UnboundedSender<Outgoing>);

#[derive(Debug)]
enum Outgoing {
    Message(ClientMessage),
    Close,
}

impl SignalingSender {
    /// Queues a message. Dropped silently once the connection is gone; the
    /// receiver side reports the disconnection.
    pub fn send(&self, msg: ClientMessage) {
        let _ = self.0.send(Outgoing::Message(msg));
    }

    /// Closes the connection after the queued messages, even while clones
    /// are still around; the server then sees us leave the room.
    pub fn close(&self) {
        let _ = self.0.send(Outgoing::Close);
    }
}

/// Messages from the server. `recv` returns `None` when the connection closes.
#[derive(Debug)]
pub struct SignalingReceiver(mpsc::UnboundedReceiver<ServerMessage>);

impl SignalingReceiver {
    pub async fn recv(&mut self) -> Option<ServerMessage> {
        self.0.recv().await
    }
}

/// Network errors (DNS, refused, reset) are retried for about this long: a
/// fresh Cloudflare Quick Tunnel hostname takes a few seconds to exist, and
/// resolvers that saw it missing cache that answer (~65 s measured).
const RETRY_FOR: Duration = Duration::from_secs(90);
const RETRY_EVERY: Duration = Duration::from_secs(2);

/// A ping this often keeps the connection from looking idle. Proxies close
/// idle WebSockets: Cloudflare's tunnel after about 100 s, which once the
/// room was set up (no more signaling) made the server see every guest
/// leave about two minutes in, tearing their connections down.
const KEEPALIVE_EVERY: Duration = Duration::from_secs(30);

/// Connects to `url` (e.g. `ws://127.0.0.1:8080/ws`) and spawns the reader
/// and writer tasks on the current Tokio runtime.
pub async fn connect(url: &str) -> Result<(SignalingSender, SignalingReceiver), ClientError> {
    let attempts = RETRY_FOR.as_secs() / RETRY_EVERY.as_secs();
    let mut attempt = 1;
    let socket = loop {
        match connect_async(url).await {
            Ok((socket, _)) => break socket,
            Err(tungstenite::Error::Io(err)) if attempt < attempts => {
                tracing::warn!(
                    attempt,
                    "signaling server not reachable yet ({err}); retrying"
                );
                attempt += 1;
                tokio::time::sleep(RETRY_EVERY).await;
            }
            Err(err) => return Err(ClientError::Connect(Box::new(err))),
        }
    };
    let (mut sink, mut stream) = socket.split();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Outgoing>();
    let (in_tx, in_rx) = mpsc::unbounded_channel();

    tokio::spawn(async move {
        let mut keepalive = tokio::time::interval_at(
            tokio::time::Instant::now() + KEEPALIVE_EVERY,
            KEEPALIVE_EVERY,
        );
        loop {
            let frame = tokio::select! {
                outgoing = out_rx.recv() => match outgoing {
                    Some(Outgoing::Message(msg)) => match serde_json::to_string(&msg) {
                        Ok(json) => Message::text(json),
                        Err(_) => continue,
                    },
                    Some(Outgoing::Close) | None => break,
                },
                _ = keepalive.tick() => Message::Ping(Default::default()),
            };
            if sink.send(frame).await.is_err() {
                break;
            }
        }
        let _ = sink.close().await;
    });

    tokio::spawn(async move {
        while let Some(frame) = stream.next().await {
            match frame {
                Ok(Message::Text(text)) => match serde_json::from_str(text.as_str()) {
                    Ok(msg) => {
                        let msg: ServerMessage = msg;
                        if in_tx.send(msg.with_clean_names()).is_err() {
                            break;
                        }
                    }
                    Err(err) => tracing::warn!("ignoring unknown server message: {err}"),
                },
                Ok(Message::Close(_)) | Err(_) => break,
                Ok(_) => {}
            }
        }
    });

    Ok((SignalingSender(out_tx), SignalingReceiver(in_rx)))
}
