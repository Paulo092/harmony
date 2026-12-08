//! Session loops shared by the command-line tools and the desktop app: join
//! the room, drive the pipeline from signaling and ICE events, and report
//! progress as events.
//!
//! Voice chat runs inside both sessions: they take [`VoiceControl`] commands
//! (mute, volumes) and report [`VoiceEvent`]s (who is speaking, who muted).
//!
//! The signaling server is only needed to set connections up. Once a peer is
//! connected, losing it changes nothing for the media; a session ends when
//! the direct connection itself ends (ICE `Failed`, ~30 s after the other
//! side vanishes) or when asked to stop.

use std::collections::HashSet;
use std::future::Future;

use futures_util::StreamExt;
use gst::prelude::*;
use gstreamer as gst;
use harmony_protocol::client::{self, ClientError};
use harmony_protocol::{
    ClientMessage, ErrorCode, PeerId, Role, RoomId, RoomIdError, ServerMessage,
    signaling_url_from_invite,
};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::ice::WebrtcIce;
use crate::receiver::{Receiver, ReceiverConfig};
use crate::sender::{Sender, SenderConfig};
use crate::voice::{Speaker, SpeakingTracker};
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

// --------------------------------------------------------------- voice ----

/// Commands from the user while a session runs.
#[derive(Debug, Clone, PartialEq)]
pub enum VoiceControl {
    /// Own microphone.
    SetMuted(bool),
    /// Someone's voice volume, 0.0–2.0 (1.0 is unchanged).
    SetVolume { peer: PeerId, volume: f64 },
    /// Viewer only: the transmission's audio, 0.0–2.0.
    SetTransmissionVolume(f64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceEvent {
    /// Started or stopped speaking (measured locally from the audio level).
    Speaking { who: Speaker, speaking: bool },
    /// Someone else muted or unmuted their microphone.
    Muted { peer: PeerId, muted: bool },
}

/// Voice state shared by both session loops.
struct VoiceState {
    muted: bool,
    speaking: SpeakingTracker,
}

impl VoiceState {
    fn new() -> Self {
        Self {
            muted: false,
            speaking: SpeakingTracker::default(),
        }
    }

    /// Tells a newcomer (and, harmlessly, everyone else) that we are muted;
    /// `mute` messages are not replayed by the server.
    fn greet(&self, signaling: &client::SignalingSender) {
        if self.muted {
            signaling.send(ClientMessage::Mute { muted: true });
        }
    }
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
    /// The direct connection to this viewer never opened: a network on one
    /// side blocks P2P (no TURN relay to fall back on). Followed by
    /// [`HostEvent::ViewerLeft`].
    ViewerUnreachable {
        peer: PeerId,
    },
    /// Connected viewers keep watching; nobody new can join.
    SignalingLost,
    Voice(VoiceEvent),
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
    mut controls: UnboundedReceiver<VoiceControl>,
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
    let mut voice = VoiceState::new();
    // Viewers whose direct connection opened at least once.
    let mut reached: HashSet<PeerId> = HashSet::new();
    let end = loop {
        tokio::select! {
            Some(control) = controls.recv() => match control {
                VoiceControl::SetMuted(muted) => {
                    voice.muted = muted;
                    sender.set_muted(muted);
                    signaling.send(ClientMessage::Mute { muted });
                }
                VoiceControl::SetVolume { peer, volume } => sender.set_volume(peer, volume),
                VoiceControl::SetTransmissionVolume(_) => {}
            },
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
                Some(ServerMessage::Mute { from, muted }) => {
                    emit(HostEvent::Voice(VoiceEvent::Muted { peer: from, muted }));
                }
                Some(other) => {
                    match &other {
                        ServerMessage::PeerJoined { peer_id, name } => {
                            emit(HostEvent::ViewerJoined {
                                peer: *peer_id,
                                name: name.clone(),
                            });
                            voice.greet(&signaling);
                        }
                        ServerMessage::PeerLeft { peer_id, .. } => {
                            voice.speaking.forget(*peer_id);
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
                PeerLink::Connected => {
                    reached.insert(peer);
                    emit(HostEvent::ViewerConnected { peer });
                }
                PeerLink::Disconnected => {
                    tracing::warn!(%peer, "viewer connection interrupted; waiting for it to recover");
                    emit(HostEvent::ViewerInterrupted { peer });
                }
                PeerLink::Failed => {
                    if reached.remove(&peer) {
                        tracing::info!(%peer, "viewer connection lost");
                    } else {
                        tracing::warn!(%peer, "no direct connection to the viewer was possible");
                        emit(HostEvent::ViewerUnreachable { peer });
                    }
                    emit(HostEvent::ViewerLeft { peer });
                    if !signaling_up && sender.viewer_count() <= 1 {
                        // Last viewer: stopping the whole pipeline below tears
                        // it down; an async removal would race with the exit.
                        break Ok(HostEnd::Alone);
                    }
                    voice.speaking.forget(peer);
                    sender.remove_viewer(peer);
                }
            },
            Some(msg) = bus.next() => match bus_outcome(&msg) {
                BusOutcome::Continue => {
                    if let Some((who, speaking)) = voice.speaking.update(&msg) {
                        emit(HostEvent::Voice(VoiceEvent::Speaking { who, speaking }));
                    }
                }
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
    /// `harmony://sala/<id>`, `https://<host>/s/<id>` or a bare room id.
    pub link: String,
    /// Explicit signaling URL; see [`signaling_url_for`] for the default.
    pub server: Option<String>,
    pub name: String,
    pub receiver: ReceiverConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewerEvent {
    Joined {
        host: PeerId,
        host_name: String,
    },
    Connected,
    /// Temporarily unreachable; ICE may still recover.
    Interrupted,
    /// The transmission continues over the direct connection.
    SignalingLost,
    /// Another viewer is in the room (already there, or just arrived).
    PeerJoined {
        peer: PeerId,
        name: String,
    },
    PeerLeft {
        peer: PeerId,
    },
    Voice(VoiceEvent),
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
    /// The direct connection to the host never opened: a network on one
    /// side blocks P2P (no TURN relay to fall back on).
    Unreachable,
    EndOfStream,
}

/// Signaling server for a viewer: the explicit `server`, else the one implied
/// by an `https` invite, else `$HARMONY_SIGNALING_URL`, else the local default.
pub fn signaling_url_for(link: &str, server: Option<&str>) -> String {
    server
        .map(str::to_owned)
        .or_else(|| signaling_url_from_invite(link))
        .or_else(|| std::env::var("HARMONY_SIGNALING_URL").ok())
        .unwrap_or_else(|| DEFAULT_SIGNALING_URL.into())
}

/// Joins the room in `session.link` and plays the host's screen and audio
/// until `stop` resolves or the transmission ends.
pub async fn run_viewer(
    session: ViewerSession,
    events: UnboundedSender<ViewerEvent>,
    mut controls: UnboundedReceiver<VoiceControl>,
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
                host: host.peer_id,
                host_name: host.name.clone(),
            });
            for other in peers.iter().filter(|p| p.role == Role::Viewer) {
                emit(ViewerEvent::PeerJoined {
                    peer: other.peer_id,
                    name: other.name.clone(),
                });
            }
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
    let mut voice = VoiceState::new();
    let end = loop {
        tokio::select! {
            Some(control) = controls.recv() => match control {
                VoiceControl::SetMuted(muted) => {
                    voice.muted = muted;
                    receiver.set_muted(muted);
                    signaling.send(ClientMessage::Mute { muted });
                }
                VoiceControl::SetVolume { peer, volume } => receiver.set_volume(peer, volume),
                VoiceControl::SetTransmissionVolume(volume) => {
                    receiver.set_transmission_volume(volume);
                }
            },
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
                Some(ServerMessage::Mute { from, muted }) => {
                    emit(ViewerEvent::Voice(VoiceEvent::Muted { peer: from, muted }));
                }
                Some(other) => {
                    match &other {
                        ServerMessage::PeerJoined { peer_id, name } => {
                            emit(ViewerEvent::PeerJoined { peer: *peer_id, name: name.clone() });
                            voice.greet(&signaling);
                        }
                        ServerMessage::PeerLeft { peer_id, .. } => {
                            voice.speaking.forget(*peer_id);
                            emit(ViewerEvent::PeerLeft { peer: *peer_id });
                        }
                        _ => {}
                    }
                    if let Err(err) = receiver.handle(&other) {
                        tracing::warn!("{err}");
                    }
                }
            },
            Some(PeerEvent { peer, link }) = peers.recv() => match link {
                // Voice-only connections to other viewers.
                _ if peer != host => {
                    if link == PeerLink::Failed {
                        tracing::info!(%peer, "voice connection with a viewer lost");
                        voice.speaking.forget(peer);
                        receiver.remove_voice_peer(peer);
                        emit(ViewerEvent::PeerLeft { peer });
                    }
                }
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
                PeerLink::Failed if connected => break Ok(ViewerEnd::ConnectionLost),
                PeerLink::Failed => {
                    tracing::warn!("no direct connection to the host was possible");
                    break Ok(ViewerEnd::Unreachable);
                }
            },
            Some(msg) = bus.next() => match bus_outcome(&msg) {
                BusOutcome::Continue => {
                    if let Some((who, speaking)) = voice.speaking.update(&msg) {
                        emit(ViewerEvent::Voice(VoiceEvent::Speaking { who, speaking }));
                    }
                }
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
