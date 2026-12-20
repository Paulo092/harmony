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

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::card::Card;
use crate::game::Game;
use crate::link::{
    MAX_PREVIEW_DESCRIPTION_CHARS, MAX_PREVIEW_IMAGE_BYTES, MAX_PREVIEW_SITE_CHARS,
    MAX_PREVIEW_TITLE_CHARS, clean_line, is_link,
};
use crate::listening::Track;
use crate::message_id::MessageId;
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

/// The reactions there are, in the order they are offered. A fixed list:
/// what others send ends up on our screen.
pub const REACTIONS: [&str; 6] = ["👍", "❤️", "😂", "😮", "😢", "🔥"];

/// How often someone still writing says so again ([`ChatMessage::Typing`]).
/// Not often: earlier versions log each message they do not know.
pub const TYPING_AGAIN: Duration = Duration::from_secs(10);
/// How long someone counts as writing after last saying so.
pub const TYPING_LASTS: Duration = Duration::from_secs(15);

/// Characters that change the direction of the text around them: a name
/// could use them to hide its real extension (`foto\u{202e}gnp.exe`).
pub(crate) const BIDI_CONTROLS: [char; 11] = [
    '\u{200e}', '\u{200f}', '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}', '\u{2066}',
    '\u{2067}', '\u{2068}', '\u{2069}',
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ChatMessage {
    /// `mid` names the message for replies and reactions, `reply_to` the one
    /// it answers. Both from 1.8: without `mid` (earlier versions) nobody
    /// can answer it; earlier versions show a reply as a plain text.
    Text {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mid: Option<MessageId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to: Option<MessageId>,
    },
    /// A file the sender offers. `id` is theirs; `image` and `video` say
    /// they found a picture or a video in it (only hints, to show it as one
    /// before it comes: whoever receives checks the bytes). `video` may be
    /// missing (earlier versions): false. `mid` and `reply_to` as in a text.
    File {
        id: u32,
        name: String,
        size: u64,
        image: bool,
        #[serde(default)]
        video: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mid: Option<MessageId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to: Option<MessageId>,
    },
    /// Asks the sender for file `id`.
    FileRequest { id: u32 },
    /// The sender no longer has file `id`.
    FileGone { id: u32 },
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
    /// From 1.4: the preview of `url`, a link in a text the sender sent just
    /// before ([`crate::link`]). `image`, a small picture, comes like a
    /// profile's: asked for by its id, checked against its hash. Earlier
    /// versions ignore the message.
    LinkPreview {
        url: String,
        #[serde(default)]
        title: String,
        #[serde(default)]
        description: String,
        #[serde(default)]
        site: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        image: Option<ProfileImage>,
    },
    /// From 1.4: the game the sender is playing (`None`: none, or they
    /// stopped). Sent like the profile: to each one when the channels open
    /// and to everyone when it changes. Earlier versions ignore it.
    Playing {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        game: Option<Game>,
    },
    /// From 1.5: the song the sender is listening to (`None`: none, or it
    /// stopped). Sent like [`ChatMessage::Playing`]. Earlier versions
    /// ignore it.
    Listening {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        track: Option<Track>,
    },
    /// From 1.7: whether the sender's voice goes through the voice changer,
    /// so nobody takes it for theirs. Sent like [`ChatMessage::Playing`],
    /// when the channels open only if it is on. Earlier versions ignore it.
    VoiceEffect { on: bool },
    /// From 1.8: the sender reacts to message `to` with `emoji` (one of
    /// [`REACTIONS`]), or takes the reaction back (`on` false). Earlier
    /// versions ignore it.
    Reaction {
        to: MessageId,
        emoji: String,
        on: bool,
    },
    /// From 1.9: the sender is writing a message, or stopped without
    /// sending it (`on` false). Said again every [`TYPING_AGAIN`] while it
    /// goes on; whoever receives forgets it after [`TYPING_LASTS`], and as
    /// soon as a text of theirs comes. Earlier versions ignore it.
    Typing { on: bool },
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
    #[error("not a link")]
    NotALink,
    #[error("a link preview with nothing to show")]
    EmptyPreview,
    #[error("not one of the reactions")]
    UnknownReaction,
}

impl ChatMessage {
    /// A text message typed by the user: surrounding blank space is removed;
    /// it must not end up empty or exceed [`MAX_TEXT_CHARS`].
    pub fn text(
        text: &str,
        mid: Option<MessageId>,
        reply_to: Option<MessageId>,
    ) -> Result<Self, ChatError> {
        Ok(Self::Text {
            text: clean_text(text)?,
            mid,
            reply_to,
        })
    }

    /// A reaction to `to`, put or taken back.
    pub fn reaction(to: MessageId, emoji: &str, on: bool) -> Result<Self, ChatError> {
        if !REACTIONS.contains(&emoji) {
            return Err(ChatError::UnknownReaction);
        }
        Ok(Self::Reaction {
            to,
            emoji: emoji.to_owned(),
            on,
        })
    }

    /// Announces a file; the name is cleaned up ([`clean_file_name`]).
    pub fn file(
        id: u32,
        name: &str,
        size: u64,
        image: bool,
        video: bool,
        mid: Option<MessageId>,
        reply_to: Option<MessageId>,
    ) -> Result<Self, ChatError> {
        check_file_size(size)?;
        Ok(Self::File {
            id,
            name: clean_file_name(name),
            size,
            image,
            // Never both.
            video: video && !image,
            mid,
            reply_to,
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

    /// What we are listening to, cleaned up (see [`Track`]).
    pub fn listening(track: Option<Track>) -> Self {
        Self::Listening {
            track: Track::checked(track),
        }
    }

    /// What we are playing, cleaned up (see [`Game`]).
    pub fn playing(game: Option<Game>) -> Self {
        Self::Playing {
            game: Game::checked(game),
        }
    }

    /// A link's preview: the texts are cleaned up and cut, a picture with an
    /// impossible size or hash is left out. It needs at least a title or a
    /// description.
    pub fn link_preview(
        url: &str,
        title: &str,
        description: &str,
        site: &str,
        image: Option<ProfileImage>,
    ) -> Result<Self, ChatError> {
        if !is_link(url) {
            return Err(ChatError::NotALink);
        }
        let title = clean_line(title, MAX_PREVIEW_TITLE_CHARS);
        let description = clean_line(description, MAX_PREVIEW_DESCRIPTION_CHARS);
        if title.is_empty() && description.is_empty() {
            return Err(ChatError::EmptyPreview);
        }
        Ok(Self::LinkPreview {
            url: url.to_owned(),
            title,
            description,
            site: clean_line(site, MAX_PREVIEW_SITE_CHARS),
            image: image.filter(|i| i.valid_up_to(MAX_PREVIEW_IMAGE_BYTES)),
        })
    }

    /// Parses and checks a message received from another participant.
    pub fn from_json(json: &str) -> Result<Self, ChatError> {
        let msg: Self =
            serde_json::from_str(json).map_err(|e| ChatError::Invalid(e.to_string()))?;
        match msg {
            Self::Text {
                text,
                mid,
                reply_to,
            } => Self::text(&text, mid, reply_to),
            Self::Reaction { to, emoji, on } => Self::reaction(to, &emoji, on),
            Self::File {
                id,
                name,
                size,
                image,
                video,
                mid,
                reply_to,
            } => Self::file(id, &name, size, image, video, mid, reply_to),
            Self::Profile {
                bio,
                color,
                avatar,
                banner,
                card,
            } => Ok(Self::profile(&bio, color, avatar, banner, card)),
            Self::LinkPreview {
                url,
                title,
                description,
                site,
                image,
            } => Self::link_preview(&url, &title, &description, &site, image),
            Self::Playing { game } => Ok(Self::playing(game)),
            Self::Listening { track } => Ok(Self::listening(track)),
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
    fn voice_effect_round_trip() {
        let on = ChatMessage::VoiceEffect { on: true };
        assert_eq!(on.to_json(), r#"{"type":"voice-effect","on":true}"#);
        assert_eq!(ChatMessage::from_json(&on.to_json()), Ok(on));
    }

    #[test]
    fn typing_round_trip() {
        let on = ChatMessage::Typing { on: true };
        assert_eq!(on.to_json(), r#"{"type":"typing","on":true}"#);
        assert_eq!(ChatMessage::from_json(&on.to_json()), Ok(on));
    }

    #[test]
    fn link_preview_round_trip_and_cleanup() {
        let image = ProfileImage {
            id: 3,
            size: 20_000,
            sha256: "ab".repeat(32),
        };
        let sent = ChatMessage::link_preview(
            "https://www.youtube.com/watch?v=abc",
            " Um vídeo\n",
            "Descrição",
            "YouTube",
            Some(image),
        )
        .unwrap();
        let json = sent.to_json();
        assert!(json.contains(r#""type":"link-preview""#));
        assert!(json.contains(r#""title":"Um vídeo""#));
        assert_eq!(ChatMessage::from_json(&json), Ok(sent));

        // Not a link, or nothing to show: refused.
        let bad = r#"{"type":"link-preview","url":"javascript:alert(1)","title":"x"}"#;
        assert_eq!(ChatMessage::from_json(bad), Err(ChatError::NotALink));
        let empty = r#"{"type":"link-preview","url":"https://a.com/","site":"A"}"#;
        assert_eq!(ChatMessage::from_json(empty), Err(ChatError::EmptyPreview));
        // A picture too big is left out.
        let big = format!(
            r#"{{"type":"link-preview","url":"https://a.com/","title":"A",
               "image":{{"id":1,"size":{},"sha256":"{}"}}}}"#,
            MAX_PREVIEW_IMAGE_BYTES + 1,
            "ab".repeat(32)
        );
        assert_eq!(
            ChatMessage::from_json(&big),
            ChatMessage::link_preview("https://a.com/", "A", "", "", None)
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
        let msg = ChatMessage::text("  oi, tudo bem?\n ", None, None).unwrap();
        let json = msg.to_json();
        assert_eq!(json, r#"{"type":"text","text":"oi, tudo bem?"}"#);
        assert_eq!(ChatMessage::from_json(&json).unwrap(), msg);
    }

    #[test]
    fn replies_and_reactions_round_trip() {
        let (mid, other) = (MessageId(u64::MAX), MessageId(7));
        let reply = ChatMessage::text("sim", Some(mid), Some(other)).unwrap();
        let json = reply.to_json();
        assert_eq!(
            json,
            r#"{"type":"text","text":"sim","mid":18446744073709551615,"reply_to":7}"#
        );
        assert_eq!(ChatMessage::from_json(&json), Ok(reply));
        let picture =
            ChatMessage::file(1, "a.png", 9, true, false, Some(mid), Some(other)).unwrap();
        assert_eq!(ChatMessage::from_json(&picture.to_json()), Ok(picture));

        for emoji in REACTIONS {
            let sent = ChatMessage::reaction(other, emoji, true).unwrap();
            assert_eq!(ChatMessage::from_json(&sent.to_json()), Ok(sent));
        }
        // Nothing but the list ends up on anyone's screen.
        let odd = r#"{"type":"reaction","to":7,"emoji":"compre já","on":true}"#;
        assert_eq!(ChatMessage::from_json(odd), Err(ChatError::UnknownReaction));
    }

    #[test]
    fn rejects_empty_long_and_foreign_messages() {
        assert_eq!(ChatMessage::text(" \n ", None, None), Err(ChatError::Empty));
        let long = "a".repeat(MAX_TEXT_CHARS + 1);
        assert_eq!(
            ChatMessage::text(&long, None, None),
            Err(ChatError::TooLong)
        );
        assert!(ChatMessage::text(&"é".repeat(MAX_TEXT_CHARS), None, None).is_ok());
        assert!(matches!(
            ChatMessage::from_json(r#"{"type":"sticker","name":"x"}"#),
            Err(ChatError::Invalid(_))
        ));
        let sneaky = format!(r#"{{"type":"text","text":"{long}"}}"#);
        assert_eq!(ChatMessage::from_json(&sneaky), Err(ChatError::TooLong));
    }

    #[test]
    fn strips_control_characters() {
        let msg = ChatMessage::text("a\u{1b}[31mb\tc\nd", None, None).unwrap();
        assert_eq!(
            msg,
            ChatMessage::Text {
                text: "a[31mb\tc\nd".into(),
                mid: None,
                reply_to: None
            }
        );
    }

    #[test]
    fn file_messages_round_trip() {
        let msg = ChatMessage::file(7, "foto.png", 1234, true, false, None, None).unwrap();
        assert_eq!(
            msg.to_json(),
            r#"{"type":"file","id":7,"name":"foto.png","size":1234,"image":true,"video":false}"#
        );
        assert_eq!(ChatMessage::from_json(&msg.to_json()).unwrap(), msg);
        let clip = ChatMessage::file(8, "jogada.mp4", 99, false, true, None, None).unwrap();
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
                video: false,
                mid: None,
                reply_to: None
            }
        );
    }

    #[test]
    fn text_loses_direction_controls() {
        assert_eq!(
            ChatMessage::text("veja foto\u{202e}gnp.exe\u{2069} aqui", None, None),
            Ok(ChatMessage::Text {
                text: "veja fotognp.exe aqui".into(),
                mid: None,
                reply_to: None
            })
        );
        assert_eq!(
            ChatMessage::text(" \u{202e} ", None, None),
            Err(ChatError::Empty)
        );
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
