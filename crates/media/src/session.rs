//! Session loops shared by the command-line tools and the desktop app: join
//! the room, drive the pipeline from signaling and ICE events, and report
//! progress as events.
//!
//! The signaling server is only needed to set connections up. Once a peer is
//! connected, losing it changes nothing for the media; a session ends when
//! the direct connection itself ends (ICE `Failed`, ~30 s after the other
//! side vanishes) or when asked to stop.

use std::future::Future;

use futures_util::StreamExt;
use gst::prelude::*;
use gstreamer as gst;
use telap2p_protocol::client::{self, ClientError};
use telap2p_protocol::{
    ClientMessage, ErrorCode, PeerId, Role, RoomId, RoomIdError, ServerMessage,
    signaling_url_from_invite,
};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::ice::WebrtcIce;
use crate::receiver::{Receiver, ReceiverConfig};
use crate::sender::{Sender, SenderConfig};
use crate::{MediaError, PeerEvent, PeerLink};

/// Signaling server used when nothing else says where it is.
pub const DEFAULT_SIGNALING_URL: &str = "ws://127.0.0.1:8080/ws";

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error(transparent)]
    Signaling(#[from] ClientError),
    #[error(transparent)]
    Media(#[from] MediaError),
    #[error(transparent)]
    Link(#[from] RoomIdError),
    #[error("the signaling server refused: {code}")]
    Refused { code: ErrorCode, message: String },
    #[error("the signaling connection closed before the transmission started")]
    SignalingClosed,
    #[error("the room has no host")]
    NoHost,
    #[error("unexpected reply from the signaling server")]
    UnexpectedReply,
    #[error("pipeline error: {0}")]
    Pipeline(String),
}

// ---------------------------------------------------------------- host ----

pub struct HostSession {
    /// Signaling WebSocket URL the host itself connects to.
    pub server: String,
    /// Base URL of the shareable `https://<host>/s/<id>` invite.
    pub public_url: String,
    pub name: String,
    pub sender: SenderConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostEvent {
    /// The room exists; `invite` is the link to send to viewers.
    RoomReady {
        invite: String,
    },
    ViewerJoined {
        peer: PeerId,
        name: String,
    },
    ViewerConnected {
        peer: PeerId,
    },
    /// Temporarily unreachable; ICE may still recover.
    ViewerInterrupted {
        peer: PeerId,
    },
    ViewerLeft {
        peer: PeerId,
    },
    /// Connected viewers keep watching; nobody new can join.
    SignalingLost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostEnd {
    Stopped,
    /// No viewers left and no signaling server to bring new ones.
    Alone,
    EndOfStream,
}

/// Creates a room and shares the screen with every viewer that joins, until
/// `stop` resolves or the session cannot go on.
pub async fn run_host(
    session: HostSession,
    events: UnboundedSender<HostEvent>,
    stop: impl Future<Output = ()>,
) -> Result<HostEnd, SessionError> {
    let emit = |event| {
        let _ = events.send(event);
    };
    let (signaling, mut incoming) = client::connect(&session.server).await?;
    let room = RoomId::random()?;
    signaling.send(ClientMessage::Join {
        room: room.clone(),
        role: Role::Host,
        name: session.name.clone(),
    });

    let (peers_tx, mut peers) = unbounded_channel::<PeerEvent>();
    let mut sender = Sender::new(session.sender, signaling.clone(), peers_tx)?;
    sender.start()?;
    let mut bus = sender
        .pipeline()
        .bus()
        .ok_or_else(|| SessionError::Pipeline("pipeline has no bus".into()))?
        .stream();
    tokio::pin!(stop);

    let mut joined = false;
    let mut signaling_up = true;
    let end = loop {
        tokio::select! {
            msg = incoming.recv(), if signaling_up => match msg {
                None if joined && sender.viewer_count() > 0 => {
                    signaling_up = false;
                    tracing::warn!("signaling server gone; current viewers keep watching, nobody new can join");
                    emit(HostEvent::SignalingLost);
                }
                None => break Err(SessionError::SignalingClosed),
                Some(ServerMessage::Joined { ice_servers, .. }) => {
                    joined = true;
                    sender.set_ice_servers(&ice_servers);
                    emit(HostEvent::RoomReady { invite: room.invite_url(&session.public_url) });
                }
                Some(ServerMessage::Error { code, message }) if !joined => {
                    break Err(SessionError::Refused { code, message });
                }
                Some(ServerMessage::Error { code, message }) => {
                    tracing::warn!(?code, "server error: {message}");
                }
                Some(other) => {
                    match &other {
                        ServerMessage::PeerJoined { peer_id, name } => emit(HostEvent::ViewerJoined {
                            peer: *peer_id,
                            name: name.clone(),
                        }),
                        ServerMessage::PeerLeft { peer_id, .. } => {
                            emit(HostEvent::ViewerLeft { peer: *peer_id });
                        }
                        _ => {}
                    }
                    if let Err(err) = sender.handle(&other) {
                        tracing::warn!("{err}");
                    }
                }
            },
            Some(PeerEvent { peer, link }) = peers.recv() => match link {
                PeerLink::Connected => emit(HostEvent::ViewerConnected { peer }),
                PeerLink::Disconnected => {
                    tracing::warn!(%peer, "viewer connection interrupted; waiting for it to recover");
                    emit(HostEvent::ViewerInterrupted { peer });
                }
                PeerLink::Failed => {
                    tracing::info!(%peer, "viewer connection lost");
                    emit(HostEvent::ViewerLeft { peer });
                    if !signaling_up && sender.viewer_count() <= 1 {
                        // Last viewer: stopping the whole pipeline below tears
                        // it down; an async removal would race with the exit.
                        break Ok(HostEnd::Alone);
                    }
                    sender.remove_viewer(peer);
                }
            },
            Some(msg) = bus.next() => match bus_outcome(&msg) {
                BusOutcome::Continue => {}
                BusOutcome::Eos => break Ok(HostEnd::EndOfStream),
                BusOutcome::Error(err) => break Err(SessionError::Pipeline(err)),
            },
            () = &mut stop => break Ok(HostEnd::Stopped),
        }
    };

    tracing::info!(viewers = sender.viewer_count(), "stopping");
    sender.stop();
    end
}

// -------------------------------------------------------------- viewer ----

pub struct ViewerSession {
    /// `telap2p://sala/<id>`, `https://<host>/s/<id>` or a bare room id.
    pub link: String,
    /// Explicit signaling URL; see [`signaling_url_for`] for the default.
    pub server: Option<String>,
    pub name: String,
    pub receiver: ReceiverConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewerEvent {
    Joined {
        host_name: String,
    },
    Connected,
    /// Temporarily unreachable; ICE may still recover.
    Interrupted,
    /// The transmission continues over the direct connection.
    SignalingLost,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewerEnd {
    Stopped,
    /// The host ended the room (`room-closed`).
    RoomClosed {
        reason: String,
    },
    /// The direct connection to the host is gone.
    ConnectionLost,
    EndOfStream,
}

/// Signaling server for a viewer: the explicit `server`, else the one implied
/// by an `https` invite, else `$TELAP2P_SIGNALING_URL`, else the local default.
pub fn signaling_url_for(link: &str, server: Option<&str>) -> String {
    server
        .map(str::to_owned)
        .or_else(|| signaling_url_from_invite(link))
        .or_else(|| std::env::var("TELAP2P_SIGNALING_URL").ok())
        .unwrap_or_else(|| DEFAULT_SIGNALING_URL.into())
}

/// Joins the room in `session.link` and plays the host's screen and audio
/// until `stop` resolves or the transmission ends.
pub async fn run_viewer(
    session: ViewerSession,
    events: UnboundedSender<ViewerEvent>,
    stop: impl Future<Output = ()>,
) -> Result<ViewerEnd, SessionError> {
    let emit = |event| {
        let _ = events.send(event);
    };
    let room = RoomId::from_link(&session.link)?;
    let server = signaling_url_for(&session.link, session.server.as_deref());
    tracing::info!(%server, "signaling server");

    let (signaling, mut incoming) = client::connect(&server).await?;
    signaling.send(ClientMessage::Join {
        room,
        role: Role::Viewer,
        name: session.name.clone(),
    });

    let (host, ice_servers) = match incoming.recv().await {
        Some(ServerMessage::Joined {
            peers, ice_servers, ..
        }) => {
            let host = peers
                .iter()
                .find(|p| p.role == Role::Host)
                .ok_or(SessionError::NoHost)?;
            tracing::info!(host = %host.name, "joined room");
            emit(ViewerEvent::Joined {
                host_name: host.name.clone(),
            });
            (host.peer_id, ice_servers)
        }
        Some(ServerMessage::Error { code, message }) => {
            return Err(SessionError::Refused { code, message });
        }
        None => return Err(SessionError::SignalingClosed),
        Some(_) => return Err(SessionError::UnexpectedReply),
    };

    let (peers_tx, mut peers) = unbounded_channel::<PeerEvent>();
    let mut receiver = Receiver::new(
        host,
        &WebrtcIce::from_servers(&ice_servers),
        &session.receiver,
        signaling.clone(),
        peers_tx,
    )?;
    receiver.start()?;
    let mut bus = receiver
        .pipeline()
        .bus()
        .ok_or_else(|| SessionError::Pipeline("pipeline has no bus".into()))?
        .stream();
    tokio::pin!(stop);

    let mut signaling_up = true;
    // `connected`: ever connected; `link_up`: connected right now.
    let mut connected = false;
    let mut link_up = false;
    let end = loop {
        tokio::select! {
            msg = incoming.recv(), if signaling_up => match msg {
                None if connected => {
                    signaling_up = false;
                    tracing::warn!("signaling server gone; the transmission continues (direct connection)");
                    emit(ViewerEvent::SignalingLost);
                }
                None => break Err(SessionError::SignalingClosed),
                Some(ServerMessage::RoomClosed { reason }) => break Ok(ViewerEnd::RoomClosed { reason }),
                Some(ServerMessage::Error { code, message }) => {
                    tracing::warn!(?code, "server error: {message}");
                }
                Some(other) => {
                    if let Err(err) = receiver.handle(&other) {
                        tracing::warn!("{err}");
                    }
                }
            },
            Some(PeerEvent { link, .. }) = peers.recv() => match link {
                // ICE reports both `connected` and `completed`.
                PeerLink::Connected if !link_up => {
                    connected = true;
                    link_up = true;
                    emit(ViewerEvent::Connected);
                }
                PeerLink::Connected => {}
                PeerLink::Disconnected => {
                    link_up = false;
                    tracing::warn!("connection to the host interrupted; waiting for it to recover");
                    emit(ViewerEvent::Interrupted);
                }
                PeerLink::Failed => break Ok(ViewerEnd::ConnectionLost),
            },
            Some(msg) = bus.next() => match bus_outcome(&msg) {
                BusOutcome::Continue => {}
                BusOutcome::Eos => break Ok(ViewerEnd::EndOfStream),
                BusOutcome::Error(err) => break Err(SessionError::Pipeline(err)),
            },
            () = &mut stop => break Ok(ViewerEnd::Stopped),
        }
    };

    receiver.stop();
    end
}

// ------------------------------------------------------------- helpers ----

enum BusOutcome {
    Continue,
    Eos,
    Error(String),
}

fn bus_outcome(msg: &gst::Message) -> BusOutcome {
    match msg.view() {
        gst::MessageView::Error(err) => BusOutcome::Error(format!(
            "{} (from {:?}: {:?})",
            err.error(),
            err.src().map(|s| s.path_string()),
            err.debug()
        )),
        gst::MessageView::Warning(w) => {
            tracing::warn!("{} ({:?})", w.error(), w.debug());
            BusOutcome::Continue
        }
        gst::MessageView::Eos(_) => BusOutcome::Eos,
        _ => BusOutcome::Continue,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn viewer_signaling_url_precedence() {
        let invite = format!("https://abc.trycloudflare.com/s/{ID}");
        assert_eq!(signaling_url_for(&invite, Some("ws://x/ws")), "ws://x/ws");
        assert_eq!(
            signaling_url_for(&invite, None),
            "wss://abc.trycloudflare.com/ws"
        );
    }
}
