//! The room session shared by the command-line tools and the desktop app:
//! join (or open) the room, keep the mesh with everyone (voice + chat),
//! share our screen and watch other people's on demand, and report it all
//! as [`RoomEvent`]s. The caller drives it with [`SessionControl`]s.
//!
//! Everyone is equal in the room; the host is only who opened it (and runs
//! its signaling server), and the room ends when the host leaves.
//!
//! The signaling server is only needed to set connections up. Once a peer is
//! connected, losing it changes nothing for the media. A guest whose
//! connection with the host drops joins the room again (see
//! [`RECONNECT_WINDOW`]).

use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use gst::glib;
use gst::prelude::*;
use gstreamer as gst;
use harmony_protocol::client::{self, ClientError, SignalingSender};
use harmony_protocol::{
    ChatError, ChatMessage, ClientMessage, ErrorCode, MAX_FILE_BYTES, MAX_PREVIEW_IMAGE_BYTES,
    MessageId, PeerId, PeerInfo, ProfileImage, Role, RoomId, RoomIdError, ServerMessage, Track,
    check_file_size, image_info, invite_from_link, signaling_url_from_invite,
};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::time::{Instant, sleep_until};

use crate::chat::{ChatIncoming, Outbox};
use crate::clip::is_video;
use crate::game::{self, Games, Playing};
use crate::ice::WebrtcIce;
use crate::mesh::Mesh;
use crate::profile::{self, Profile, Profiles};
use crate::receiver::{DEFAULT_LATENCY_MS, Receiver, ReceiverConfig};
use crate::sender::{Sender, SenderConfig, SenderLink};
use crate::voice::{Microphone, Speaker, SpeakingTracker};
use crate::voice_fx::VoiceEffect;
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
    #[error("the signaling connection closed before the room was ready")]
    SignalingClosed,
    #[error("the room has no host")]
    NoHost,
    #[error("unexpected reply from the signaling server")]
    UnexpectedReply,
    #[error("pipeline error: {0}")]
    Pipeline(String),
}

// ------------------------------------------------------------- session ----

/// How to get into the room.
#[derive(Debug, Clone)]
pub enum RoomEntry {
    /// Opens a new room on our own signaling server.
    Create {
        /// Signaling WebSocket URL we connect to.
        server: String,
        /// Base URL of the shareable `https://<host>/s/<id>` invite.
        public_url: String,
    },
    /// Joins through an invite.
    Join {
        /// `https://<host>/s/<id>`, `harmony://<host>/s/<id>` or a bare id.
        link: String,
        /// Explicit signaling URL; see [`signaling_url_for`] for the default.
        server: Option<String>,
    },
}

pub struct RoomSession {
    pub entry: RoomEntry,
    pub name: String,
    pub microphone: Microphone,
}

/// Our screen, ready to share: the pipeline settings and whatever must stay
/// alive while it runs (capture session, PipeWire node…). `keep_alive` is
/// dropped right after the pipeline stops.
pub struct Sharing {
    pub config: SenderConfig,
    pub keep_alive: Box<dyn Any + Send>,
}

/// Commands from the user while the session runs.
pub enum SessionControl {
    /// Own microphone.
    SetMuted(bool),
    /// Speaks with another voice (`None`: our own). The room is told that
    /// the voice is changed, not which one.
    SetVoiceEffect(Option<VoiceEffect>),
    /// Records our own voice for a few seconds, to hear here how the voices
    /// sound: [`VoiceEvent::Recorded`] follows. From now on the room hears
    /// nothing from us, until `HoldVoice(false)`.
    RecordVoice,
    /// While `true`, the room hears nothing from us (a test is playing).
    HoldVoice(bool),
    /// Someone's voice volume, 0.0–2.0 (1.0 is unchanged).
    SetVolume {
        peer: PeerId,
        volume: f64,
    },
    /// Sends a chat message to everyone in the room, perhaps as an answer
    /// to another.
    SendChat {
        text: String,
        reply_to: Option<MessageId>,
    },
    /// Offers a file to everyone in the room (up to
    /// [`harmony_protocol::MAX_FILE_BYTES`]); whoever wants it asks for it.
    SendFile {
        name: String,
        data: glib::Bytes,
        reply_to: Option<MessageId>,
    },
    /// Reacts to a message with one of [`harmony_protocol::REACTIONS`], or
    /// takes the reaction back (`on` false).
    React {
        to: MessageId,
        emoji: String,
        on: bool,
    },
    /// We are writing a message, or stopped without sending it
    /// ([`ChatMessage::Typing`]).
    SetTyping(bool),
    /// Downloads a file `from` announced ([`ChatEvent::FileOffered`]).
    RequestFile {
        from: PeerId,
        id: u32,
        size: u64,
    },
    /// Starts sharing our screen (replacing what we shared before).
    StartSharing(Box<Sharing>),
    StopSharing,
    /// Watches `peer`'s transmission (now, or as soon as they share), with
    /// the video on `sink` (`None`: a window of its own).
    Watch {
        peer: PeerId,
        sink: Option<gst::Element>,
    },
    Unwatch(PeerId),
    /// The audio of `peer`'s transmission, 0.0–2.0.
    SetTransmissionVolume {
        peer: PeerId,
        volume: f64,
    },
    /// Our profile, sent to everyone now and to whoever comes later.
    SetProfile(Box<Profile>),
    /// The preview of a link in a text we just sent (fetched by the app),
    /// for everyone in the room.
    SendLinkPreview(Box<LinkPreview>),
    /// What we are playing now (`None`: nothing), for everyone in the room
    /// now and whoever comes later.
    SetPlaying(Option<Box<Playing>>),
    /// The song we are listening to now (`None`: none), for everyone in the
    /// room now and whoever comes later.
    SetListening(Option<Track>),
}

