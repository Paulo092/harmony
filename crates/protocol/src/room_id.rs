use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// URL scheme registered by the desktop app (`telap2p://sala/<id>`).
pub const APP_SCHEME: &str = "telap2p";

const ID_BYTES: usize = 16;
const ID_CHARS: usize = ID_BYTES * 2;

#[derive(Debug, thiserror::Error)]
pub enum RoomIdError {
    #[error("room id must be {ID_CHARS} hexadecimal characters")]
    Invalid,
    #[error("link is not a TelaP2P invite")]
    NotAnInvite,
    #[error("could not generate a random room id: {0}")]
    Random(#[from] getrandom::Error),
}

/// Random 128-bit room identifier, encoded as 32 lowercase hex characters.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RoomId(String);

impl RoomId {
    pub fn random() -> Result<Self, RoomIdError> {
        let mut bytes = [0u8; ID_BYTES];
        getrandom::fill(&mut bytes)?;
        Ok(Self(bytes.iter().map(|b| format!("{b:02x}")).collect()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Link that opens the desktop app directly.
    pub fn app_url(&self) -> String {
        format!("{APP_SCHEME}://sala/{}", self.0)
    }

    /// Shareable `https` invite served by the signaling server.
    pub fn invite_url(&self, base_url: &str) -> String {
        format!("{}/s/{}", base_url.trim_end_matches('/'), self.0)
    }

    /// Accepts `telap2p://sala/<id>`, `https://<host>/s/<id>` or a bare id.
    pub fn from_link(link: &str) -> Result<Self, RoomIdError> {
        let link = link.trim();
        let id = if let Some(rest) = link.strip_prefix(&format!("{APP_SCHEME}://sala/")) {
            rest
        } else if link.starts_with("https://") || link.starts_with("http://") {
            link.rsplit_once("/s/")
                .map(|(_, id)| id)
                .ok_or(RoomIdError::NotAnInvite)?
        } else {
            link
        };
        let id = id.split(['?', '#']).next().unwrap_or_default();
        id.trim_end_matches('/').parse()
    }
}

/// Signaling WebSocket URL implied by an `http(s)://<host>/s/<id>` invite:
/// the server that serves the invite page also serves `/ws`. Returns `None`
/// for `telap2p://` links and bare ids, which carry no host.
pub fn signaling_url_from_invite(link: &str) -> Option<String> {
    let link = link.trim();
    let (scheme, rest) = match link.strip_prefix("https://") {
        Some(rest) => ("wss", rest),
        None => ("ws", link.strip_prefix("http://")?),
    };
    let (base, _) = rest.rsplit_once("/s/")?;
    (!base.is_empty()).then(|| format!("{scheme}://{base}/ws"))
}

impl FromStr for RoomId {
    type Err = RoomIdError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.len() == ID_CHARS && s.bytes().all(|b| b.is_ascii_hexdigit()) {
            Ok(Self(s.to_ascii_lowercase()))
        } else {
            Err(RoomIdError::Invalid)
        }
    }
}

impl TryFrom<String> for RoomId {
    type Error = RoomIdError;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        s.parse()
    }
}

impl From<RoomId> for String {
    fn from(id: RoomId) -> Self {
        id.0
    }
}

impl fmt::Display for RoomId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn random_ids_are_valid_and_distinct() {
        let a = RoomId::random().unwrap();
        let b = RoomId::random().unwrap();
        assert_eq!(a.as_str().len(), ID_CHARS);
        assert_eq!(a.as_str().parse::<RoomId>().unwrap(), a);
        assert_ne!(a, b);
    }

    #[test]
    fn parses_all_link_forms() {
        let id: RoomId = ID.parse().unwrap();
        for link in [
            format!("telap2p://sala/{ID}"),
            format!("telap2p://sala/{ID}/"),
            format!("https://tela.example.org/s/{ID}"),
            format!("https://tela.example.org/s/{ID}?x=1#y"),
            format!("  {}  ", ID.to_ascii_uppercase()),
        ] {
            assert_eq!(RoomId::from_link(&link).unwrap(), id, "{link}");
        }
    }

    #[test]
    fn rejects_bad_links() {
        assert!(RoomId::from_link("https://tela.example.org/x/abc").is_err());
        assert!(RoomId::from_link("telap2p://sala/xyz").is_err());
        assert!(RoomId::from_link(&format!("{ID}0")).is_err());
    }

    #[test]
    fn derives_signaling_url_from_invite() {
        assert_eq!(
            signaling_url_from_invite(&format!("https://abc.trycloudflare.com/s/{ID}")).as_deref(),
            Some("wss://abc.trycloudflare.com/ws")
        );
        assert_eq!(
            signaling_url_from_invite(&format!("http://127.0.0.1:8080/s/{ID}")).as_deref(),
            Some("ws://127.0.0.1:8080/ws")
        );
        assert_eq!(
            signaling_url_from_invite(&format!("https://example.org/tela/s/{ID}")).as_deref(),
            Some("wss://example.org/tela/ws")
        );
        assert_eq!(
            signaling_url_from_invite(&format!("telap2p://sala/{ID}")),
            None
        );
        assert_eq!(signaling_url_from_invite(ID), None);
    }

    #[test]
    fn builds_links() {
        let id: RoomId = ID.parse().unwrap();
        assert_eq!(id.app_url(), format!("telap2p://sala/{ID}"));
        assert_eq!(
            id.invite_url("https://tela.example.org/"),
            format!("https://tela.example.org/s/{ID}")
        );
    }
}
