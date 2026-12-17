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

impl ClientError {
    /// The address answers, but Cloudflare has no tunnel behind it (HTTP
    /// 530, its error 1033): the room that link led to closed.
    pub fn tunnel_gone(&self) -> bool {
        match self {
            Self::Connect(err) => {
                matches!(&**err, tungstenite::Error::Http(response) if response.status().as_u16() == 530)
            }
        }
    }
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

/// [`connect`] retries network errors (DNS, refused, reset) for about this
/// long: a fresh Cloudflare Quick Tunnel hostname takes a while to exist,
/// and resolvers that saw it missing cache that answer (~65 s measured).
/// Someone opening an invite waits longer, see [`connect_waiting`].
pub const RETRY_FOR: Duration = Duration::from_secs(90);
const RETRY_EVERY: Duration = Duration::from_secs(2);
/// While retrying, one log line every this many attempts (about a minute).
const LOG_EVERY: u32 = 30;
/// A fresh Quick Tunnel name can resolve a few seconds before Cloudflare
/// routes it to the tunnel, answering HTTP 530 meanwhile (seen: ~8 s); the
/// same answer for longer means the room closed.
const TUNNEL_GRACE: Duration = Duration::from_secs(30);

/// A ping this often keeps the connection from looking idle. Proxies close
/// idle WebSockets: Cloudflare's tunnel after about 100 s, which once the
/// room was set up (no more signaling) made the server see every guest
/// leave about two minutes in, tearing their connections down.
const KEEPALIVE_EVERY: Duration = Duration::from_secs(30);

/// Whether a failed attempt, `spent` into trying, is worth another.
fn retry(err: &tungstenite::Error, spent: Duration) -> bool {
    match err {
        // DNS (the name does not exist yet), refused, reset.
        tungstenite::Error::Io(_) => true,
        tungstenite::Error::Http(response) => {
            response.status().as_u16() == 530 && spent < TUNNEL_GRACE
        }
        _ => false,
    }
}

/// Connects to `url` (e.g. `ws://127.0.0.1:8080/ws`) and spawns the reader
/// and writer tasks on the current Tokio runtime. Network errors are
/// retried for [`RETRY_FOR`].
pub async fn connect(url: &str) -> Result<(SignalingSender, SignalingReceiver), ClientError> {
    connect_waiting(url, RETRY_FOR, |_| {}).await
}

/// Like [`connect`], retrying network errors for `wait`. A Quick Tunnel's
/// address can take minutes to exist after the room opened (seen: over
/// ten). `waiting` is told, after each failed attempt, how long it has
/// been trying.
pub async fn connect_waiting(
    url: &str,
    wait: Duration,
    mut waiting: impl FnMut(Duration),
) -> Result<(SignalingSender, SignalingReceiver), ClientError> {
    let started = tokio::time::Instant::now();
    let mut attempt = 0u32;
    let socket = loop {
        attempt += 1;
        match connect_async(url).await {
            Ok((socket, _)) => break socket,
            Err(err)
                if started.elapsed() + RETRY_EVERY < wait && retry(&err, started.elapsed()) =>
            {
                if attempt % LOG_EVERY == 1 {
                    tracing::warn!(
                        attempt,
                        "signaling server not reachable yet ({err}); retrying"
                    );
                }
                waiting(started.elapsed());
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
