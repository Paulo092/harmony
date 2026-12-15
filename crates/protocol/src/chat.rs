//! Messages of the room's chat. Unlike signaling, they never go through the
//! server: each participant sends them straight to every other one over a
//! WebRTC data channel labelled [`CHAT_CHANNEL`], one JSON object per
//! message, tagged by `type`. The channel tells who sent it, so messages
//! carry no author. Nothing is stored: who is not in the room does not get
//! them.
//!
//! Files (up to [`MAX_FILE_BYTES`]) are announced on the chat channel
//! (`file`); whoever wants one asks for it (`file-request`) and the bytes
//! come on a second channel, [`FILES_CHANNEL`], in [`FileChunk`]s, so a big
//! file never holds text messages back. `file-gone` answers a request for a
//! file the sender no longer has.

use serde::{Deserialize, Serialize};

use crate::card::Card;
use crate::profile::{ProfileImage, ProfilePart, checked_color, clean_bio};

/// Label of the data channel carrying [`ChatMessage`]s.
pub const CHAT_CHANNEL: &str = "chat";
/// Label of the data channel carrying the bytes of files ([`FileChunk`]).
pub const FILES_CHANNEL: &str = "files";

/// Longest text accepted, in characters.
pub const MAX_TEXT_CHARS: usize = 2000;
/// Largest file that can be sent.
pub const MAX_FILE_BYTES: u64 = 25 * 1024 * 1024;
/// Longest file name kept, in characters.
pub const MAX_FILE_NAME_CHARS: usize = 120;
/// Bytes of a file per message on [`FILES_CHANNEL`], header excluded. Small
/// enough for any WebRTC implementation's message size limit.
pub const FILE_CHUNK_BYTES: usize = 16 * 1024;

/// Characters that change the direction of the text around them: a name
/// could use them to hide its real extension (`foto\u{202e}gnp.exe`).
pub(crate) const BIDI_CONTROLS: [char; 11] = [
    '\u{200e}', '\u{200f}', '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}', '\u{2066}',
    '\u{2067}', '\u{2068}', '\u{2069}',
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ChatMessage {
    Text {
        text: String,
    },
    /// A file the sender offers. `id` is theirs; `image` and `video` say
    /// they found a picture or a video in it (only hints, to show it as one
    /// before it comes: whoever receives checks the bytes). `video` may be
    /// missing (earlier versions): false.
    File {
        id: u32,
        name: String,
        size: u64,
        image: bool,
        #[serde(default)]
        video: bool,
    },
    /// Asks the sender for file `id`.
    FileRequest {
        id: u32,
    },
    /// The sender no longer has file `id`.
    FileGone {
        id: u32,
    },
    /// The sender's profile (see [`crate::profile`]), sent when the chat
    /// opens and whenever it changes. `color` is `0xRRGGBB`.
    Profile {
        #[serde(default)]
        bio: String,
        #[serde(default)]
        color: Option<u32>,
        #[serde(default)]
        avatar: Option<ProfileImage>,
        #[serde(default)]
        banner: Option<ProfileImage>,
        /// From 1.3: the profile as a collectible card ([`crate::card`]).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        card: Option<Card>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ChatError {
    #[error("empty message")]
    Empty,
    #[error("message longer than {MAX_TEXT_CHARS} characters")]
    TooLong,
    #[error("empty file")]
    EmptyFile,
    #[error("file larger than {MAX_FILE_BYTES} bytes")]
    FileTooLarge,
    #[error("not a chat message: {0}")]
    Invalid(String),
}

impl ChatMessage {
    /// A text message typed by the user: surrounding blank space is removed;
    /// it must not end up empty or exceed [`MAX_TEXT_CHARS`].
    pub fn text(text: &str) -> Result<Self, ChatError> {
        Ok(Self::Text {
            text: clean_text(text)?,
        })
    }

    /// Announces a file; the name is cleaned up ([`clean_file_name`]).
    pub fn file(
        id: u32,
        name: &str,
        size: u64,
        image: bool,
        video: bool,
    ) -> Result<Self, ChatError> {
        check_file_size(size)?;
        Ok(Self::File {
            id,
            name: clean_file_name(name),
            size,
            image,
            // Never both.
            video: video && !image,
        })
    }

    /// A profile: the text is cleaned up ([`clean_bio`]); a colour, a
    /// picture or a card that cannot be is left out.
    pub fn profile(
        bio: &str,
        color: Option<u32>,
        avatar: Option<ProfileImage>,
        banner: Option<ProfileImage>,
        card: Option<Card>,
    ) -> Self {
        Self::Profile {
            bio: clean_bio(bio),
            color: checked_color(color),
            avatar: ProfileImage::checked(avatar, ProfilePart::Avatar),
            banner: ProfileImage::checked(banner, ProfilePart::Banner),
            card: Card::checked(card),
        }
    }

    /// Parses and checks a message received from another participant.
    pub fn from_json(json: &str) -> Result<Self, ChatError> {
        let msg: Self =
            serde_json::from_str(json).map_err(|e| ChatError::Invalid(e.to_string()))?;
        match msg {
            Self::Text { text } => Self::text(&text),
            Self::File {
                id,
                name,
                size,
                image,
                video,
            } => Self::file(id, &name, size, image, video),
            Self::Profile {
                bio,
                color,
                avatar,
                banner,
                card,
            } => Ok(Self::profile(&bio, color, avatar, banner, card)),
            other => Ok(other),
        }
    }

    pub fn to_json(&self) -> String {
        // Serializing a plain enum of strings and numbers cannot fail.
        serde_json::to_string(self).unwrap_or_default()
    }
}

pub fn check_file_size(size: u64) -> Result<(), ChatError> {
    match size {
        0 => Err(ChatError::EmptyFile),
        n if n > MAX_FILE_BYTES => Err(ChatError::FileTooLarge),
        _ => Ok(()),
    }
}

/// A file name safe to show and to offer when saving: only the last part of
/// a path, without control or direction characters, at most
/// [`MAX_FILE_NAME_CHARS`] (the end, with the extension, is kept).
pub fn clean_file_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String = base
        .chars()
        .filter(|c| !c.is_control() && !BIDI_CONTROLS.contains(c))
        .collect();
    let clean = clean.trim().trim_start_matches('.').trim();
    let count = clean.chars().count();
    let kept: String = clean
        .chars()
        .skip(count.saturating_sub(MAX_FILE_NAME_CHARS))
        .collect();
    if kept.is_empty() {
        "arquivo".into()
    } else {
        kept
    }
}

/// One piece of a file on [`FILES_CHANNEL`]: the file's id (4 bytes, big
/// endian), then up to [`FILE_CHUNK_BYTES`] of it, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileChunk<'a> {
    pub id: u32,
    pub data: &'a [u8],
}