/// What a link leads to, shown under the message that has it. `image` is a
/// small PNG or JPEG.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkPreview {
    pub url: String,
    pub title: String,
    pub description: String,
    pub site: String,
    pub image: Option<glib::Bytes>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoomEvent {
    /// In the room (again, after [`RoomEvent::Reconnecting`]). `invite` is
    /// the link anyone in the room can pass on, when known.
    Joined {
        me: PeerId,
        host: PeerId,
        invite: Option<String>,
    },
    /// Someone is in the room: just `arrived`, or already there when we
    /// (re)joined.
    PeerJoined {
        peer: PeerId,
        name: String,
        arrived: bool,
    },
    PeerLeft {
        peer: PeerId,
    },
    /// The direct (mesh) connection with someone opened.
    PeerConnected {
        peer: PeerId,
    },
    /// Temporarily unreachable; ICE may still recover.
    PeerInterrupted {
        peer: PeerId,
    },
    /// The direct connection with someone never opened: a network on one
    /// side blocks P2P (no TURN relay to fall back on). Followed by
    /// [`RoomEvent::PeerLeft`].
    PeerUnreachable {
        peer: PeerId,
    },
    /// Someone started or stopped sharing their screen.
    Sharing {
        peer: PeerId,
        sharing: bool,
    },
    /// Our own transmission started or ended; `error` says why it ended
    /// when it was not asked to (for the user, pt-BR).
    OwnSharing {
        sharing: bool,
        error: Option<String>,
    },
    /// Someone started or stopped watching our transmission.
    Watcher {
        peer: PeerId,
        watching: bool,
    },
    /// A transmission we asked to watch.
    Watch {
        peer: PeerId,
        state: WatchState,
    },
    /// Connections already open go on; nobody new can join or start
    /// watching.
    SignalingLost,
    /// The connection to the host dropped; joining the room again.
    /// `Joined` follows when it works.
    Reconnecting,
    /// Guest, first time in: the invite's address does not answer yet
    /// (a fresh Quick Tunnel can take minutes to exist), or no longer (the
    /// room closed). Still trying, for up to [`JOIN_WAIT`]; `Joined` follows
    /// when it works.
    WaitingForLink,
    Voice(VoiceEvent),
    Chat(ChatEvent),
    /// Someone's profile, as far as it came: again when a picture arrives
    /// or they change it. `complete`: every picture they announced is in.
    Profile {
        peer: PeerId,
        profile: Box<Profile>,
        complete: bool,
    },
    /// What someone plays (`peer`: `None` for ourselves; `playing`: `None`
    /// when nothing): again when the cover arrives or the game changes.
    Playing {
        peer: Option<PeerId>,
        playing: Option<Box<Playing>>,
    },
    /// The song someone listens to (`peer`: `None` for ourselves;
    /// `track`: `None` when none).
    Listening {
        peer: Option<PeerId>,
        track: Option<Track>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchState {
    Connecting,
    Playing,
    /// Temporarily unreachable; ICE may still recover.
    Interrupted,
    Ended(WatchEnd),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchEnd {
    /// The sharer stopped sharing or left.
    Stopped,
    /// The direct connection never opened.
    Unreachable,
    /// The pipeline failed.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoomEnd {
    Stopped,
    /// The host ended the room (`room-closed`).
    Closed {
        reason: String,
    },
    /// The direct connection to the host is gone (and, if it had opened,
    /// did not come back within [`RECONNECT_WINDOW`]).
    ConnectionLost,
    /// The direct connection to the host never opened: a network on one
    /// side blocks P2P (no TURN relay to fall back on).
    Unreachable,
    /// Host only: nobody left and no signaling server to bring anyone.
    Alone,
}

// ---------------------------------------------------------------- chat ----

/// The room's chat, as seen by this participant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatEvent {
    /// Our own message, as sent (cleaned up); `delivered` counts who got it
    /// (0: nobody connected yet). In every message, `mid` names it for
    /// replies and reactions (`None`: it came from a version before 1.8)
    /// and `reply_to` is the one it answers.
    Sent {
        text: String,
        mid: Option<MessageId>,
        reply_to: Option<MessageId>,
        delivered: usize,
    },
    /// Our message was not sent (empty, too long…); `reason` is for the user
    /// (pt-BR).
    Rejected { reason: String },
    Received {
        from: PeerId,
        text: String,
        mid: Option<MessageId>,
        reply_to: Option<MessageId>,
    },
    /// Someone (`None`: ourselves) reacted to message `to`, or took the
    /// reaction back.
    Reaction {
        from: Option<PeerId>,
        to: MessageId,
        emoji: String,
        on: bool,
    },
    /// Someone is writing a message, or stopped ([`ChatMessage::Typing`]).
    Typing { from: PeerId, on: bool },
    /// We offered a file: `id` is ours; `image` if it is a picture small
    /// enough to show, `video` if it is a video; `data` is the file itself,
    /// to show it here too.
    FileSent {
        id: u32,
        name: String,
        size: u64,
        image: bool,
        video: bool,
        data: glib::Bytes,
        mid: Option<MessageId>,
        reply_to: Option<MessageId>,
        delivered: usize,
    },
    /// Someone offered a file (not downloaded yet: see
    /// [`SessionControl::RequestFile`]). `image` and `video` are only their
    /// hints: check the bytes before showing them.
    FileOffered {
        from: PeerId,
        id: u32,
        name: String,
        size: u64,
        image: bool,
        video: bool,
        mid: Option<MessageId>,
        reply_to: Option<MessageId>,
    },
    /// Part of a file we asked for arrived.
    FileProgress {
        from: PeerId,
        id: u32,
        received: u64,
    },
    FileReceived {
        from: PeerId,
        id: u32,
        data: glib::Bytes,
    },
    /// The file we asked for will not come (the sender left, or no longer
    /// has it).
    FileFailed { from: PeerId, id: u32 },
    /// The preview of a link in a message `from` sent (`None`: ourselves),
    /// with its picture if it came.
    LinkPreview {
        from: Option<PeerId>,
        preview: Box<LinkPreview>,
    },
}

/// Sends the preview of a link in a text we sent, its picture kept in
/// `outbox` for whoever asks for it; returns what to show here. `None`: not
/// a preview anyone could show (see [`ChatMessage::link_preview`]).
fn send_link_preview(
    preview: LinkPreview,
    outbox: &Outbox,
    send: impl FnOnce(&ChatMessage) -> usize,
) -> Option<ChatEvent> {
    let image = preview.image.as_ref().filter(|data| {
        data.len() as u64 <= MAX_PREVIEW_IMAGE_BYTES && image_info(data).is_some_and(|i| i.fits())
    });
    let announced = image.map(|data| ProfileImage {
        id: outbox.add(data.clone()),
        size: data.len() as u64,
        sha256: profile::sha256(data),
    });
    let message = match ChatMessage::link_preview(
        &preview.url,
        &preview.title,
        &preview.description,
        &preview.site,
        announced,
    ) {
        Ok(message) => message,
        Err(err) => {
            tracing::debug!(url = %preview.url, "no preview for this link: {err}");
            return None;
        }
    };
    send(&message);
    let ChatMessage::LinkPreview {
        url,
        title,
        description,
        site,
        ..
    } = message
    else {
        return None;
    };
    Some(ChatEvent::LinkPreview {
        from: None,
        preview: Box::new(LinkPreview {
            url,
            title,
            description,
            site,
            image: image.cloned(),
        }),
    })
}

/// Whether a link preview's picture is the one announced: same size and
/// hash, and a picture small enough to show.
fn link_image_ok(image: &ProfileImage, data: &glib::Bytes) -> bool {
    data.len() as u64 == image.size
        && profile::sha256(data) == image.sha256
        && image_info(data).is_some_and(|i| i.fits())
}

/// A file size for people (pt-BR): "830 bytes", "12 KB", "1,5 MB".
pub fn file_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    let b = bytes as f64;
    let text = if bytes < 1024 {
        return format!("{bytes} bytes");
    } else if b < KB * KB {
        format!("{:.0} KB", b / KB)
    } else if b < 10.0 * KB * KB {
        format!("{:.1} MB", b / (KB * KB))
    } else {
        format!("{:.0} MB", b / (KB * KB))
    };
    text.replace('.', ",")
}

/// Command-line chat: every line typed on stdin is sent as a message;
/// `/arquivo <path>` sends a file, `/responder <id> <text>` answers a
/// message and `/reagir <id> <emoji>` reacts to it (the id [`chat_line`]
/// shows). Reads on a plain thread (stdin blocks); ends with stdin.
pub fn chat_from_stdin(controls: UnboundedSender<SessionControl>) {
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            let Ok(line) = line else { break };
            let control = match line.strip_prefix("/arquivo ") {
                Some(path) => match read_file(path.trim()) {
                    Ok(control) => control,
                    Err(err) => {
                        eprintln!("(arquivo não enviado: {err})");
                        continue;
                    }
                },
                None if line.trim().is_empty() => continue,
                None => match typed(line) {
                    Some(control) => control,
                    None => {
                        eprintln!("(use: /responder <id> <texto> ou /reagir <id> <emoji>)");
                        continue;
                    }
                },
            };
            if controls.send(control).is_err() {
                break;
            }
        }
    });
}

/// What a typed line asks for; `None`: a command without what it needs.
fn typed(line: String) -> Option<SessionControl> {
    let pointed = |rest: &str| {
        let (id, rest) = rest.trim().split_once(' ')?;
        Some((id.parse::<MessageId>().ok()?, rest.trim().to_owned()))
    };
    if let Some(rest) = line.strip_prefix("/responder ") {
        let (to, text) = pointed(rest)?;
        return Some(SessionControl::SendChat {
            text,
            reply_to: Some(to),
        });
    }
    if let Some(rest) = line.strip_prefix("/reagir ") {
        let (to, emoji) = pointed(rest)?;
        return Some(SessionControl::React {
            to,
            emoji,
            on: true,
        });
    }
    if line == "/digitando" {
        return Some(SessionControl::SetTyping(true));
    }
    Some(SessionControl::SendChat {
        text: line,
        reply_to: None,
    })
}

