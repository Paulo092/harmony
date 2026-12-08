//! Session loops shared by the command-line tools and the desktop app: join
//! the room, drive the pipeline from signaling and ICE events, and report
//! progress as events.
//!
//! Voice chat runs inside both sessions: they take [`SessionControl`] commands
//! (mute, volumes) and report [`VoiceEvent`]s (who is speaking, who muted).
//!
//! The signaling server is only needed to set connections up. Once a peer is
//! connected, losing it changes nothing for the media; a session ends when
//! the direct connection itself ends (ICE `Failed`, ~30 s after the other
//! side vanishes) or when asked to stop.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use futures_util::StreamExt;
use gst::prelude::*;
use gstreamer as gst;
use harmony_protocol::client::{self, ClientError};
use harmony_protocol::{
    ChatMessage, ClientMessage, ErrorCode, PeerId, PeerInfo as RoomPeer, Role, RoomId, RoomIdError,
    ServerMessage, signaling_url_from_invite,
};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::time::{Instant, sleep_until};

use crate::chat::ChatIncoming;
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
pub enum SessionControl {
    /// Own microphone.
    SetMuted(bool),
    /// Someone's voice volume, 0.0–2.0 (1.0 is unchanged).
    SetVolume { peer: PeerId, volume: f64 },
    /// Viewer only: the transmission's audio, 0.0–2.0.
    SetTransmissionVolume(f64),
    /// Sends a chat message to everyone in the room.
    SendChat(String),
}

/// The room's text chat, as seen by this participant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatEvent {
    /// Our own message, as sent (cleaned up); `delivered` counts who got it
    /// (0: nobody connected yet).
    Sent {
        text: String,
        delivered: usize,
    },
    /// Our message was not sent (empty, too long…); `reason` is for the user
    /// (pt-BR).
    Rejected {
        reason: String,
    },
    Received {
        from: PeerId,
        text: String,
    },
}

/// Command-line chat: every line typed on stdin is sent as a message.
/// Reads on a plain thread (stdin blocks); ends with stdin.
pub fn chat_from_stdin(controls: UnboundedSender<SessionControl>) {
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            let Ok(line) = line else { break };
            if !line.trim().is_empty() && controls.send(SessionControl::SendChat(line)).is_err() {
                break;
            }
        }
    });
}

/// Command-line rendering of a chat event (pt-BR).
pub fn chat_line(event: &ChatEvent, names: &HashMap<PeerId, String>) -> String {
    match event {
        ChatEvent::Sent { text, delivered: 0 } => {
            format!("[você] {text}  (ninguém conectado recebeu)")
        }
        ChatEvent::Sent { text, .. } => format!("[você] {text}"),
        ChatEvent::Rejected { reason } => format!("(mensagem não enviada: {reason})"),
        ChatEvent::Received { from, text } => {
            let name = names.get(from).map_or("alguém", String::as_str);
            format!("[{name}] {text}")
        }
    }
}

/// Sends what the user typed; reports it as a [`ChatEvent`].
fn send_chat(text: &str, send: impl FnOnce(&ChatMessage) -> usize) -> ChatEvent {
    match ChatMessage::text(text) {
        Ok(message) => {
            let delivered = send(&message);
            let ChatMessage::Text { text } = message;
            ChatEvent::Sent { text, delivered }
        }
        Err(err) => ChatEvent::Rejected {
            reason: match err {
                harmony_protocol::ChatError::TooLong => format!(
                    "A mensagem passa de {} caracteres.",
                    harmony_protocol::MAX_TEXT_CHARS
                ),
                _ => "A mensagem está vazia.".into(),
            },
        },
    }
}

