//! Signaling protocol spoken between the Harmony app and the signaling server.
//!
//! Every message is a JSON object tagged by its `type` field. Clients send
//! [`ClientMessage`]; the server sends [`ServerMessage`]. Peer-to-peer messages
//! (`offer`, `answer`, `candidate`) carry `to` when sent by a client and are
//! delivered with `from` instead.
//!
//! The room's chat ([`ChatMessage`], files included) does not go through the
//! server; it travels peer to peer over WebRTC data channels.

mod card;
mod chat;
#[cfg(feature = "client")]
pub mod client;
mod game;
mod image;
mod link;
mod listening;
mod message_id;
mod messages;
mod profile;
mod room_id;

pub use card::{CARD_ID_LEN, Card, Holo, MAX_CARD_NUMBER, valid_card_id};
pub use chat::{
    CHAT_CHANNEL, ChatError, ChatMessage, FILE_CHUNK_BYTES, FILES_CHANNEL, FileChunk,
    MAX_FILE_BYTES, MAX_FILE_NAME_CHARS, MAX_TEXT_CHARS, REACTIONS, TYPING_AGAIN, TYPING_LASTS,
    check_file_size, clean_file_name,
};
pub use game::{
    Game, MAX_GAME_COVER_BYTES, MAX_GAME_NAME_CHARS, MAX_GAME_PLAYED_SECS, check_game_cover,
};
pub use image::{ImageFormat, ImageInfo, gif_frames, image_info};
pub use link::{
    MAX_LINK_CHARS, MAX_PREVIEW_DESCRIPTION_CHARS, MAX_PREVIEW_IMAGE_BYTES, MAX_PREVIEW_SITE_CHARS,
    MAX_PREVIEW_TITLE_CHARS, find_links, is_link,
};
pub use listening::{MAX_TRACK_ARTIST_CHARS, MAX_TRACK_TITLE_CHARS, Track};
pub use message_id::MessageId;
pub use messages::{
    ClientMessage, ErrorCode, IceServer, MAX_GUESTS, MAX_NAME_CHARS, PeerId, PeerInfo, Role,
    ServerMessage, Stream, display_name, valid_name,
};
pub use profile::{
    MAX_ANIMATION_FRAMES, MAX_BIO_CHARS, ProfileImage, ProfileImageError, ProfileImageInfo,
    ProfilePart, check_profile_image, clean_bio,
};
pub use room_id::{APP_SCHEME, RoomId, RoomIdError, invite_from_link, signaling_url_from_invite};
