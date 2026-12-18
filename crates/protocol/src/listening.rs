//! What someone is listening to, read from their computer's "now playing"
//! (any player that tells the desktop, like Spotify or a browser) and told
//! to the room as a chat message ([`crate::ChatMessage::Listening`]). Only
//! the song and the artist go: no picture, no player, no link.

use serde::{Deserialize, Serialize};

use crate::link::clean_line;

/// Longest song title, in characters.
pub const MAX_TRACK_TITLE_CHARS: usize = 120;
/// Longest artist, in characters.
pub const MAX_TRACK_ARTIST_CHARS: usize = 80;

/// A song being played.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Track {
    pub title: String,
    /// Who sings or plays it, if the player says (several, joined by ", ").
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub artist: String,
}

impl Track {
    /// The song with its texts cleaned up and cut; `None` without a title.
    pub(crate) fn checked(track: Option<Self>) -> Option<Self> {
        let track = track?;
        let title = clean_line(&track.title, MAX_TRACK_TITLE_CHARS);
        if title.is_empty() {
            return None;
        }
        Some(Self {
            title,
            artist: clean_line(&track.artist, MAX_TRACK_ARTIST_CHARS),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ChatMessage;

    #[test]
    fn listening_round_trip_and_cleanup() {
        let message = ChatMessage::listening(Some(Track {
            title: " Águas de\nMarço ".into(),
            artist: "Elis Regina, Tom Jobim".into(),
        }));
        let json = message.to_json();
        assert_eq!(
            json,
            r#"{"type":"listening","track":{"title":"Águas de Março","artist":"Elis Regina, Tom Jobim"}}"#
        );
        assert_eq!(ChatMessage::from_json(&json), Ok(message));

        // Nothing playing, and a blank title is nothing.
        let none = ChatMessage::listening(None);
        assert_eq!(none.to_json(), r#"{"type":"listening"}"#);
        assert_eq!(
            ChatMessage::from_json(r#"{"type":"listening","track":{"title":" \n "}}"#),
            Ok(none)
        );
        // No artist; long texts are cut.
        let ChatMessage::Listening { track: Some(track) } = ChatMessage::from_json(&format!(
            r#"{{"type":"listening","track":{{"title":"{}"}}}}"#,
            "a".repeat(300)
        ))
        .expect("parsed") else {
            panic!("no track");
        };
        assert_eq!(track.title.chars().count(), MAX_TRACK_TITLE_CHARS);
        assert_eq!(track.artist, "");
    }
}