fn received(incoming: ChatIncoming) -> ChatEvent {
    let ChatMessage::Text { text } = incoming.message;
    ChatEvent::Received {
        from: incoming.from,
        text,
    }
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
    Chat(ChatEvent),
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
    mut controls: UnboundedReceiver<SessionControl>,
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
    let (chat_tx, mut chat) = unbounded_channel::<ChatIncoming>();
    let mut sender = Sender::new(session.sender, signaling.clone(), peers_tx, chat_tx)?;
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
                SessionControl::SetMuted(muted) => {
                    voice.muted = muted;
                    sender.set_muted(muted);
                    signaling.send(ClientMessage::Mute { muted });
                }
                SessionControl::SetVolume { peer, volume } => sender.set_volume(peer, volume),
                SessionControl::SetTransmissionVolume(_) => {}
                SessionControl::SendChat(text) => {
                    emit(HostEvent::Chat(send_chat(&text, |m| sender.send_chat(m))));
                }
            },
            Some(incoming) = chat.recv() => emit(HostEvent::Chat(received(incoming))),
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
                    // ICE reports both `connected` and `completed`.
                    if reached.insert(peer) {
                        sender.request_keyframe();
                    }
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
    /// The connection to the host dropped; joining the room again. `Joined`
    /// and `Connected` follow when it works.
    Reconnecting,
    /// Another viewer is in the room (already there, or just arrived).
    PeerJoined {
        peer: PeerId,
        name: String,
    },
    PeerLeft {
        peer: PeerId,
    },
    Voice(VoiceEvent),
    Chat(ChatEvent),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewerEnd {
    Stopped,
    /// The host ended the room (`room-closed`).
    RoomClosed {
        reason: String,
    },
    /// The direct connection to the host is gone (and, if it had opened,
    /// did not come back within [`RECONNECT_WINDOW`]).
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

/// How long a viewer keeps trying to get back into the room after the direct
/// connection drops (network change, router restart…), counted from the drop.
pub const RECONNECT_WINDOW: Duration = Duration::from_secs(120);
/// Pauses between attempts to get back in.
const RECONNECT_PAUSES: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(3),
    Duration::from_secs(5),
];
/// An interruption this long counts as a drop, instead of waiting the ~30 s
/// ICE takes to declare the connection failed.
const INTERRUPTION_LIMIT: Duration = Duration::from_secs(10);

/// Joins the room in `session.link` and plays the host's screen and audio
/// until `stop` resolves or the transmission ends.
///
/// Once connected, a dropped connection is not the end: the viewer joins the
/// room again (new offer, new addresses, so a changed IP is fine) for up to
/// [`RECONNECT_WINDOW`], reporting [`ViewerEvent::Reconnecting`]. The video
/// sink, mute state and volumes carry over.
pub async fn run_viewer(
    session: ViewerSession,
    events: UnboundedSender<ViewerEvent>,
    mut controls: UnboundedReceiver<SessionControl>,
    stop: impl Future<Output = ()>,
) -> Result<ViewerEnd, SessionError> {
    let room = RoomId::from_link(&session.link)?;
    let server = signaling_url_for(&session.link, session.server.as_deref());
    tracing::info!(%server, "signaling server");
    tokio::pin!(stop);

    let mut viewer = Viewer {
        events,
        voice: VoiceState::new(),
        transmission_volume: None,
        volumes: HashMap::new(),
        known: HashSet::new(),
    };
    // When the connection dropped, while trying to get back in.
    let mut dropped_at: Option<Instant> = None;
    let mut pauses = RECONNECT_PAUSES.iter().copied();
    loop {
        let attempt = viewer
            .attempt(&session, &room, &server, &mut controls, stop.as_mut())
            .await;
        if attempt.connected {
            dropped_at = None;
            pauses = RECONNECT_PAUSES.iter().copied();
        }
        let ever_connected = attempt.connected || dropped_at.is_some();
        if !(ever_connected && worth_retrying(&attempt.result)) {
            return attempt.result;
        }
        let dropped = *dropped_at.get_or_insert_with(Instant::now);
        if dropped.elapsed() >= RECONNECT_WINDOW {
            tracing::warn!("could not get back into the room");
            return match attempt.result {
                Ok(ViewerEnd::Unreachable) => Ok(ViewerEnd::Unreachable),
                _ => Ok(ViewerEnd::ConnectionLost),
            };
        }
        match &attempt.result {
            Ok(end) => tracing::warn!(?end, "connection to the host dropped; joining again"),
            Err(err) => tracing::warn!("could not get back into the room yet: {err}"),
        }
        viewer.emit(ViewerEvent::Reconnecting);
        for who in viewer.voice.speaking.quiet_all() {
            viewer.emit(ViewerEvent::Voice(VoiceEvent::Speaking {
                who,
                speaking: false,
            }));
        }
        let pause = pauses.next().unwrap_or(RECONNECT_PAUSES[2]);
        tokio::select! {
            () = tokio::time::sleep(pause) => {}
            () = stop.as_mut() => return Ok(ViewerEnd::Stopped),
        }
    }
}

