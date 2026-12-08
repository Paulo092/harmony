use std::fmt;

use serde::{Deserialize, Serialize};

use crate::RoomId;

/// Maximum number of viewers in a room (the host is not counted).
pub const MAX_VIEWERS: usize = 4;

/// Maximum length of a display name, in characters.
pub const MAX_NAME_CHARS: usize = 32;

/// Server-assigned identifier of a connection inside a room.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PeerId(pub u64);

impl fmt::Display for PeerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Host,
    Viewer,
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
    },
    Answer {
        to: PeerId,
        sdp: String,
    },
    Candidate {
        to: PeerId,
        candidate: String,
        #[serde(default)]
        sdp_mid: Option<String>,
        sdp_m_line_index: u32,
    },
    Mute {
        muted: bool,
    },
}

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
    },
    Answer {
        from: PeerId,
        sdp: String,
    },
    Candidate {
        from: PeerId,
        candidate: String,
        #[serde(default)]
        sdp_mid: Option<String>,
        sdp_m_line_index: u32,
    },
    Mute {
        from: PeerId,
        muted: bool,
    },
    RoomClosed {
        reason: String,
    },
    Error {
        code: ErrorCode,
        message: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "kebab-case")]
pub enum ErrorCode {
    #[error("message is not valid JSON for this protocol")]
    InvalidMessage,
    #[error("name must have 1 to {MAX_NAME_CHARS} characters")]
    InvalidName,
    #[error("send join before any other message")]
    NotJoined,
    #[error("this connection already joined a room")]
    AlreadyJoined,
    #[error("room does not exist")]
    RoomNotFound,
    #[error("room already has a host")]
    RoomExists,
    #[error("room already has {MAX_VIEWERS} viewers")]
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
                role: Role::Viewer,
                name: "Ana".into(),
            },
            json!({"type": "join", "room": "0123456789abcdef0123456789abcdef", "role": "viewer", "name": "Ana"}),
        );
        assert_client(
            ClientMessage::Offer {
                to: PeerId(2),
                sdp: "v=0".into(),
            },
            json!({"type": "offer", "to": 2, "sdp": "v=0"}),
        );
        assert_client(
            ClientMessage::Candidate {
                to: PeerId(1),
                candidate: "candidate:1 1 UDP 1 10.0.0.1 5000 typ host".into(),
                sdp_mid: Some("0".into()),
                sdp_m_line_index: 0,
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
}
