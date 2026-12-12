use std::fmt;

use serde::{Deserialize, Serialize};

use crate::RoomId;
use crate::chat::BIDI_CONTROLS;

/// Maximum number of guests in a room (the host is not counted): rooms hold
/// up to 5 people.
pub const MAX_GUESTS: usize = 4;

/// Maximum length of a display name, in characters.
pub const MAX_NAME_CHARS: usize = 32;

/// A name as people chose it, if fit for a room: trimmed, 1 to
/// [`MAX_NAME_CHARS`] characters, on one line, with no control characters
/// and none that turn the direction of the text (they could make a name
/// pose as another, or as a notice from the app).
pub fn valid_name(name: &str) -> Option<&str> {
    let name = name.trim();
    let fits = (1..=MAX_NAME_CHARS).contains(&name.chars().count());
    (fits
        && name
            .chars()
            .all(|c| !c.is_control() && !BIDI_CONTROLS.contains(&c)))
    .then_some(name)
}

/// A name from someone else made fit to show, whatever came: what
/// [`valid_name`] rejects is taken out, and the rest cut to
/// [`MAX_NAME_CHARS`]. The server checks names already; this guards against
/// a server that does not (it runs on the machine of whoever opened the room).
pub fn display_name(name: &str) -> String {
    let kept: String = name
        .chars()
        .filter(|c| !c.is_control() && !BIDI_CONTROLS.contains(c))
        .collect();
    let name: String = kept.trim().chars().take(MAX_NAME_CHARS).collect();
    match name.trim_end() {
        "" => "Sem nome".to_owned(),
        name => name.to_owned(),
    }
}

/// Server-assigned identifier of a connection inside a room.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PeerId(pub u64);

impl fmt::Display for PeerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Everyone in a room talks, chats and may share the screen; the roles only
/// say who opened it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// Opened the room (and runs its signaling server); the room ends when
    /// the host leaves.
    Host,
    /// Joined through the invite.
    Guest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerInfo {
    pub peer_id: PeerId,
    pub name: String,
    pub role: Role,
}

/// STUN/TURN server in the shape of WebRTC's `RTCIceServer`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IceServer {
    pub urls: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ClientMessage {
    Join {
        room: RoomId,
        role: Role,
        name: String,
    },
    Offer {
        to: PeerId,
        sdp: String,
        /// See [`Stream`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stream: Stream,
    },
    Answer {
        to: PeerId,
        sdp: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stream: Stream,
    },
    Candidate {
        to: PeerId,
        candidate: String,
        #[serde(default)]
        sdp_mid: Option<String>,
        sdp_m_line_index: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stream: Stream,
    },
    Mute {
        muted: bool,
    },
    /// Started or stopped sharing the screen; to everyone.
    Sharing {
        sharing: bool,
    },
    /// Asks `to` for its transmission (or says we stopped watching).
    Watch {
        to: PeerId,
        watching: bool,
    },
}

/// Which connection between two peers an SDP or candidate belongs to: `None`
/// is the mesh connection (voice + chat), `Some(sharer)` the one carrying
/// `sharer`'s transmission. Two people may watch each other at once, so the
/// sharer's id, not just "a transmission", tells them apart.
pub type Stream = Option<PeerId>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ServerMessage {
    Joined {
        peer_id: PeerId,
        ice_servers: Vec<IceServer>,
        /// Peers already in the room, host included.
        peers: Vec<PeerInfo>,
    },
    PeerJoined {
        peer_id: PeerId,
        name: String,
    },
    PeerLeft {
        peer_id: PeerId,
        name: String,
    },
    Offer {
        from: PeerId,
        sdp: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stream: Stream,
    },
    Answer {
        from: PeerId,
        sdp: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stream: Stream,
    },
    Candidate {
        from: PeerId,
        candidate: String,
        #[serde(default)]
        sdp_mid: Option<String>,
        sdp_m_line_index: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stream: Stream,
    },
    Mute {
        from: PeerId,
        muted: bool,
    },
    Sharing {
        from: PeerId,
        sharing: bool,
    },
    Watch {
        from: PeerId,
        watching: bool,
    },
    RoomClosed {
        reason: String,
    },
    Error {
        code: ErrorCode,
        message: String,
    },
}