/// Whether a session that had connected before should try to join again
/// after ending this way.
fn worth_retrying(result: &Result<ViewerEnd, SessionError>) -> bool {
    match result {
        Ok(end) => matches!(end, ViewerEnd::ConnectionLost | ViewerEnd::Unreachable),
        // The network or the tunnel is not back yet; or our old self still
        // holds a place in a full room until the server notices it is gone.
        Err(err) => matches!(
            err,
            SessionError::Signaling(_)
                | SessionError::SignalingClosed
                | SessionError::Refused {
                    code: ErrorCode::RoomFull,
                    ..
                }
        ),
    }
}

/// What a viewer keeps between attempts.
struct Viewer {
    events: UnboundedSender<ViewerEvent>,
    voice: VoiceState,
    transmission_volume: Option<f64>,
    volumes: HashMap<PeerId, f64>,
    /// Everyone reported to the caller as in the room (host included).
    known: HashSet<PeerId>,
}

struct Attempt {
    result: Result<ViewerEnd, SessionError>,
    /// The direct connection to the host opened during this attempt.
    connected: bool,
}

impl Viewer {
    fn emit(&self, event: ViewerEvent) {
        let _ = self.events.send(event);
    }

    /// Reports who is in the room after (re)joining: newcomers join, the
    /// ones gone while we were away leave.
    fn sync_people(&mut self, host: PeerId, host_name: &str, peers: &[RoomPeer]) {
        self.emit(ViewerEvent::Joined {
            host,
            host_name: host_name.to_owned(),
        });
        let present: HashSet<PeerId> = peers.iter().map(|p| p.peer_id).collect();
        for gone in self.known.difference(&present).copied().collect::<Vec<_>>() {
            self.known.remove(&gone);
            self.emit(ViewerEvent::PeerLeft { peer: gone });
        }
        self.known.insert(host);
        for other in peers.iter().filter(|p| p.role == Role::Viewer) {
            if self.known.insert(other.peer_id) {
                self.emit(ViewerEvent::PeerJoined {
                    peer: other.peer_id,
                    name: other.name.clone(),
                });
            }
        }
    }

    fn left(&mut self, peer: PeerId) {
        self.voice.speaking.forget(peer);
        if self.known.remove(&peer) {
            self.emit(ViewerEvent::PeerLeft { peer });
        }
    }

    /// One stay in the room: join, watch, and end when the connection does.
    async fn attempt<S: Future<Output = ()>>(
        &mut self,
        session: &ViewerSession,
        room: &RoomId,
        server: &str,
        controls: &mut UnboundedReceiver<SessionControl>,
        mut stop: Pin<&mut S>,
    ) -> Attempt {
        let mut connected = false;
        let result = self
            .watch(
                session,
                room,
                server,
                controls,
                stop.as_mut(),
                &mut connected,
            )
            .await;
        Attempt { result, connected }
    }

