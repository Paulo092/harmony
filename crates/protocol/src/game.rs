//! What someone is playing, found on their computer (a Steam game they
//! started) and told to the room as a chat message
//! ([`crate::ChatMessage::Playing`]). The cover, if any, comes like a
//! profile picture: named by its hash, asked for as a file.

use serde::{Deserialize, Serialize};

use crate::link::clean_line;
use crate::profile::{ProfileImage, ProfileImageError, ProfileImageInfo, check_image};

/// Longest game name, in characters.
pub const MAX_GAME_NAME_CHARS: usize = 80;
/// Largest cover file accepted (Steam's are 20 to 60 KB).
pub const MAX_GAME_COVER_BYTES: u64 = 512 * 1024;
/// Largest cover accepted, in pixels.
const MAX_GAME_COVER_SIZE: (u32, u32) = (1024, 1024);
/// Longest time played that is believed: a week, in seconds.
pub const MAX_GAME_PLAYED_SECS: u64 = 7 * 24 * 60 * 60;

/// Whether `bytes` can be a game's cover: a PNG, JPEG or GIF within
/// [`MAX_GAME_COVER_BYTES`] and 1024 × 1024.
pub fn check_game_cover(bytes: &[u8]) -> Result<ProfileImageInfo, ProfileImageError> {
    check_image(bytes, MAX_GAME_COVER_BYTES, MAX_GAME_COVER_SIZE)
}

/// A game being played.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Game {
    pub name: String,
    /// Its id in the Steam store, if it is a Steam game.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steam_app_id: Option<u32>,
    /// A wide picture of the game (Steam's header, 460 × 215).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<ProfileImage>,
    /// How long it had been played when the message was sent, in seconds
    /// (a duration, not a time: the two clocks need not agree).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub played_secs: Option<u64>,
}

impl Game {
    /// The game with its name cleaned up and cut; `None` without a name.
    /// A cover with an impossible size or hash is left out.
    pub(crate) fn checked(game: Option<Self>) -> Option<Self> {
        let game = game?;
        let name = clean_line(&game.name, MAX_GAME_NAME_CHARS);
        if name.is_empty() {
            return None;
        }
        Some(Self {
            name,
            steam_app_id: game.steam_app_id.filter(|id| *id > 0),
            cover: game.cover.filter(|c| c.valid_up_to(MAX_GAME_COVER_BYTES)),
            played_secs: game.played_secs.filter(|s| *s <= MAX_GAME_PLAYED_SECS),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ChatMessage;

    #[test]
    fn playing_round_trip_and_cleanup() {
        let cover = ProfileImage {
            id: 9,
            size: 30_000,
            sha256: "a".repeat(64),
        };
        let message = ChatMessage::playing(Some(Game {
            name: "  ELDEN\nRING ".into(),
            steam_app_id: Some(1_245_620),
            cover: Some(cover.clone()),
            played_secs: Some(1500),
        }));
        let json = message.to_json();
        assert_eq!(
            json,
            format!(
                r#"{{"type":"playing","game":{{"name":"ELDEN RING","steam_app_id":1245620,"cover":{{"id":9,"size":30000,"sha256":"{}"}},"played_secs":1500}}}}"#,
                "a".repeat(64)
            )
        );
        assert_eq!(ChatMessage::from_json(&json), Ok(message));

        // Nothing played.
        let none = ChatMessage::playing(None);
        assert_eq!(none.to_json(), r#"{"type":"playing"}"#);
        assert_eq!(
            ChatMessage::from_json(r#"{"type":"playing"}"#),
            Ok(none.clone())
        );
        // A blank name is no game; a huge cover is left out.
        assert_eq!(
            ChatMessage::from_json(r#"{"type":"playing","game":{"name":" \n "}}"#),
            Ok(none)
        );
        // ... and an impossible time played is not believed.
        let huge = format!(
            r#"{{"type":"playing","game":{{"name":"X","cover":{{"id":1,"size":99999999,"sha256":"{}"}},"played_secs":999999999}}}}"#,
            "a".repeat(64)
        );
        assert_eq!(
            ChatMessage::from_json(&huge),
            Ok(ChatMessage::playing(Some(Game {
                name: "X".into(),
                steam_app_id: None,
                cover: None,
                played_secs: None,
            })))
        );
        let long: String = "a".repeat(200);
        let ChatMessage::Playing { game: Some(game) } = ChatMessage::playing(Some(Game {
            name: long,
            steam_app_id: Some(0),
            cover: None,
            played_secs: None,
        })) else {
            panic!("no game");
        };
        assert_eq!(game.name.chars().count(), MAX_GAME_NAME_CHARS);
        assert_eq!(game.steam_app_id, None);
    }
}
