use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Names a chat message (a text or a file) for the whole room, so a reply
/// or a reaction can point at it. Whoever sends the message picks it at
/// random: a [`crate::PeerId`] changes when its owner reconnects, so author
/// and number would not do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MessageId(pub u64);

impl MessageId {
    /// `None` if the system gives no randomness: the message then goes
    /// without an id, and nobody can point at it.
    pub fn random() -> Option<Self> {
        let mut bytes = [0u8; 8];
        getrandom::fill(&mut bytes).ok()?;
        Some(Self(u64::from_be_bytes(bytes)))
    }
}

impl fmt::Display for MessageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:016x}", self.0)
    }
}

impl FromStr for MessageId {
    type Err = std::num::ParseIntError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        u64::from_str_radix(s, 16).map(Self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_random_and_read_back() {
        let (a, b) = (MessageId::random().unwrap(), MessageId::random().unwrap());
        assert_ne!(a, b);
        assert_eq!(a.to_string().parse::<MessageId>().unwrap(), a);
        assert!("".parse::<MessageId>().is_err());
        // The whole range survives the JSON.
        let last = MessageId(u64::MAX);
        let json = serde_json::to_string(&last).unwrap();
        assert_eq!(serde_json::from_str::<MessageId>(&json).unwrap(), last);
    }
}