    async fn watch<S: Future<Output = ()>>(
        &mut self,
        session: &ViewerSession,
        room: &RoomId,
        server: &str,
        controls: &mut UnboundedReceiver<SessionControl>,
        mut stop: Pin<&mut S>,
        connected: &mut bool,
    ) -> Result<ViewerEnd, SessionError> {
        let (signaling, mut incoming) = tokio::select! {
            result = client::connect(server) => result?,
            () = stop.as_mut() => return Ok(ViewerEnd::Stopped),
        };
        signaling.send(ClientMessage::Join {
            room: room.clone(),
            role: Role::Viewer,
            name: session.name.clone(),
        });

        let joined = tokio::select! {
            msg = incoming.recv() => msg,
            () = stop.as_mut() => return Ok(ViewerEnd::Stopped),
        };
        let (host, ice_servers) = match joined {
            Some(ServerMessage::Joined {
                peers, ice_servers, ..
            }) => {
                let host = peers
                    .iter()
                    .find(|p| p.role == Role::Host)
                    .ok_or(SessionError::NoHost)?;
                tracing::info!(host = %host.name, "joined room");
                let (host_id, host_name) = (host.peer_id, host.name.clone());
                self.sync_people(host_id, &host_name, &peers);
                (host_id, ice_servers)
            }
            Some(ServerMessage::Error { code, message }) => {
                return Err(SessionError::Refused { code, message });
            }
            None => return Err(SessionError::SignalingClosed),
            Some(_) => return Err(SessionError::UnexpectedReply),
        };

        let (peers_tx, mut peers) = unbounded_channel::<PeerEvent>();
        let (chat_tx, mut chat) = unbounded_channel::<ChatIncoming>();
        let mut receiver = Receiver::new(
            host,
            &WebrtcIce::from_servers(&ice_servers),
            &session.receiver,
            signaling.clone(),
            peers_tx,
            chat_tx,
        )?;
        // Choices made before (or during an earlier attempt) carry over.
        receiver.set_muted(self.voice.muted);
        if let Some(volume) = self.transmission_volume {
            receiver.set_transmission_volume(volume);
        }
        for (peer, volume) in &self.volumes {
            receiver.set_volume(*peer, *volume);
        }
        self.voice.greet(&signaling);
        if let Err(err) = receiver.start() {
            receiver.stop();
            return Err(err.into());
        }
        let mut bus = receiver
            .pipeline()
            .bus()
            .ok_or_else(|| SessionError::Pipeline("pipeline has no bus".into()))?
            .stream();

        let mut signaling_up = true;
        // Connected right now (`connected`: at any point of this attempt).
        let mut link_up = false;
        let mut interrupted_at: Option<Instant> = None;
        let end = loop {
            let give_up_at = interrupted_at.map(|at| at + INTERRUPTION_LIMIT);
            tokio::select! {
                Some(control) = controls.recv() => match control {
                    SessionControl::SetMuted(muted) => {
                        self.voice.muted = muted;
                        receiver.set_muted(muted);
                        signaling.send(ClientMessage::Mute { muted });
                    }
                    SessionControl::SetVolume { peer, volume } => {
                        self.volumes.insert(peer, volume);
                        receiver.set_volume(peer, volume);
                    }
                    SessionControl::SetTransmissionVolume(volume) => {
                        self.transmission_volume = Some(volume);
                        receiver.set_transmission_volume(volume);
                    }
                    SessionControl::SendChat(text) => {
                        self.emit(ViewerEvent::Chat(send_chat(&text, |m| receiver.send_chat(m))));
                    }
                },
                Some(incoming) = chat.recv() => self.emit(ViewerEvent::Chat(received(incoming))),
                msg = incoming.recv(), if signaling_up => match msg {
                    None if *connected => {
                        signaling_up = false;
                        tracing::warn!("signaling server gone; the transmission continues (direct connection)");
                        self.emit(ViewerEvent::SignalingLost);
                    }
                    None => break Err(SessionError::SignalingClosed),
                    Some(ServerMessage::RoomClosed { reason }) => break Ok(ViewerEnd::RoomClosed { reason }),
                    Some(ServerMessage::Error { code, message }) => {
                        tracing::warn!(?code, "server error: {message}");
                    }
                    Some(ServerMessage::Mute { from, muted }) => {
                        self.emit(ViewerEvent::Voice(VoiceEvent::Muted { peer: from, muted }));
                    }
                    Some(other) => {
                        match &other {
                            ServerMessage::PeerJoined { peer_id, name } => {
                                if self.known.insert(*peer_id) {
                                    self.emit(ViewerEvent::PeerJoined { peer: *peer_id, name: name.clone() });
                                }
                                self.voice.greet(&signaling);
                            }
                            ServerMessage::PeerLeft { peer_id, .. } => self.left(*peer_id),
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
                            receiver.remove_voice_peer(peer);
                            self.left(peer);
                        }
                    }
                    // ICE reports both `connected` and `completed`.
                    PeerLink::Connected if !link_up => {
                        *connected = true;
                        link_up = true;
                        interrupted_at = None;
                        self.emit(ViewerEvent::Connected);
                    }
                    PeerLink::Connected => {}
                    PeerLink::Disconnected => {
                        link_up = false;
                        interrupted_at.get_or_insert_with(Instant::now);
                        tracing::warn!("connection to the host interrupted; waiting for it to recover");
                        self.emit(ViewerEvent::Interrupted);
                    }
                    PeerLink::Failed if *connected => break Ok(ViewerEnd::ConnectionLost),
                    PeerLink::Failed => {
                        tracing::warn!("no direct connection to the host was possible");
                        break Ok(ViewerEnd::Unreachable);
                    }
                },
                () = sleep_until(give_up_at.unwrap_or_else(Instant::now)), if give_up_at.is_some() => {
                    tracing::warn!("connection to the host interrupted for too long");
                    break Ok(ViewerEnd::ConnectionLost);
                }
                Some(msg) = bus.next() => match bus_outcome(&msg) {
                    BusOutcome::Continue => {
                        if let Some((who, speaking)) = self.voice.speaking.update(&msg) {
                            self.emit(ViewerEvent::Voice(VoiceEvent::Speaking { who, speaking }));
                        }
                    }
                    BusOutcome::Eos => break Ok(ViewerEnd::EndOfStream),
                    BusOutcome::Error(err) => break Err(SessionError::Pipeline(err)),
                },
                () = stop.as_mut() => break Ok(ViewerEnd::Stopped),
            }
        };

        receiver.stop();
        // Leave the room now: otherwise our old self lingers there while we
        // join again.
        signaling.close();
        end
    }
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

