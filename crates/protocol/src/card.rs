//! Collectible cards: everyone's profile is also a card, and everyone keeps
//! the cards of the people they met. What makes a profile a card travels in
//! the profile message ([`crate::ChatMessage::Profile`], field `card`):
//! Harmony up to 1.2 ignores the field, so it changes nothing for them.

use serde::{Deserialize, Deserializer, Serialize};

/// Highest number someone can put on their card.
pub const MAX_CARD_NUMBER: u16 = 999;
/// Length of a [`Card::id`]: 128 random bits as lowercase hex.
pub const CARD_ID_LEN: usize = 32;

/// The holographic pattern over a card, chosen by its owner and drawn by
/// whoever looks at it (only its name travels).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Holo {
    #[default]
    Rainbow,
    Sparkles,
    Lines,
    Stars,
    None,
}

impl Holo {
    pub const ALL: [Self; 5] = [
        Self::Rainbow,
        Self::Sparkles,
        Self::Lines,
        Self::Stars,
        Self::None,
    ];

    /// The name in messages and on disk.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rainbow => "rainbow",
            Self::Sparkles => "sparkles",
            Self::Lines => "lines",
            Self::Stars => "stars",
            Self::None => "none",
        }
    }

    /// A pattern by name; one this version does not know is the default.
    pub fn from_name(name: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|h| h.as_str() == name)
            .unwrap_or_default()
    }
}

/// What makes a profile a card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Card {
    /// Made once per installation ([`CARD_ID_LEN`] lowercase hex): the same
    /// person from one room to the next, where their peer id changes. Not a
    /// secret, and nothing proves it: good enough among friends.
    pub id: String,
    /// Chosen by the owner, like a jersey number; at most [`MAX_CARD_NUMBER`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u16>,
    #[serde(default, deserialize_with = "holo_by_name")]
    pub holo: Holo,
    /// Whether the owner lets others keep the card. A request, not a lock:
    /// a modified app could ignore it.
    #[serde(default = "yes")]
    pub keep: bool,
}

fn yes() -> bool {
    true
}

fn holo_by_name<'de, D: Deserializer<'de>>(d: D) -> Result<Holo, D::Error> {
    Ok(Holo::from_name(&String::deserialize(d)?))
}

/// Whether `id` can be a [`Card::id`].
pub fn valid_card_id(id: &str) -> bool {
    id.len() == CARD_ID_LEN
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl Card {
    /// Drops a card with an impossible id; a number too high is no number.
    pub(crate) fn checked(card: Option<Self>) -> Option<Self> {
        card.filter(|c| valid_card_id(&c.id)).map(|c| Self {
            number: c.number.filter(|n| *n <= MAX_CARD_NUMBER),
            ..c
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn card_ids() {
        assert!(valid_card_id(ID));
        assert!(!valid_card_id(&ID.to_uppercase()));
        assert!(!valid_card_id(&ID[1..]));
        assert!(!valid_card_id("../../etc/passwd/0123456789abcdef"));
    }

    #[test]
    fn defaults_and_unknown_patterns() {
        let card: Card = serde_json::from_str(&format!(r#"{{"id":"{ID}"}}"#)).unwrap();
        assert_eq!(
            card,
            Card {
                id: ID.into(),
                number: None,
                holo: Holo::Rainbow,
                keep: true
            }
        );
        let card: Card =
            serde_json::from_str(&format!(r#"{{"id":"{ID}","holo":"galaxy"}}"#)).unwrap();
        assert_eq!(card.holo, Holo::Rainbow);
        for holo in Holo::ALL {
            assert_eq!(Holo::from_name(holo.as_str()), holo);
            let json = serde_json::to_string(&holo).unwrap();
            assert_eq!(json, format!("\"{}\"", holo.as_str()));
        }
    }

    #[test]
    fn checks() {
        let card = |id: &str, number| Card {
            id: id.into(),
            number,
            holo: Holo::Stars,
            keep: false,
        };
        assert_eq!(Card::checked(Some(card("nope", Some(7)))), None);
        assert_eq!(
            Card::checked(Some(card(ID, Some(1000)))),
            Some(card(ID, None))
        );
        assert_eq!(
            Card::checked(Some(card(ID, Some(999)))),
            Some(card(ID, Some(999)))
        );
    }
}
