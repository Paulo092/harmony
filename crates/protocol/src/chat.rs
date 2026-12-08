//! Messages of the room's text chat. Unlike signaling, they never go through
//! the server: each participant sends them straight to every other one over
//! a WebRTC data channel labelled [`CHAT_CHANNEL`], one JSON object per
//! message, tagged by `type`. The channel tells who sent it, so messages
//! carry no author. Nothing is stored: who is not in the room does not get
//! them.

use serde::{Deserialize, Serialize};

/// Label of the data channel carrying [`ChatMessage`]s.
pub const CHAT_CHANNEL: &str = "chat";

/// Longest text accepted, in characters.
pub const MAX_TEXT_CHARS: usize = 2000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ChatMessage {
    Text { text: String },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ChatError {
    #[error("empty message")]
    Empty,
    #[error("message longer than {MAX_TEXT_CHARS} characters")]
    TooLong,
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

    /// Parses and checks a message received from another participant.
    pub fn from_json(json: &str) -> Result<Self, ChatError> {
        let msg: Self =
            serde_json::from_str(json).map_err(|e| ChatError::Invalid(e.to_string()))?;
        match msg {
            Self::Text { text } => Self::text(&text),
        }
    }

    pub fn to_json(&self) -> String {
        // Serializing a plain enum of strings cannot fail.
        serde_json::to_string(self).unwrap_or_default()
    }
}

/// Trims, drops control characters other than line breaks and tabs, and
/// checks the length.
fn clean_text(text: &str) -> Result<String, ChatError> {
    let text: String = text
        .trim()
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect();
    if text.is_empty() {
        return Err(ChatError::Empty);
    }
    if text.chars().count() > MAX_TEXT_CHARS {
        return Err(ChatError::TooLong);
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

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
            ChatMessage::from_json(r#"{"type":"file","name":"x"}"#),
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
}