fn read_file(path: &str) -> std::io::Result<SessionControl> {
    let path = std::path::Path::new(path);
    if std::fs::metadata(path)?.len() > MAX_FILE_BYTES {
        return Err(std::io::Error::other(format!(
            "passa de {}",
            file_size(MAX_FILE_BYTES)
        )));
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(SessionControl::SendFile {
        name,
        data: glib::Bytes::from_owned(std::fs::read(path)?),
        reply_to: None,
    })
}

/// Command-line rendering of a chat event (pt-BR); `None` for progress.
pub fn chat_line(event: &ChatEvent, names: &HashMap<PeerId, String>) -> Option<String> {
    let name = |from: &PeerId| names.get(from).map_or("alguém", String::as_str).to_owned();
    // After the message: its id, and the one it answers.
    let ids = |mid: &Option<MessageId>, reply_to: &Option<MessageId>| {
        let mid = mid.map(|id| format!("  #{id}")).unwrap_or_default();
        let to = reply_to.map(|id| format!("  ↱ #{id}")).unwrap_or_default();
        mid + &to
    };
    Some(match event {
        ChatEvent::Sent {
            text, delivered: 0, ..
        } => {
            format!("[você] {text}  (ninguém conectado recebeu)")
        }
        ChatEvent::Sent {
            text,
            mid,
            reply_to,
            ..
        } => format!("[você] {text}{}", ids(mid, reply_to)),
        ChatEvent::Reaction {
            from,
            to,
            emoji,
            on,
        } => format!(
            "({} {} {emoji} em #{to})",
            from.as_ref().map_or_else(|| "você".into(), name),
            if *on { "reagiu com" } else { "tirou" },
        ),
        ChatEvent::Typing { from, on: true } => format!("({} está digitando…)", name(from)),
        ChatEvent::Typing { on: false, .. } => return None,
        ChatEvent::Rejected { reason } => format!("(mensagem não enviada: {reason})"),
        ChatEvent::Received {
            from,
            text,
            mid,
            reply_to,
        } => format!("[{}] {text}{}", name(from), ids(mid, reply_to)),
        ChatEvent::FileSent { name, size, .. } => {
            format!("[você] arquivo: {name} ({})", file_size(*size))
        }
        ChatEvent::FileOffered {
            from,
            name: file,
            size,
            mid,
            reply_to,
            ..
        } => format!(
            "[{}] arquivo: {file} ({}){}",
            name(from),
            file_size(*size),
            ids(mid, reply_to)
        ),
        ChatEvent::FileProgress { .. } => return None,
        ChatEvent::FileReceived { from, id, data } => format!(
            "(arquivo #{id} de {} recebido: {})",
            name(from),
            file_size(data.len() as u64)
        ),
        ChatEvent::FileFailed { from, id } => {
            format!("(arquivo #{id} de {} não veio)", name(from))
        }
        ChatEvent::LinkPreview { preview, .. } => {
            let title = if preview.title.is_empty() {
                &preview.description
            } else {
                &preview.title
            };
            format!("  ↳ {title}")
        }
    })
}

/// Sends what the user typed; reports it as a [`ChatEvent`].
fn send_chat(
    text: &str,
    reply_to: Option<MessageId>,
    send: impl FnOnce(&ChatMessage) -> usize,
) -> ChatEvent {
    match ChatMessage::text(text, MessageId::random(), reply_to) {
        Ok(message) => {
            let delivered = send(&message);
            match message {
                ChatMessage::Text {
                    text,
                    mid,
                    reply_to,
                } => ChatEvent::Sent {
                    text,
                    mid,
                    reply_to,
                    delivered,
                },
                _ => unreachable!("ChatMessage::text makes a text"),
            }
        }
        Err(err) => rejected(&err),
    }
}

/// Offers a file; reports it as a [`ChatEvent`].
fn send_file(
    name: &str,
    data: glib::Bytes,
    reply_to: Option<MessageId>,
    outbox: &Outbox,
    send: impl FnOnce(&ChatMessage) -> usize,
) -> ChatEvent {
    let size = data.len() as u64;
    if let Err(err) = check_file_size(size) {
        return rejected(&err);
    }
    let image = image_info(&data).is_some_and(|info| info.fits());
    let video = !image && is_video(&data);
    let id = outbox.add(data.clone());
    let mid = MessageId::random();
    match ChatMessage::file(id, name, size, image, video, mid, reply_to) {
        Ok(message) => {
            let delivered = send(&message);
            let name = match message {
                ChatMessage::File { name, .. } => name,
                _ => unreachable!("ChatMessage::file makes a file"),
            };
            ChatEvent::FileSent {
                id,
                name,
                size,
                image,
                video,
                data,
                mid,
                reply_to,
                delivered,
            }
        }
        Err(err) => rejected(&err),
    }
}

fn rejected(err: &ChatError) -> ChatEvent {
    let reason = match err {
        ChatError::TooLong => format!(
            "A mensagem passa de {} caracteres.",
            harmony_protocol::MAX_TEXT_CHARS
        ),
        ChatError::EmptyFile => "O arquivo está vazio.".into(),
        ChatError::FileTooLarge => format!("O arquivo passa de {}.", file_size(MAX_FILE_BYTES)),
        _ => "A mensagem está vazia.".into(),
    };
    ChatEvent::Rejected { reason }
}

// --------------------------------------------------------------- voice ----

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceEvent {
    /// Started or stopped speaking (measured locally from the audio level).
    Speaking { who: Speaker, speaking: bool },
    /// Someone else muted or unmuted their microphone.
    Muted { peer: PeerId, muted: bool },
    /// Someone else started or stopped using the voice changer.
    Changed { peer: PeerId, on: bool },
    /// What [`SessionControl::RecordVoice`] recorded (48 kHz mono), for
    /// [`crate::voice_fx::render`].
    Recorded(Arc<[i16]>),
}

// ----------------------------------------------------------- reconnect ----

/// Signaling server for a guest: the explicit `server`, else the one implied
/// by an `https` invite, else `$HARMONY_SIGNALING_URL`, else the local default.
pub fn signaling_url_for(link: &str, server: Option<&str>) -> String {
    server
        .map(str::to_owned)
        .or_else(|| signaling_url_from_invite(link))
        .or_else(|| std::env::var("HARMONY_SIGNALING_URL").ok())
        .unwrap_or_else(|| DEFAULT_SIGNALING_URL.into())
}

/// How long someone opening an invite keeps trying to reach the room: a
/// fresh Quick Tunnel's address can take minutes to exist (seen: over ten).
pub const JOIN_WAIT: Duration = Duration::from_secs(15 * 60);
/// [`RoomEvent::WaitingForLink`] after trying this long: the first few
/// seconds are normal.
const LINK_HINT_AFTER: Duration = Duration::from_secs(5);

/// How long a guest keeps trying to get back into the room after the direct
/// connection to the host drops (network change, router restart…), counted
/// from the drop.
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

/// Whether a guest that had connected before should try to join again after
/// a stay ended this way.
fn worth_retrying(result: &Result<RoomEnd, SessionError>) -> bool {
    match result {
        Ok(end) => matches!(end, RoomEnd::ConnectionLost | RoomEnd::Unreachable),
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

// ----------------------------------------------------------------- run ----

/// Where the room is, worked out once from the entry.
struct Place {
    room: RoomId,
    server: String,
    role: Role,
    /// Known up front for a guest; for the host, once the room exists.
    invite: Option<String>,
    public_url: Option<String>,
}

impl Place {
    fn new(entry: &RoomEntry) -> Result<Self, SessionError> {
        Ok(match entry {
            RoomEntry::Create { server, public_url } => Self {
                room: RoomId::random()?,
                server: server.clone(),
                role: Role::Host,
                invite: None,
                public_url: Some(public_url.clone()),
            },
            RoomEntry::Join { link, server } => Self {
                room: RoomId::from_link(link)?,
                server: signaling_url_for(link, server.as_deref()),
                role: Role::Guest,
                invite: invite_from_link(link),
                public_url: None,
            },
        })
    }
}

/// Runs the room until `stop` resolves or the room ends for us.
///
/// A guest whose connection with the host dropped after opening joins again
/// (new offer, new addresses, so a changed IP is fine) for up to
/// [`RECONNECT_WINDOW`], reporting [`RoomEvent::Reconnecting`]. Mute, volumes,
/// our own transmission and the transmissions we watch carry over.
pub async fn run_room(
    session: RoomSession,
    events: UnboundedSender<RoomEvent>,
    mut controls: UnboundedReceiver<SessionControl>,
    stop: impl Future<Output = ()>,
) -> Result<RoomEnd, SessionError> {
    let place = Place::new(&session.entry)?;
    // Without the query: it may carry the host key (apps/desktop/src/relay.rs).
    let shown = place.server.split('?').next().unwrap_or_default();
    tracing::info!(server = %shown, "signaling server");
    tokio::pin!(stop);

    let (bus_tx, mut bus_rx) = unbounded_channel();
    let mut room = Room::new(events, bus_tx);
    // When the connection dropped, while trying to get back in.
    let mut dropped_at: Option<Instant> = None;
    let mut pauses = RECONNECT_PAUSES.iter().copied();
    let end = loop {
        let mut connected = false;
        // Only the first time in (`dropped_at` is set before every later
        // try): getting back in has its own window.
        room.first_join = place.role == Role::Guest && dropped_at.is_none();
        let result = room
            .stay(
                &session,
                &place,
                &mut controls,
                &mut bus_rx,
                stop.as_mut(),
                &mut connected,
            )
            .await;
        if connected {
            dropped_at = None;
            pauses = RECONNECT_PAUSES.iter().copied();
        }
        let ever_connected = connected || dropped_at.is_some();
        if place.role == Role::Host || !(ever_connected && worth_retrying(&result)) {
            break result;
        }
        let dropped = *dropped_at.get_or_insert_with(Instant::now);
        if dropped.elapsed() >= RECONNECT_WINDOW {
            tracing::warn!("could not get back into the room");
            break match result {
                Ok(RoomEnd::Unreachable) => Ok(RoomEnd::Unreachable),
                _ => Ok(RoomEnd::ConnectionLost),
            };
        }
        match &result {
            Ok(end) => tracing::warn!(?end, "connection to the host dropped; joining again"),
            Err(err) => tracing::warn!("could not get back into the room yet: {err}"),
        }
        room.emit(RoomEvent::Reconnecting);
        for who in room.speaking.quiet_all() {
            room.emit(RoomEvent::Voice(VoiceEvent::Speaking {
                who,
                speaking: false,
            }));
        }
        let pause = pauses.next().unwrap_or(RECONNECT_PAUSES[2]);
        tokio::select! {
            () = tokio::time::sleep(pause) => {}
            () = stop.as_mut() => break Ok(RoomEnd::Stopped),
        }
    };
    room.stop_sharing(None);
    end
}

/// Which pipeline a bus message comes from; the tag that comes with it
/// tells a pipeline apart from an earlier one of the same kind (messages
/// may still be queued).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Origin {
    Mesh,
    Sharing,
    Watch(PeerId),
}

type BusMessage = (Origin, u64, gst::Message);

/// Forwards a pipeline's bus messages until dropped.
struct BusTask(tokio::task::JoinHandle<()>);

impl Drop for BusTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn forward_bus(
    pipeline: &gst::Pipeline,
    origin: Origin,
    tag: u64,
    to: &UnboundedSender<BusMessage>,
) -> Result<BusTask, SessionError> {
    let mut bus = pipeline
        .bus()
        .ok_or_else(|| SessionError::Pipeline("pipeline has no bus".into()))?
        .stream();
    let to = to.clone();
    Ok(BusTask(tokio::spawn(async move {
        while let Some(msg) = bus.next().await {
            if to.send((origin, tag, msg)).is_err() {
                break;
            }
        }
    })))
}

/// Our own transmission.
struct Own {
    sender: Sender,
    keep_alive: Box<dyn Any + Send>,
    tag: u64,
    _bus: BusTask,
    /// Watchers whose connection opened (each gets a key frame once).
    reached: HashSet<PeerId>,
}

/// A transmission we want to watch.
struct Wish {
    sink: Option<gst::Element>,
    volume: f64,
}

/// A transmission we are watching.
struct Watching {
    receiver: Receiver,
    tag: u64,
    _bus: BusTask,
    opened: bool,
}

/// What lasts across reconnects.
struct Room {
    events: UnboundedSender<RoomEvent>,
    bus: UnboundedSender<BusMessage>,
    /// The next stay is a guest's first try to get in: it waits up to
    /// [`JOIN_WAIT`] for the invite's address and reports
    /// [`RoomEvent::WaitingForLink`].
    first_join: bool,
    next_tag: u64,
    muted: bool,
    voice_effect: Option<VoiceEffect>,
    speaking: SpeakingTracker,
    volumes: HashMap<PeerId, f64>,
    /// Everyone reported to the caller as in the room.
    known: HashSet<PeerId>,
    own: Option<Own>,
    wishes: HashMap<PeerId, Wish>,
    /// Files we sent, for whoever asks for them.
    outbox: Arc<Outbox>,
    /// Our profile, as announced.
    own_profile: Option<ChatMessage>,
    profiles: Profiles,
    /// Link previews whose picture we asked for: shown when it comes (or
    /// without it, if it does not).
    link_images: HashMap<(PeerId, u32), (LinkPreview, ProfileImage)>,
    /// What we play, as announced.
    own_playing: Option<game::Announced>,
    /// What we listen to, as sent (to resend to whoever comes).
    own_listening: Option<ChatMessage>,
    games: Games,
}

/// One stay in the room, between joining and leaving (or dropping out).
struct Stay {
    me: PeerId,
    host: PeerId,
    role: Role,
    ice: WebrtcIce,
    signaling: SignalingSender,
    peer_events: UnboundedSender<PeerEvent>,
    mesh: Mesh,
    mesh_tag: u64,
    /// Mesh connections that opened.
    reached: HashSet<PeerId>,
    /// Who is sharing right now.
    sharers: HashSet<PeerId>,
    watching: HashMap<PeerId, Watching>,
}

impl Room {
    fn new(events: UnboundedSender<RoomEvent>, bus: UnboundedSender<BusMessage>) -> Self {
        Self {
            events,
            bus,
            first_join: false,
            next_tag: 0,
            muted: false,
            voice_effect: None,
            speaking: SpeakingTracker::default(),
            volumes: HashMap::new(),
            known: HashSet::new(),
            own: None,
            wishes: HashMap::new(),
            outbox: Arc::default(),
            own_profile: None,
            profiles: Profiles::default(),
            link_images: HashMap::new(),
            own_playing: None,
            own_listening: None,
            games: Games::default(),
        }
    }

    fn emit(&self, event: RoomEvent) {
        let _ = self.events.send(event);
    }

    fn tag(&mut self) -> u64 {
        self.next_tag += 1;
        self.next_tag
    }

    /// Reports who is in the room after (re)joining: newcomers join, the
    /// ones gone while we were away leave.
    fn sync_people(&mut self, peers: &[PeerInfo]) {
        let present: HashSet<PeerId> = peers.iter().map(|p| p.peer_id).collect();
        for gone in self.known.difference(&present).copied().collect::<Vec<_>>() {
            self.known.remove(&gone);
            self.emit(RoomEvent::PeerLeft { peer: gone });
        }
        for other in peers {
            if self.known.insert(other.peer_id) {
                self.emit(RoomEvent::PeerJoined {
                    peer: other.peer_id,
                    name: other.name.clone(),
                    arrived: false,
                });
            }
        }
    }

    /// Ends our transmission; `error` (for the user) when it failed.
    fn stop_sharing(&mut self, error: Option<String>) {
        let Some(own) = self.own.take() else {
            return;
        };
        own.sender.stop();
        // The capture goes only after the pipeline that reads it.
        drop(own.sender);
        drop(own.keep_alive);
        self.emit(RoomEvent::OwnSharing {
            sharing: false,
            error,
        });
    }

    async fn stay<S: Future<Output = ()>>(
        &mut self,
        session: &RoomSession,
        place: &Place,
        controls: &mut UnboundedReceiver<SessionControl>,
        bus: &mut UnboundedReceiver<BusMessage>,
        mut stop: Pin<&mut S>,
        connected: &mut bool,
    ) -> Result<RoomEnd, SessionError> {
        let (wait, events) = if self.first_join {
            (JOIN_WAIT, Some(self.events.clone()))
        } else {
            (client::RETRY_FOR, None)
        };
        let mut told = false;
        let waiting = move |spent: Duration| {
            if let Some(events) = &events
                && !told
                && spent >= LINK_HINT_AFTER
            {
                told = true;
                let _ = events.send(RoomEvent::WaitingForLink);
            }
        };
        let (signaling, mut incoming) = tokio::select! {
            result = client::connect_waiting(&place.server, wait, waiting) => result?,
            () = stop.as_mut() => return Ok(RoomEnd::Stopped),
        };
        signaling.send(ClientMessage::Join {
            room: place.room.clone(),
            role: place.role,
            name: session.name.clone(),
        });
        let joined = tokio::select! {
            msg = incoming.recv() => msg,
            () = stop.as_mut() => return Ok(RoomEnd::Stopped),
        };
        let (me, peers, ice_servers) = match joined {
            Some(ServerMessage::Joined {
                peer_id,
                peers,
                ice_servers,
            }) => (peer_id, peers, ice_servers),
            Some(ServerMessage::Error { code, message }) => {
                return Err(SessionError::Refused { code, message });
            }
            None => return Err(SessionError::SignalingClosed),
            Some(_) => return Err(SessionError::UnexpectedReply),
        };
        let host = match place.role {
            Role::Host => me,
            Role::Guest => {
                peers
                    .iter()
                    .find(|p| p.role == Role::Host)
                    .ok_or(SessionError::NoHost)?
                    .peer_id
            }
        };
        let invite = place.invite.clone().or_else(|| {
            place
                .public_url
                .as_deref()
                .map(|base| place.room.invite_url(base))
        });
        tracing::info!(%me, %host, people = peers.len(), "in the room");
        self.emit(RoomEvent::Joined { me, host, invite });
        self.sync_people(&peers);

        let ice = WebrtcIce::from_servers(&ice_servers);
        let (peer_tx, mut peer_rx) = unbounded_channel::<PeerEvent>();
        let (chat_tx, mut chat) = unbounded_channel::<ChatIncoming>();
        let mesh = Mesh::new(
            &session.microphone,
            &ice,
            signaling.clone(),
            peer_tx.clone(),
            self.outbox.clone(),
            chat_tx,
        )?;
        // Choices made before (or during an earlier stay) carry over.
        mesh.set_muted(self.muted);
        mesh.set_voice_effect(self.voice_effect);
        for (peer, volume) in &self.volumes {
            mesh.set_volume(*peer, *volume);
        }
        mesh.start()?;
        let mesh_tag = self.tag();
        let _mesh_bus = forward_bus(mesh.pipeline(), Origin::Mesh, mesh_tag, &self.bus)?;
        if let Some(own) = &mut self.own {
            own.sender.relink(SenderLink {
                me,
                ice: ice.clone(),
                signaling: signaling.clone(),
                events: peer_tx.clone(),
            });
            own.reached.clear();
        }
        let mut stay = Stay {
            me,
            host,
            role: place.role,
            ice,
            signaling,
            peer_events: peer_tx,
            mesh,
            mesh_tag,
            reached: HashSet::new(),
            sharers: HashSet::new(),
            watching: HashMap::new(),
        };
        self.greet(&stay);

        let mut signaling_up = true;
        // Guest: the connection with the host is up right now (`connected`:
        // at any point of this stay).
        let mut host_up = false;
        let mut interrupted_at: Option<Instant> = None;
        let end = loop {
            let give_up_at = interrupted_at.map(|at| at + INTERRUPTION_LIMIT);
            tokio::select! {
                Some(control) = controls.recv() => self.control(&mut stay, control),
                Some(incoming) = chat.recv() => self.chat(&stay, incoming),
                msg = incoming.recv(), if signaling_up => match msg {
                    None => {
                        let keep_going = match stay.role {
                            Role::Host => !stay.mesh.is_empty(),
                            Role::Guest => *connected,
                        };
                        if !keep_going {
                            break Err(SessionError::SignalingClosed);
                        }
                        signaling_up = false;
                        tracing::warn!("signaling server gone; open connections go on, nobody new can join");
                        self.emit(RoomEvent::SignalingLost);
                    }
                    Some(ServerMessage::RoomClosed { reason }) => break Ok(RoomEnd::Closed { reason }),
                    Some(msg) => self.message(&mut stay, msg),
                },
                Some(PeerEvent { peer, stream, link }) = peer_rx.recv() => match stream {
                    None if stay.role == Role::Guest && peer == stay.host => match link {
                        // ICE reports both `connected` and `completed`.
                        PeerLink::Connected if !host_up => {
                            *connected = true;
                            host_up = true;
                            interrupted_at = None;
                            stay.reached.insert(peer);
                            self.emit(RoomEvent::PeerConnected { peer });
                        }
                        PeerLink::Connected => {}
                        PeerLink::Disconnected => {
                            host_up = false;
                            interrupted_at.get_or_insert_with(Instant::now);
                            tracing::warn!("connection to the host interrupted; waiting for it to recover");
                            self.emit(RoomEvent::PeerInterrupted { peer });
                        }
                        PeerLink::Failed if *connected => break Ok(RoomEnd::ConnectionLost),
                        PeerLink::Failed => {
                            tracing::warn!("no direct connection to the host was possible");
                            break Ok(RoomEnd::Unreachable);
                        }
                    },
                    None => match link {
                        PeerLink::Connected => {
                            if stay.reached.insert(peer) {
                                self.emit(RoomEvent::PeerConnected { peer });
                            }
                        }
                        PeerLink::Disconnected => self.emit(RoomEvent::PeerInterrupted { peer }),
                        PeerLink::Failed => {
                            if stay.reached.remove(&peer) {
                                tracing::info!(%peer, "connection lost");
                            } else {
                                tracing::warn!(%peer, "no direct connection was possible");
                                self.emit(RoomEvent::PeerUnreachable { peer });
                            }
                            if stay.role == Role::Host && !signaling_up && stay.mesh.len() <= 1 {
                                // Last one: stopping the whole pipeline below
                                // tears it down; an async removal would race
                                // with the exit.
                                self.left(&mut stay, peer);
                                break Ok(RoomEnd::Alone);
                            }
                            stay.mesh.remove(peer);
                            self.left(&mut stay, peer);
                        }
                    },
                    Some(sharer) if sharer == stay.me => self.watcher_link(peer, link),
                    Some(sharer) => self.watch_link(&mut stay, sharer, link),
                },
                () = sleep_until(give_up_at.unwrap_or_else(Instant::now)), if give_up_at.is_some() => {
                    tracing::warn!("connection to the host interrupted for too long");
                    break Ok(RoomEnd::ConnectionLost);
                }
                Some((origin, tag, msg)) = bus.recv() => {
                    if let Some(end) = self.bus_message(&mut stay, origin, tag, &msg) {
                        break end;
                    }
                }
                () = stop.as_mut() => break Ok(RoomEnd::Stopped),
            }
        };

        // The transmissions we watch resume after a reconnect (the wishes
        // stay); their pipelines belong to this stay.
        for (sharer, watching) in stay.watching.drain() {
            watching.receiver.stop();
            self.emit(RoomEvent::Watch {
                peer: sharer,
                state: WatchState::Connecting,
            });
        }
        if let Some(own) = &mut self.own {
            own.sender.drop_watchers();
        }
        stay.mesh.stop();
        // Leave the room now: otherwise our old self lingers there while we
        // join again.
        stay.signaling.close();
        end
    }

    /// Tells everyone (newcomers, after a `peer-joined`) what the server does
    /// not keep: that we are muted, that we are sharing.
    fn greet(&self, stay: &Stay) {
        if self.muted {
            stay.signaling.send(ClientMessage::Mute { muted: true });
        }
        if self.own.is_some() {
            stay.signaling
                .send(ClientMessage::Sharing { sharing: true });
        }
    }

    fn chat(&mut self, stay: &Stay, incoming: ChatIncoming) {
        let event = match incoming {
            ChatIncoming::Message {
                from,
                message: message @ ChatMessage::Profile { .. },
            } => {
                if let Some(profile) = self.profiles.announced(from, message) {
                    self.show_profile(from, profile);
                }
                self.fetch_profile(stay, from);
                return;
            }
            ChatIncoming::Ready { peer } => {
                if let Some(ours) = &self.own_profile {
                    stay.mesh.send_chat_to(peer, ours);
                }
                if let Some(ours) = &self.own_playing {
                    stay.mesh.send_chat_to(peer, &ours.message());
                }
                if let Some(ours) = &self.own_listening {
                    stay.mesh.send_chat_to(peer, ours);
                }
                if self.voice_effect.is_some() {
                    let ours = ChatMessage::VoiceEffect { on: true };
                    stay.mesh.send_chat_to(peer, &ours);
                }
                // Pictures we could not ask for before their files channel
                // opened.
                self.fetch_profile(stay, peer);
                self.fetch_game(stay, peer);
                return;
            }
            ChatIncoming::Message {
                from,
                message: ChatMessage::Playing { game },
            } => {
                let playing = self.games.announced(from, game);
                self.emit(RoomEvent::Playing {
                    peer: Some(from),
                    playing: playing.map(Box::new),
                });
                self.fetch_game(stay, from);
                return;
            }
            ChatIncoming::Message {
                from,
                message: ChatMessage::Listening { track },
            } => {
                self.emit(RoomEvent::Listening {
                    peer: Some(from),
                    track,
                });
                return;
            }
            ChatIncoming::Message {
                from,
                message: ChatMessage::VoiceEffect { on },
            } => {
                self.emit(RoomEvent::Voice(VoiceEvent::Changed { peer: from, on }));
                return;
            }
            ChatIncoming::Progress { from, id, .. } if self.games.is_fetching(from, id) => {
                return;
            }
            ChatIncoming::Complete { from, id, data } if self.games.is_fetching(from, id) => {
                if let Some(playing) = self.games.arrived(from, id, data) {
                    self.emit(RoomEvent::Playing {
                        peer: Some(from),
                        playing: Some(Box::new(playing)),
                    });
                }
                return;
            }
            ChatIncoming::Failed { from, id } if self.games.failed(from, id) => {
                tracing::info!(%from, id, "a game cover did not come");
                return;
            }
            ChatIncoming::Progress { from, id, .. } if self.profiles.is_fetching(from, id) => {
                return;
            }
            ChatIncoming::Complete { from, id, data } if self.profiles.is_fetching(from, id) => {
                if let Some(profile) = self.profiles.arrived(from, id, data) {
                    self.show_profile(from, profile);
                }
                return;
            }
            ChatIncoming::Failed { from, id } if self.profiles.failed(from, id) => {
                tracing::info!(%from, id, "a profile picture did not come");
                return;
            }
            ChatIncoming::Message {
                from,
                message:
                    ChatMessage::LinkPreview {
                        url,
                        title,
                        description,
                        site,
                        image,
                    },
            } => {
                let preview = LinkPreview {
                    url,
                    title,
                    description,
                    site,
                    image: None,
                };
                match image {
                    Some(image) if stay.mesh.request_file(from, image.id, image.size) => {
                        self.link_images.insert((from, image.id), (preview, image));
                        return;
                    }
                    _ => ChatEvent::LinkPreview {
                        from: Some(from),
                        preview: Box::new(preview),
                    },
                }
            }
            ChatIncoming::Progress { from, id, .. }
                if self.link_images.contains_key(&(from, id)) =>
            {
                return;
            }
            ChatIncoming::Complete { from, id, data }
                if self.link_images.contains_key(&(from, id)) =>
            {
                let Some((mut preview, image)) = self.link_images.remove(&(from, id)) else {
                    return;
                };
                if link_image_ok(&image, &data) {
                    preview.image = Some(data);
                } else {
                    tracing::warn!(%from, id, "a link preview's picture does not match");
                }
                ChatEvent::LinkPreview {
                    from: Some(from),
                    preview: Box::new(preview),
                }
            }
            ChatIncoming::Failed { from, id } if self.link_images.contains_key(&(from, id)) => {
                let Some((preview, _)) = self.link_images.remove(&(from, id)) else {
                    return;
                };
                ChatEvent::LinkPreview {
                    from: Some(from),
                    preview: Box::new(preview),
                }
            }
            ChatIncoming::Message {
                from,
                message:
                    ChatMessage::Text {
                        text,
                        mid,
                        reply_to,
                    },
            } => ChatEvent::Received {
                from,
                text,
                mid,
                reply_to,
            },
            ChatIncoming::Message {
                from,
                message: ChatMessage::Reaction { to, emoji, on },
            } => ChatEvent::Reaction {
                from: Some(from),
                to,
                emoji,
                on,
            },
            ChatIncoming::Message {
                from,
                message: ChatMessage::Typing { on },
            } => ChatEvent::Typing { from, on },
            ChatIncoming::Message {
                from,
                message:
                    ChatMessage::File {
                        id,
                        name,
                        size,
                        image,
                        video,
                        mid,
                        reply_to,
                    },
            } => ChatEvent::FileOffered {
                from,
                id,
                name,
                size,
                image,
                video,
                mid,
                reply_to,
            },
            // Requests and replies about files are answered by the chat.
            ChatIncoming::Message { .. } => return,
            ChatIncoming::Requested { from, id } => {
                stay.mesh.upload_file(from, id);
                return;
            }
            ChatIncoming::Progress { from, id, received } => {
                ChatEvent::FileProgress { from, id, received }
            }
            ChatIncoming::Complete { from, id, data } => ChatEvent::FileReceived { from, id, data },
            ChatIncoming::Failed { from, id } => ChatEvent::FileFailed { from, id },
        };
        self.emit(RoomEvent::Chat(event));
    }

    fn show_profile(&self, peer: PeerId, profile: Profile) {
        self.emit(RoomEvent::Profile {
            peer,
            profile: Box::new(profile),
            complete: self.profiles.complete(peer),
        });
    }

    /// Asks `peer` for their game's cover, if we lack it.
    fn fetch_game(&mut self, stay: &Stay, peer: PeerId) {
        if let Some(wanted) = self.games.missing(peer)
            && stay.mesh.request_file(peer, wanted.id, wanted.size)
        {
            self.games.fetching(peer, wanted.id);
        }
    }

    /// Asks `peer` for the pictures of their profile we lack.
    fn fetch_profile(&mut self, stay: &Stay, peer: PeerId) {
        for wanted in self.profiles.missing(peer) {
            if stay.mesh.request_file(peer, wanted.id, wanted.size) {
                self.profiles.fetching(peer, wanted.id);
            }
        }
    }

    fn control(&mut self, stay: &mut Stay, control: SessionControl) {
        match control {
            SessionControl::SetProfile(ours) => {
                let message = profile::announce(&ours, &self.outbox);
                stay.mesh.send_chat(&message);
                self.own_profile = Some(message);
            }
            SessionControl::SetPlaying(playing) => {
                let announced = game::announce(playing.as_deref(), &self.outbox);
                stay.mesh.send_chat(&announced.message());
                self.own_playing = Some(announced);
                self.emit(RoomEvent::Playing {
                    peer: None,
                    playing,
                });
            }
            SessionControl::SetListening(track) => {
                let message = ChatMessage::listening(track);
                stay.mesh.send_chat(&message);
                if let ChatMessage::Listening { track } = &message {
                    self.emit(RoomEvent::Listening {
                        peer: None,
                        track: track.clone(),
                    });
                }
                self.own_listening = Some(message);
            }
            SessionControl::SetMuted(muted) => {
                self.muted = muted;
                stay.mesh.set_muted(muted);
                stay.signaling.send(ClientMessage::Mute { muted });
            }
            SessionControl::SetVoiceEffect(effect) => {
                stay.mesh.set_voice_effect(effect);
                if effect.is_some() != self.voice_effect.is_some() {
                    stay.mesh.send_chat(&ChatMessage::VoiceEffect {
                        on: effect.is_some(),
                    });
                }
                self.voice_effect = effect;
            }
            SessionControl::RecordVoice => {
                let events = self.events.clone();
                stay.mesh.record_voice(move |samples| {
                    let _ = events.send(RoomEvent::Voice(VoiceEvent::Recorded(samples)));
                });
            }
            SessionControl::HoldVoice(held) => stay.mesh.hold_voice(held),
            SessionControl::SetVolume { peer, volume } => {
                self.volumes.insert(peer, volume);
                stay.mesh.set_volume(peer, volume);
            }
            SessionControl::SendChat { text, reply_to } => {
                let event = send_chat(&text, reply_to, |m| stay.mesh.send_chat(m));
                self.emit(RoomEvent::Chat(event));
            }
            SessionControl::SendFile {
                name,
                data,
                reply_to,
            } => {
                let event = send_file(&name, data, reply_to, &self.outbox, |m| {
                    stay.mesh.send_chat(m)
                });
                self.emit(RoomEvent::Chat(event));
            }
            SessionControl::SetTyping(on) => {
                stay.mesh.send_chat(&ChatMessage::Typing { on });
            }
            SessionControl::React { to, emoji, on } => {
                match ChatMessage::reaction(to, &emoji, on) {
                    Ok(message) => {
                        stay.mesh.send_chat(&message);
                        self.emit(RoomEvent::Chat(ChatEvent::Reaction {
                            from: None,
                            to,
                            emoji,
                            on,
                        }));
                    }
                    Err(err) => tracing::warn!("reaction not sent: {err}"),
                }
            }
            SessionControl::SendLinkPreview(preview) => {
                if let Some(event) =
                    send_link_preview(*preview, &self.outbox, |m| stay.mesh.send_chat(m))
                {
                    self.emit(RoomEvent::Chat(event));
                }
            }
            SessionControl::RequestFile { from, id, size } => {
                if !stay.mesh.request_file(from, id, size) {
                    self.emit(RoomEvent::Chat(ChatEvent::FileFailed { from, id }));
                }
            }
            SessionControl::StartSharing(sharing) => self.start_sharing(stay, *sharing),
            SessionControl::StopSharing => {
                if self.own.is_some() {
                    self.stop_sharing(None);
                    stay.signaling
                        .send(ClientMessage::Sharing { sharing: false });
                }
            }
            SessionControl::Watch { peer, sink } => {
                let volume = self.wishes.get(&peer).map_or(1.0, |w| w.volume);
                self.wishes.insert(peer, Wish { sink, volume });
                if stay.sharers.contains(&peer) && !stay.watching.contains_key(&peer) {
                    self.start_watching(stay, peer);
                }
            }
            SessionControl::Unwatch(peer) => {
                self.wishes.remove(&peer);
                if let Some(watching) = stay.watching.remove(&peer) {
                    watching.receiver.stop();
                    stay.signaling.send(ClientMessage::Watch {
                        to: peer,
                        watching: false,
                    });
                }
            }
            SessionControl::SetTransmissionVolume { peer, volume } => {
                if let Some(wish) = self.wishes.get_mut(&peer) {
                    wish.volume = volume;
                }
                if let Some(watching) = stay.watching.get(&peer) {
                    watching.receiver.set_volume(volume);
                }
            }
        }
    }

    fn start_sharing(&mut self, stay: &Stay, sharing: Sharing) {
        // One transmission at a time: a new one replaces the old.
        self.stop_sharing(None);
        let link = SenderLink {
            me: stay.me,
            ice: stay.ice.clone(),
            signaling: stay.signaling.clone(),
            events: stay.peer_events.clone(),
        };
        let tag = self.tag();
        let started = Sender::new(&sharing.config, link)
            .map_err(SessionError::from)
            .and_then(|sender| {
                sender.start()?;
                let bus = forward_bus(sender.pipeline(), Origin::Sharing, tag, &self.bus)?;
                Ok((sender, bus))
            });
        let (sender, bus) = match started {
            Ok(started) => started,
            Err(err) => {
                tracing::error!("cannot share the screen: {err}");
                self.emit(RoomEvent::OwnSharing {
                    sharing: false,
                    error: Some(format!("A transmissão não começou: {err}")),
                });
                return;
            }
        };
        tracing::info!("sharing the screen");
        self.own = Some(Own {
            sender,
            keep_alive: sharing.keep_alive,
            tag,
            _bus: bus,
            reached: HashSet::new(),
        });
        stay.signaling
            .send(ClientMessage::Sharing { sharing: true });
        self.emit(RoomEvent::OwnSharing {
            sharing: true,
            error: None,
        });
    }

    fn start_watching(&mut self, stay: &mut Stay, peer: PeerId) {
        let Some(wish) = self.wishes.get(&peer) else {
            return;
        };
        let config = ReceiverConfig {
            latency_ms: DEFAULT_LATENCY_MS,
            video_sink: wish.sink.clone(),
            volume: wish.volume,
        };
        let tag = self.tag();
        let started = Receiver::new(
            peer,
            &stay.ice,
            &config,
            stay.signaling.clone(),
            stay.peer_events.clone(),
        )
        .map_err(SessionError::from)
        .and_then(|receiver| {
            receiver.start()?;
            let bus = forward_bus(receiver.pipeline(), Origin::Watch(peer), tag, &self.bus)?;
            Ok((receiver, bus))
        });
        match started {
            Ok((receiver, bus)) => {
                stay.watching.insert(
                    peer,
                    Watching {
                        receiver,
                        tag,
                        _bus: bus,
                        opened: false,
                    },
                );
                stay.signaling.send(ClientMessage::Watch {
                    to: peer,
                    watching: true,
                });
                self.emit(RoomEvent::Watch {
                    peer,
                    state: WatchState::Connecting,
                });
            }
            Err(err) => {
                tracing::error!(%peer, "cannot watch: {err}");
                self.wishes.remove(&peer);
                self.emit(RoomEvent::Watch {
                    peer,
                    state: WatchState::Ended(WatchEnd::Failed),
                });
            }
        }
    }

    /// Stops watching `peer` for good (the wish goes too).
    fn end_watching(&mut self, stay: &mut Stay, peer: PeerId, why: WatchEnd) {
        let Some(watching) = stay.watching.remove(&peer) else {
            self.wishes.remove(&peer);
            return;
        };
        watching.receiver.stop();
        self.wishes.remove(&peer);
        if why != WatchEnd::Stopped {
            // Let the sharer free the connection now, not in ~30 s.
            stay.signaling.send(ClientMessage::Watch {
                to: peer,
                watching: false,
            });
        }
        self.emit(RoomEvent::Watch {
            peer,
            state: WatchState::Ended(why),
        });
    }

    /// Someone is gone: their connections, their transmission, our
    /// transmission to them.
    fn left(&mut self, stay: &mut Stay, peer: PeerId) {
        self.speaking.forget(peer);
        self.profiles.forget(peer);
        self.link_images.retain(|(from, _), _| *from != peer);
        self.games.forget(peer);
        stay.reached.remove(&peer);
        if stay.sharers.remove(&peer) {
            self.emit(RoomEvent::Sharing {
                peer,
                sharing: false,
            });
        }
        self.end_watching(stay, peer, WatchEnd::Stopped);
        self.lose_watcher(peer);
        if self.known.remove(&peer) {
            self.emit(RoomEvent::PeerLeft { peer });
        }
    }

    /// `peer` no longer watches our transmission.
    fn lose_watcher(&mut self, peer: PeerId) {
        let Some(own) = &mut self.own else {
            return;
        };
        if own.sender.is_watched_by(peer) {
            own.sender.remove_watcher(peer);
            own.reached.remove(&peer);
            self.emit(RoomEvent::Watcher {
                peer,
                watching: false,
            });
        }
    }

    fn message(&mut self, stay: &mut Stay, msg: ServerMessage) {
        let result = match &msg {
            ServerMessage::Error { code, message } => {
                tracing::warn!(?code, "server error: {message}");
                Ok(())
            }
            ServerMessage::Mute { from, muted } => {
                self.emit(RoomEvent::Voice(VoiceEvent::Muted {
                    peer: *from,
                    muted: *muted,
                }));
                Ok(())
            }
            ServerMessage::Sharing { from, sharing } => {
                let changed = if *sharing {
                    stay.sharers.insert(*from)
                } else {
                    stay.sharers.remove(from)
                };
                if changed {
                    self.emit(RoomEvent::Sharing {
                        peer: *from,
                        sharing: *sharing,
                    });
                }
                if *sharing {
                    if self.wishes.contains_key(from) && !stay.watching.contains_key(from) {
                        self.start_watching(stay, *from);
                    }
                } else if stay.watching.contains_key(from) {
                    self.end_watching(stay, *from, WatchEnd::Stopped);
                }
                Ok(())
            }
            ServerMessage::Watch { from, watching } => match &mut self.own {
                Some(own) if *watching => {
                    let added = own.sender.add_watcher(*from);
                    if added.is_ok() {
                        self.emit(RoomEvent::Watcher {
                            peer: *from,
                            watching: true,
                        });
                    }
                    added
                }
                Some(_) => {
                    self.lose_watcher(*from);
                    Ok(())
                }
                // Not sharing (any more); they learn it from `sharing`.
                None => Ok(()),
            },
            ServerMessage::PeerJoined { peer_id, name } => {
                if self.known.insert(*peer_id) {
                    self.emit(RoomEvent::PeerJoined {
                        peer: *peer_id,
                        name: name.clone(),
                        arrived: true,
                    });
                }
                self.greet(stay);
                stay.mesh.handle(&msg)
            }
            ServerMessage::PeerLeft { peer_id, .. } => {
                let peer = *peer_id;
                stay.mesh.remove(peer);
                self.left(stay, peer);
                Ok(())
            }
            ServerMessage::Offer { stream, .. }
            | ServerMessage::Answer { stream, .. }
            | ServerMessage::Candidate { stream, .. } => match *stream {
                None => stay.mesh.handle(&msg),
                Some(sharer) if sharer == stay.me => match &mut self.own {
                    Some(own) => own.sender.handle(&msg),
                    None => Ok(()),
                },
                Some(sharer) => match stay.watching.get_mut(&sharer) {
                    Some(watching) => watching.receiver.handle(&msg),
                    None => Ok(()),
                },
            },
            _ => Ok(()),
        };
        if let Err(err) = result {
            tracing::warn!("{err}");
        }
    }

    /// The connection carrying our transmission to `peer`.
    fn watcher_link(&mut self, peer: PeerId, link: PeerLink) {
        match link {
            PeerLink::Connected => {
                // ICE reports both `connected` and `completed`.
                if let Some(own) = &mut self.own
                    && own.reached.insert(peer)
                {
                    own.sender.request_keyframe();
                }
            }
            PeerLink::Disconnected => {}
            PeerLink::Failed => {
                tracing::info!(%peer, "connection to a watcher lost");
                self.lose_watcher(peer);
            }
        }
    }

    /// The connection carrying `sharer`'s transmission to us.
    fn watch_link(&mut self, stay: &mut Stay, sharer: PeerId, link: PeerLink) {
        let Some(watching) = stay.watching.get_mut(&sharer) else {
            return;
        };
        let state = match link {
            PeerLink::Connected if watching.opened => return,
            PeerLink::Connected => {
                watching.opened = true;
                WatchState::Playing
            }
            PeerLink::Disconnected => WatchState::Interrupted,
            // Had worked: keep wanting it. Ask again now if they still
            // share; otherwise when they announce it again (after one of us
            // rejoins the room, say).
            PeerLink::Failed if watching.opened => {
                tracing::info!(%sharer, "transmission dropped; asking for it again");
                if let Some(watching) = stay.watching.remove(&sharer) {
                    watching.receiver.stop();
                }
                if stay.sharers.contains(&sharer) {
                    self.start_watching(stay, sharer);
                } else {
                    self.emit(RoomEvent::Watch {
                        peer: sharer,
                        state: WatchState::Connecting,
                    });
                }
                return;
            }
            PeerLink::Failed => {
                self.end_watching(stay, sharer, WatchEnd::Unreachable);
                return;
            }
        };
        self.emit(RoomEvent::Watch {
            peer: sharer,
            state,
        });
    }

    /// Returns how the stay ends, if this message ends it.
    fn bus_message(
        &mut self,
        stay: &mut Stay,
        origin: Origin,
        tag: u64,
        msg: &gst::Message,
    ) -> Option<Result<RoomEnd, SessionError>> {
        let outcome = bus_outcome(msg);
        match origin {
            Origin::Mesh if tag == stay.mesh_tag => match outcome {
                BusOutcome::Continue => {
                    if let Some((who, speaking)) = self.speaking.update(msg) {
                        self.emit(RoomEvent::Voice(VoiceEvent::Speaking { who, speaking }));
                    }
                    None
                }
                BusOutcome::Eos => Some(Err(SessionError::Pipeline(
                    "the voice pipeline ended".into(),
                ))),
                BusOutcome::Error(err) | BusOutcome::CaptureOver(err) => {
                    Some(Err(SessionError::Pipeline(err)))
                }
            },
            Origin::Sharing if self.own.as_ref().is_some_and(|own| own.tag == tag) => {
                let error = match outcome {
                    BusOutcome::Continue => return None,
                    // Stopped from the system (GNOME's top bar, KDE's tray):
                    // as if "Parar de transmitir" was clicked.
                    BusOutcome::Eos => {
                        tracing::info!("the screen capture ended");
                        None
                    }
                    BusOutcome::CaptureOver(detail) => {
                        tracing::info!("the screen capture ended: {detail}");
                        None
                    }
                    BusOutcome::Error(err) => {
                        Some(format!("A transmissão parou com um erro: {err}"))
                    }
                };
                self.stop_sharing(error);
                stay.signaling
                    .send(ClientMessage::Sharing { sharing: false });
                None
            }
            Origin::Watch(peer)
                if stay.watching.get(&peer).is_some_and(|w| w.tag == tag)
                    && !matches!(outcome, BusOutcome::Continue) =>
            {
                tracing::warn!(%peer, "the transmission's pipeline stopped");
                self.end_watching(stay, peer, WatchEnd::Failed);
                None
            }
            // From a pipeline already gone.
            _ => None,
        }
    }
}

// ------------------------------------------------------------- helpers ----

enum BusOutcome {
    Continue,
    Eos,
    Error(String),
    /// The screen capture ended or failed ([`crate::sender::SCREEN_SOURCE`]).
    CaptureOver(String),
}

fn bus_outcome(msg: &gst::Message) -> BusOutcome {
    match msg.view() {
        gst::MessageView::Error(err) => {
            let detail = format!(
                "{} (from {:?}: {:?})",
                err.error(),
                err.src().map(|s| s.path_string()),
                err.debug()
            );
            if err
                .src()
                .is_some_and(|s| s.name() == crate::sender::SCREEN_SOURCE)
            {
                BusOutcome::CaptureOver(detail)
            } else {
                BusOutcome::Error(detail)
            }
        }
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
    fn guest_signaling_url_precedence() {
        let invite = format!("https://abc.trycloudflare.com/s/{ID}");
        assert_eq!(signaling_url_for(&invite, Some("ws://x/ws")), "ws://x/ws");
        assert_eq!(
            signaling_url_for(&invite, None),
            "wss://abc.trycloudflare.com/ws"
        );
    }

    #[test]
    fn retries_only_what_a_reconnect_can_fix() {
        assert!(worth_retrying(&Ok(RoomEnd::ConnectionLost)));
        assert!(worth_retrying(&Ok(RoomEnd::Unreachable)));
        assert!(worth_retrying(&Err(SessionError::SignalingClosed)));
        assert!(worth_retrying(&Err(SessionError::Refused {
            code: ErrorCode::RoomFull,
            message: String::new(),
        })));
        assert!(!worth_retrying(&Ok(RoomEnd::Stopped)));
        assert!(!worth_retrying(&Ok(RoomEnd::Closed {
            reason: String::new()
        })));
        assert!(!worth_retrying(&Err(SessionError::Refused {
            code: ErrorCode::RoomNotFound,
            message: String::new(),
        })));
    }

    #[test]
    fn link_previews_keep_their_picture_for_whoever_asks() {
        let outbox = Outbox::default();
        // An 8×6 orange PNG.
        const PNG: &[u8] = &[
            137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 8, 0, 0, 0, 6,
            8, 2, 0, 0, 0, 113, 103, 72, 172, 0, 0, 0, 20, 73, 68, 65, 84, 120, 156, 99, 252, 95,
            37, 197, 128, 13, 48, 97, 21, 165, 147, 4, 0, 237, 251, 1, 159, 232, 161, 232, 254, 0,
            0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
        ];
        let png = glib::Bytes::from_static(PNG);
        let mut sent = Vec::new();
        let event = send_link_preview(
            LinkPreview {
                url: "https://a.com/x".into(),
                title: " Título ".into(),
                description: String::new(),
                site: "A".into(),
                image: Some(png.clone()),
            },
            &outbox,
            |m| {
                sent.push(m.clone());
                1
            },
        );
        let Some(ChatEvent::LinkPreview { from, preview }) = event else {
            panic!("no preview shown: {event:?}");
        };
        assert_eq!(from, None);
        assert_eq!(preview.title, "Título");
        assert_eq!(preview.image.as_ref(), Some(&png));
        let [
            ChatMessage::LinkPreview {
                image: Some(image), ..
            },
        ] = &sent[..]
        else {
            panic!("not sent: {sent:?}");
        };
        assert!(link_image_ok(image, &png));
        assert_eq!(outbox.get(image.id).as_deref(), Some(&png[..]));
        assert!(!link_image_ok(image, &glib::Bytes::from_static(b"other")));

        // Not a link, or nothing to show: nothing sent.
        let none = send_link_preview(
            LinkPreview {
                url: "ftp://a.com".into(),
                title: "x".into(),
                description: String::new(),
                site: String::new(),
                image: None,
            },
            &outbox,
            |_| panic!("sent"),
        );
        assert_eq!(none, None);
    }

    #[test]
    fn chat_sends_only_clean_text() {
        let mut sent = Vec::new();
        let event = send_chat("  oi\u{7}  ", Some(MessageId(5)), |m| {
            sent.push(m.clone());
            2
        });
        let ChatEvent::Sent {
            text,
            mid: Some(mid),
            reply_to: Some(MessageId(5)),
            delivered: 2,
        } = event
        else {
            panic!("not sent as a reply: {event:?}");
        };
        assert_eq!(text, "oi");
        // The others point at it by the same id.
        assert!(matches!(
            &sent[..],
            [ChatMessage::Text { mid: Some(m), reply_to: Some(MessageId(5)), .. }] if *m == mid
        ));

        let event = send_chat("   ", None, |_| unreachable!("nothing to send"));
        assert!(matches!(event, ChatEvent::Rejected { .. }));
        let long = "x".repeat(harmony_protocol::MAX_TEXT_CHARS + 1);
        let event = send_chat(&long, None, |_| unreachable!("too long"));
        assert!(matches!(event, ChatEvent::Rejected { reason } if reason.contains("2000")));

        let names = HashMap::from([(PeerId(7), "Ana".to_owned())]);
        let line = |event| chat_line(&event, &names).unwrap_or_default();
        assert_eq!(
            line(ChatEvent::Received {
                from: PeerId(7),
                text: "oi".into(),
                mid: None,
                reply_to: None
            }),
            "[Ana] oi"
        );
        assert_eq!(
            line(ChatEvent::Received {
                from: PeerId(8),
                text: "oi".into(),
                mid: Some(MessageId(0xab)),
                reply_to: None
            }),
            "[alguém] oi  #00000000000000ab"
        );
        assert!(
            line(ChatEvent::Sent {
                text: "oi".into(),
                mid: None,
                reply_to: None,
                delivered: 0
            })
            .contains("ninguém")
        );
    }

    #[test]
    fn typed_lines_answer_and_react() {
        let typed = |line: &str| super::typed(line.to_owned());
        assert!(matches!(
            typed("oi"),
            Some(SessionControl::SendChat { text, reply_to: None }) if text == "oi"
        ));
        assert!(matches!(
            typed("/responder 00000000000000ab sim, vamos"),
            Some(SessionControl::SendChat { text, reply_to: Some(MessageId(0xab)) })
                if text == "sim, vamos"
        ));
        assert!(matches!(
            typed("/reagir 00000000000000ab 🔥"),
            Some(SessionControl::React { to: MessageId(0xab), emoji, on: true }) if emoji == "🔥"
        ));
        assert!(matches!(
            typed("/digitando"),
            Some(SessionControl::SetTyping(true))
        ));
        assert!(typed("/responder oi").is_none());
        assert!(typed("/reagir xyz 🔥").is_none());
    }

    #[test]
    fn files_are_offered_and_kept() {
        let outbox = Outbox::default();
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\0\x10\0\0\0\x10\x08\x06\0\0\0";
        let mut sent = Vec::new();
        let event = send_file(
            "../fotos/praia.png",
            glib::Bytes::from_static(png),
            None,
            &outbox,
            |m| {
                sent.push(m.clone());
                1
            },
        );
        let ChatEvent::FileSent {
            id,
            name,
            size,
            image,
            mid,
            delivered,
            ..
        } = event
        else {
            panic!("not sent: {event:?}");
        };
        assert_eq!(
            (name.as_str(), size, image, delivered),
            ("praia.png", 29, true, 1)
        );
        assert_eq!(
            sent,
            [ChatMessage::File {
                id,
                name: "praia.png".into(),
                size: 29,
                image: true,
                video: false,
                mid,
                reply_to: None
            }]
        );
        assert!(mid.is_some());

        let text = send_file(
            "a.txt",
            glib::Bytes::from_static(b"oi"),
            None,
            &outbox,
            |_| 0,
        );
        assert!(matches!(
            text,
            ChatEvent::FileSent {
                image: false,
                video: false,
                ..
            }
        ));
        let mp4 = send_file(
            "jogada.mp4",
            glib::Bytes::from_static(b"\0\0\0\x20ftypisom\0\0\x02\0"),
            None,
            &outbox,
            |_| 1,
        );
        assert!(matches!(mp4, ChatEvent::FileSent { video: true, .. }));
        let empty = send_file("a", glib::Bytes::from_static(b""), None, &outbox, |_| {
            unreachable!("empty")
        });
        assert!(matches!(empty, ChatEvent::Rejected { reason } if reason.contains("vazio")));
    }

    #[test]
    fn file_sizes_for_people() {
        assert_eq!(file_size(830), "830 bytes");
        assert_eq!(file_size(12 * 1024), "12 KB");
        assert_eq!(file_size(1536 * 1024), "1,5 MB");
        assert_eq!(file_size(MAX_FILE_BYTES), "25 MB");
    }

    fn person(id: u64, name: &str, role: Role) -> PeerInfo {
        PeerInfo {
            peer_id: PeerId(id),
            name: name.into(),
            role,
        }
    }

    #[test]
    fn rejoining_reports_only_the_changes() {
        let (events, mut rx) = unbounded_channel();
        let (bus, _bus_rx) = unbounded_channel();
        let mut room = Room::new(events, bus);
        let host = person(1, "Host", Role::Host);
        room.sync_people(&[host.clone(), person(2, "Ana", Role::Guest)]);
        let first: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert_eq!(first.len(), 2, "{first:?}");

        // Back after a drop (with a new id of our own): Ana left, Bia came.
        room.sync_people(&[host, person(3, "Bia", Role::Guest)]);
        let again: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert_eq!(
            again,
            vec![
                RoomEvent::PeerLeft { peer: PeerId(2) },
                RoomEvent::PeerJoined {
                    peer: PeerId(3),
                    name: "Bia".into(),
                    arrived: false,
                },
            ]
        );
    }

    #[test]
    fn the_end_of_the_screen_capture_is_no_error() {
        gst::init().unwrap();
        let error = |name: &str| {
            let element = gst::ElementFactory::make("fakesrc")
                .name(name)
                .build()
                .unwrap();
            gst::message::Error::builder(
                gst::ResourceError::Failed,
                "stream error: target not found",
            )
            .src(&element)
            .build()
        };
        assert!(matches!(
            bus_outcome(&error(crate::sender::SCREEN_SOURCE)),
            BusOutcome::CaptureOver(_)
        ));
        assert!(matches!(
            bus_outcome(&error("encoder")),
            BusOutcome::Error(_)
        ));
    }
}
