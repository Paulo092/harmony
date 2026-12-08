//! Signaling protocol spoken between the Harmony app and the signaling server.
//!
//! Every message is a JSON object tagged by its `type` field. Clients send
//! [`ClientMessage`]; the server sends [`ServerMessage`]. Peer-to-peer messages
//! (`offer`, `answer`, `candidate`) carry `to` when sent by a client and are
//! delivered with `from` instead.
//!
//! The room's text chat ([`ChatMessage`]) does not go through the server; it
//! travels peer to peer over a WebRTC data channel.

mod chat;
#[cfg(feature = "client")]
pub mod client;
mod messages;
mod room_id;

pub use chat::{CHAT_CHANNEL, ChatError, ChatMessage, MAX_TEXT_CHARS};
pub use messages::{
    ClientMessage, ErrorCode, IceServer, MAX_GUESTS, MAX_NAME_CHARS, PeerId, PeerInfo, Role,
    ServerMessage, Stream,
};
pub use room_id::{APP_SCHEME, RoomId, RoomIdError, invite_from_link, signaling_url_from_invite};
