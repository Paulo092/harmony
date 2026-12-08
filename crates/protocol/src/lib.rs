//! Signaling protocol spoken between the TelaP2P app and the signaling server.
//!
//! Every message is a JSON object tagged by its `type` field. Clients send
//! [`ClientMessage`]; the server sends [`ServerMessage`]. Peer-to-peer messages
//! (`offer`, `answer`, `candidate`) carry `to` when sent by a client and are
//! delivered with `from` instead.

#[cfg(feature = "client")]
pub mod client;
mod messages;
mod room_id;

pub use messages::{
    ClientMessage, ErrorCode, IceServer, MAX_NAME_CHARS, MAX_VIEWERS, PeerId, PeerInfo, Role,
    ServerMessage,
};
pub use room_id::{APP_SCHEME, RoomId, RoomIdError, signaling_url_from_invite};