impl<'a> FileChunk<'a> {
    pub fn encode(id: u32, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(4 + data.len());
        out.extend_from_slice(&id.to_be_bytes());
        out.extend_from_slice(data);
        out
    }

    pub fn decode(bytes: &'a [u8]) -> Result<Self, ChatError> {
        let (id, data) = bytes
            .split_first_chunk::<4>()
            .ok_or_else(|| ChatError::Invalid("file chunk without a header".into()))?;
        if data.is_empty() || data.len() > FILE_CHUNK_BYTES {
            return Err(ChatError::Invalid(format!(
                "file chunk of {} bytes",
                data.len()
            )));
        }
        Ok(Self {
            id: u32::from_be_bytes(*id),
            data,
        })
    }
}

/// Trims, drops control characters other than line breaks and tabs, and
/// checks the length.
fn clean_text(text: &str) -> Result<String, ChatError> {
    let text: String = text
        .trim()
        .chars()
        .filter(|c| (!c.is_control() || matches!(c, '\n' | '\t')) && !BIDI_CONTROLS.contains(c))
        .collect();
    let text = text.trim();
    if text.is_empty() {
        return Err(ChatError::Empty);
    }
    if text.chars().count() > MAX_TEXT_CHARS {
        return Err(ChatError::TooLong);
    }
    Ok(text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_round_trip_and_cleanup() {
        let avatar = ProfileImage {
            id: 7,
            size: 5000,
            sha256: "0f".repeat(32),
        };
        let sent = ChatMessage::profile("  sobre mim  ", Some(0xff7a1a), Some(avatar), None, None);
        let json = sent.to_json();
        assert_eq!(ChatMessage::from_json(&json), Ok(sent));
        assert!(json.contains(r#""type":"profile""#));

        // Only the type: an empty profile.
        let empty = ChatMessage::from_json(r#"{"type":"profile"}"#).unwrap();
        assert_eq!(empty, ChatMessage::profile("", None, None, None, None));

        // A bad colour and a bad hash are left out, the rest stays.
        let odd = r#"{"type":"profile","bio":"oi","color":99999999,
            "banner":{"id":1,"size":10,"sha256":"xyz"}}"#;
        assert_eq!(
            ChatMessage::from_json(odd),
            Ok(ChatMessage::profile("oi", None, None, None, None))
        );
    }

    #[test]
    fn profile_with_card() {
        let card = crate::Card {
            id: "ab".repeat(16),
            number: Some(7),
            holo: crate::Holo::Stars,
            keep: false,
        };
        let sent = ChatMessage::profile("", None, None, None, Some(card));
        let json = sent.to_json();
        assert!(json.contains(r#""holo":"stars""#));
        assert_eq!(ChatMessage::from_json(&json), Ok(sent));
        // No card, no field: what 1.2 sends and reads.
        let plain = ChatMessage::profile("oi", None, None, None, None).to_json();
        assert!(!plain.contains("card"));
        // A card with a bad id is left out.
        let bad = r#"{"type":"profile","card":{"id":"x"}}"#;
        assert_eq!(
            ChatMessage::from_json(bad),
            Ok(ChatMessage::profile("", None, None, None, None))
        );
    }

    #[test]
    fn text_round_trip() {
        let msg = ChatMessage::text("  oi, tudo bem?\n ").unwrap();
        let json = msg.to_json();
        assert_eq!(json, r#"{"type":"text","text":"oi, tudo bem?"}"#);
        assert_eq!(ChatMessage::from_json(&json).unwrap(), msg);
    }

    #[test]
    fn rejects_empty_long_and_foreign_messages() {
        assert_eq!(ChatMessage::text(" \n "), Err(ChatError::Empty));
        let long = "a".repeat(MAX_TEXT_CHARS + 1);
        assert_eq!(ChatMessage::text(&long), Err(ChatError::TooLong));
        assert!(ChatMessage::text(&"é".repeat(MAX_TEXT_CHARS)).is_ok());
        assert!(matches!(
            ChatMessage::from_json(r#"{"type":"sticker","name":"x"}"#),
            Err(ChatError::Invalid(_))
        ));
        let sneaky = format!(r#"{{"type":"text","text":"{long}"}}"#);
        assert_eq!(ChatMessage::from_json(&sneaky), Err(ChatError::TooLong));
    }

    #[test]
    fn strips_control_characters() {
        let msg = ChatMessage::text("a\u{1b}[31mb\tc\nd").unwrap();
        assert_eq!(
            msg,
            ChatMessage::Text {
                text: "a[31mb\tc\nd".into()
            }
        );
    }

    #[test]
    fn file_messages_round_trip() {
        let msg = ChatMessage::file(7, "foto.png", 1234, true, false).unwrap();
        assert_eq!(
            msg.to_json(),
            r#"{"type":"file","id":7,"name":"foto.png","size":1234,"image":true,"video":false}"#
        );
        assert_eq!(ChatMessage::from_json(&msg.to_json()).unwrap(), msg);
        let clip = ChatMessage::file(8, "jogada.mp4", 99, false, true).unwrap();
        assert_eq!(ChatMessage::from_json(&clip.to_json()).unwrap(), clip);
        // From a version without `video`.
        let older = r#"{"type":"file","id":8,"name":"jogada.mp4","size":99,"image":false}"#;
        assert!(matches!(
            ChatMessage::from_json(older),
            Ok(ChatMessage::File { video: false, .. })
        ));
        let request = ChatMessage::FileRequest { id: 7 };
        assert_eq!(request.to_json(), r#"{"type":"file-request","id":7}"#);
        assert_eq!(ChatMessage::from_json(&request.to_json()).unwrap(), request);
        let gone = r#"{"type":"file-gone","id":7}"#;
        assert_eq!(
            ChatMessage::from_json(gone).unwrap(),
            ChatMessage::FileGone { id: 7 }
        );
    }

    #[test]
    fn received_files_are_checked() {
        let big = format!(
            r#"{{"type":"file","id":1,"name":"a","size":{},"image":false}}"#,
            MAX_FILE_BYTES + 1
        );
        assert_eq!(ChatMessage::from_json(&big), Err(ChatError::FileTooLarge));
        let empty = r#"{"type":"file","id":1,"name":"a","size":0,"image":false}"#;
        assert_eq!(ChatMessage::from_json(empty), Err(ChatError::EmptyFile));
        let path = r#"{"type":"file","id":1,"name":"../../.bashrc","size":3,"image":false}"#;
        assert_eq!(
            ChatMessage::from_json(path).unwrap(),
            ChatMessage::File {
                id: 1,
                name: "bashrc".into(),
                size: 3,
                image: false,
                video: false
            }
        );
    }

    #[test]
    fn text_loses_direction_controls() {
        assert_eq!(
            ChatMessage::text("veja foto\u{202e}gnp.exe\u{2069} aqui"),
            Ok(ChatMessage::Text {
                text: "veja fotognp.exe aqui".into()
            })
        );
        assert_eq!(ChatMessage::text(" \u{202e} "), Err(ChatError::Empty));
    }

    #[test]
    fn file_names_are_cleaned() {
        assert_eq!(clean_file_name("C:\\fotos\\praia.jpg"), "praia.jpg");
        assert_eq!(clean_file_name("foto\u{202e}gnp.exe"), "fotognp.exe");
        assert_eq!(clean_file_name("a\nb\u{7}.txt"), "ab.txt");
        assert_eq!(clean_file_name("  /  "), "arquivo");
        assert_eq!(clean_file_name("..."), "arquivo");
        let long = format!("{}.png", "x".repeat(200));
        let kept = clean_file_name(&long);
        assert_eq!(kept.chars().count(), MAX_FILE_NAME_CHARS);
        assert!(kept.ends_with(".png"));
    }

    #[test]
    fn file_chunks_round_trip() {
        let bytes = FileChunk::encode(0x0102_0304, b"abc");
        assert_eq!(bytes, [1, 2, 3, 4, b'a', b'b', b'c']);
        assert_eq!(
            FileChunk::decode(&bytes).unwrap(),
            FileChunk {
                id: 0x0102_0304,
                data: b"abc"
            }
        );
        assert!(FileChunk::decode(&[0, 0, 0]).is_err());
        assert!(FileChunk::decode(&[0, 0, 0, 1]).is_err());
        let too_big = FileChunk::encode(1, &vec![0; FILE_CHUNK_BYTES + 1]);
        assert!(FileChunk::decode(&too_big).is_err());
    }
}