impl ServerMessage {
    /// The message with every name in it made fit to show
    /// ([`display_name`]); called on whatever the server sends.
    #[must_use]
    pub fn with_clean_names(mut self) -> Self {
        match &mut self {
            Self::Joined { peers, .. } => {
                for peer in peers {
                    peer.name = display_name(&peer.name);
                }
            }
            Self::PeerJoined { name, .. } | Self::PeerLeft { name, .. } => {
                *name = display_name(name);
            }
            _ => {}
        }
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "kebab-case")]
pub enum ErrorCode {
    #[error("message is not valid JSON for this protocol")]
    InvalidMessage,
    #[error(
        "name must have 1 to {MAX_NAME_CHARS} characters, on one line, without control characters"
    )]
    InvalidName,
    #[error("send join before any other message")]
    NotJoined,
    #[error("this connection already joined a room")]
    AlreadyJoined,
    #[error("room does not exist")]
    RoomNotFound,
    #[error("room already has a host")]
    RoomExists,
    #[error("room already has {MAX_GUESTS} guests")]
    RoomFull,
    #[error("target peer is not in this room")]
    UnknownPeer,
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn room() -> RoomId {
        "0123456789abcdef0123456789abcdef".parse().unwrap()
    }

    fn assert_client(msg: ClientMessage, expected: Value) {
        assert_eq!(serde_json::to_value(&msg).unwrap(), expected);
        assert_eq!(
            serde_json::from_value::<ClientMessage>(expected).unwrap(),
            msg
        );
    }

    fn assert_server(msg: ServerMessage, expected: Value) {
        assert_eq!(serde_json::to_value(&msg).unwrap(), expected);
        assert_eq!(
            serde_json::from_value::<ServerMessage>(expected).unwrap(),
            msg
        );
    }

    #[test]
    fn client_messages_match_wire_format() {
        assert_client(
            ClientMessage::Join {
                room: room(),
                role: Role::Guest,
                name: "Ana".into(),
            },
            json!({"type": "join", "room": "0123456789abcdef0123456789abcdef", "role": "guest", "name": "Ana"}),
        );
        assert_client(
            ClientMessage::Offer {
                to: PeerId(2),
                sdp: "v=0".into(),
                stream: None,
            },
            json!({"type": "offer", "to": 2, "sdp": "v=0"}),
        );
        assert_client(
            ClientMessage::Answer {
                to: PeerId(2),
                sdp: "v=0".into(),
                stream: Some(PeerId(2)),
            },
            json!({"type": "answer", "to": 2, "sdp": "v=0", "stream": 2}),
        );
        assert_client(
            ClientMessage::Sharing { sharing: true },
            json!({"type": "sharing", "sharing": true}),
        );
        assert_client(
            ClientMessage::Watch {
                to: PeerId(4),
                watching: false,
            },
            json!({"type": "watch", "to": 4, "watching": false}),
        );
        assert_client(
            ClientMessage::Candidate {
                to: PeerId(1),
                candidate: "candidate:1 1 UDP 1 10.0.0.1 5000 typ host".into(),
                sdp_mid: Some("0".into()),
                sdp_m_line_index: 0,
                stream: None,
            },
            json!({
                "type": "candidate", "to": 1,
                "candidate": "candidate:1 1 UDP 1 10.0.0.1 5000 typ host",
                "sdpMid": "0", "sdpMLineIndex": 0
            }),
        );
        assert_client(
            ClientMessage::Mute { muted: true },
            json!({"type": "mute", "muted": true}),
        );
    }

    #[test]
    fn server_messages_match_wire_format() {
        assert_server(
            ServerMessage::Joined {
                peer_id: PeerId(3),
                ice_servers: vec![IceServer {
                    urls: vec!["stun:stun.example.org:3478".into()],
                    username: None,
                    credential: None,
                }],
                peers: vec![PeerInfo {
                    peer_id: PeerId(1),
                    name: "Host".into(),
                    role: Role::Host,
                }],
            },
            json!({
                "type": "joined", "peerId": 3,
                "iceServers": [{"urls": ["stun:stun.example.org:3478"]}],
                "peers": [{"peerId": 1, "name": "Host", "role": "host"}]
            }),
        );
        assert_server(
            ServerMessage::PeerLeft {
                peer_id: PeerId(3),
                name: "Ana".into(),
            },
            json!({"type": "peer-left", "peerId": 3, "name": "Ana"}),
        );
        assert_server(
            ServerMessage::RoomClosed {
                reason: "host-left".into(),
            },
            json!({"type": "room-closed", "reason": "host-left"}),
        );
        assert_server(
            ServerMessage::Error {
                code: ErrorCode::RoomFull,
                message: "full".into(),
            },
            json!({"type": "error", "code": "room-full", "message": "full"}),
        );
    }

    #[test]
    fn candidate_without_sdp_mid_is_accepted() {
        let msg: ClientMessage = serde_json::from_value(
            json!({"type": "candidate", "to": 1, "candidate": "c", "sdpMLineIndex": 1}),
        )
        .unwrap();
        assert!(matches!(
            msg,
            ClientMessage::Candidate { sdp_mid: None, .. }
        ));
    }

    #[test]
    fn invalid_room_id_is_rejected() {
        let result = serde_json::from_value::<ClientMessage>(
            json!({"type": "join", "room": "short", "role": "host", "name": "x"}),
        );
        assert!(result.is_err());
    }

    #[test]
    fn names_are_checked() {
        assert_eq!(valid_name("  Ana  "), Some("Ana"));
        assert_eq!(valid_name("João & Cia"), Some("João & Cia"));
        assert_eq!(
            valid_name(&"x".repeat(MAX_NAME_CHARS)).map(str::len),
            Some(32)
        );
        for bad in [
            "",
            "   ",
            "Ana\nAdmin",
            "Ana\tB",
            "Ana\u{202e}ilA",
            "a\u{2066}b",
            "a\u{0}b",
        ] {
            assert_eq!(valid_name(bad), None, "{bad:?}");
        }
        assert_eq!(valid_name(&"x".repeat(MAX_NAME_CHARS + 1)), None);
    }

    #[test]
    fn names_from_others_are_cleaned() {
        assert_eq!(
            display_name("Ana\n[Harmony] Sala encerrada"),
            "Ana[Harmony] Sala encerrada"
        );
        assert_eq!(display_name("\u{202e}anA"), "anA");
        assert_eq!(display_name(" \u{7} "), "Sem nome");
        assert_eq!(
            display_name(&"é".repeat(40)).chars().count(),
            MAX_NAME_CHARS
        );
        let msg = ServerMessage::PeerJoined {
            peer_id: PeerId(2),
            name: "Bia\r\nOi".into(),
        };
        assert_eq!(
            msg.with_clean_names(),
            ServerMessage::PeerJoined {
                peer_id: PeerId(2),
                name: "BiaOi".into()
            }
        );
    }
}