    #[test]
    fn retries_only_what_a_reconnect_can_fix() {
        assert!(worth_retrying(&Ok(ViewerEnd::ConnectionLost)));
        assert!(worth_retrying(&Ok(ViewerEnd::Unreachable)));
        assert!(worth_retrying(&Err(SessionError::SignalingClosed)));
        assert!(worth_retrying(&Err(SessionError::Refused {
            code: ErrorCode::RoomFull,
            message: String::new(),
        })));
        assert!(!worth_retrying(&Ok(ViewerEnd::Stopped)));
        assert!(!worth_retrying(&Ok(ViewerEnd::RoomClosed {
            reason: String::new()
        })));
        assert!(!worth_retrying(&Err(SessionError::Refused {
            code: ErrorCode::RoomNotFound,
            message: String::new(),
        })));
    }

    fn person(id: u64, name: &str, role: Role) -> RoomPeer {
        RoomPeer {
            peer_id: PeerId(id),
            name: name.into(),
            role,
        }
    }

    #[test]
    fn chat_sends_only_clean_text() {
        let mut sent = Vec::new();
        let event = send_chat("  oi\u{7}  ", |m| {
            sent.push(m.clone());
            2
        });
        assert_eq!(
            event,
            ChatEvent::Sent {
                text: "oi".into(),
                delivered: 2
            }
        );
        assert_eq!(sent.len(), 1);

        let event = send_chat("   ", |_| unreachable!("nothing to send"));
        assert!(matches!(event, ChatEvent::Rejected { .. }));
        let long = "x".repeat(harmony_protocol::MAX_TEXT_CHARS + 1);
        let event = send_chat(&long, |_| unreachable!("too long"));
        assert!(matches!(event, ChatEvent::Rejected { reason } if reason.contains("2000")));

        let names = HashMap::from([(PeerId(7), "Ana".to_owned())]);
        let line = |event| chat_line(&event, &names);
        assert_eq!(
            line(ChatEvent::Received {
                from: PeerId(7),
                text: "oi".into()
            }),
            "[Ana] oi"
        );
        assert_eq!(
            line(ChatEvent::Received {
                from: PeerId(8),
                text: "oi".into()
            }),
            "[alguém] oi"
        );
        assert!(
            line(ChatEvent::Sent {
                text: "oi".into(),
                delivered: 0
            })
            .contains("ninguém")
        );
    }

    #[test]
    fn rejoining_reports_only_the_changes() {
        let (events, mut rx) = unbounded_channel();
        let mut viewer = Viewer {
            events,
            voice: VoiceState::new(),
            transmission_volume: None,
            volumes: HashMap::new(),
            known: HashSet::new(),
        };
        let host = person(1, "Host", Role::Host);
        viewer.sync_people(
            PeerId(1),
            "Host",
            &[host.clone(), person(2, "Ana", Role::Viewer)],
        );
        let first: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert_eq!(first.len(), 2, "{first:?}");

        // Back after a drop (with a new id of our own): Ana left, Bia came.
        viewer.sync_people(PeerId(1), "Host", &[host, person(3, "Bia", Role::Viewer)]);
        let again: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert_eq!(
            again,
            vec![
                ViewerEvent::Joined {
                    host: PeerId(1),
                    host_name: "Host".into()
                },
                ViewerEvent::PeerLeft { peer: PeerId(2) },
                ViewerEvent::PeerJoined {
                    peer: PeerId(3),
                    name: "Bia".into()
                },
            ]
        );
    }
}
