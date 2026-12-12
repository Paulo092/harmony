use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// URL scheme registered by the desktop app: `harmony://<host>/s/<id>`, the
/// `https://<host>/s/<id>` invite with the scheme swapped, so it still says
/// which server holds the room (a Quick Tunnel address changes every time).
pub const APP_SCHEME: &str = "harmony";

const ID_BYTES: usize = 16;
const ID_CHARS: usize = ID_BYTES * 2;

#[derive(Debug, thiserror::Error)]
pub enum RoomIdError {
    #[error("room id must be {ID_CHARS} hexadecimal characters")]
    Invalid,
    #[error("link is not a Harmony invite")]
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

    /// Link that opens the desktop app directly, for the room on `host`
    /// (`example.org`, `127.0.0.1:8080`).
    pub fn app_url(&self, host: &str) -> String {
        format!("{APP_SCHEME}://{host}/s/{}", self.0)
    }

    /// Shareable `https` invite served by the signaling server.
    pub fn invite_url(&self, base_url: &str) -> String {
        format!("{}/s/{}", base_url.trim_end_matches('/'), self.0)
    }

    /// Accepts `harmony://<host>/s/<id>`, `https://<host>/s/<id>`, the
    /// older host-less `harmony://sala/<id>`, or a bare id.
    pub fn from_link(link: &str) -> Result<Self, RoomIdError> {
        let link = link.trim();
        let id = if let Some(rest) = link.strip_prefix(&format!("{APP_SCHEME}://")) {
            match rest.rsplit_once("/s/") {
                Some((_, id)) => id,
                None => rest.strip_prefix("sala/").ok_or(RoomIdError::NotAnInvite)?,
            }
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

/// Signaling WebSocket URL implied by an invite: the server that serves the
/// invite page at `<host>/s/<id>` also serves `<host>/ws`. `harmony://`
/// links mean `wss`, except on this machine (tests without a tunnel).
/// Returns `None` for links that carry no host (bare ids).
pub fn signaling_url_from_invite(link: &str) -> Option<String> {
    let link = link.trim();
    let app_prefix = format!("{APP_SCHEME}://");
    let (scheme, rest) = if let Some(rest) = link.strip_prefix("https://") {
        ("wss", rest)
    } else if let Some(rest) = link.strip_prefix("http://") {
        ("ws", rest)
    } else {
        let rest = link.strip_prefix(&app_prefix)?;
        let host = rest.split('/').next().unwrap_or_default();
        (if is_loopback(host) { "ws" } else { "wss" }, rest)
    };
    let (base, _) = rest.rsplit_once("/s/")?;
    (!base.is_empty()).then(|| format!("{scheme}://{base}/ws"))
}

/// The shareable `https://<host>/s/<id>` invite for the room a link points
/// to (`http` on this machine), so anyone in the room can pass it on.
/// `None` for links without a host.
pub fn invite_from_link(link: &str) -> Option<String> {
    let room = RoomId::from_link(link).ok()?;
    let ws = signaling_url_from_invite(link)?;
    let (scheme, rest) = match ws.strip_prefix("wss://") {
        Some(rest) => ("https", rest),
        None => ("http", ws.strip_prefix("ws://")?),
    };
    let base = rest.strip_suffix("/ws")?;
    Some(room.invite_url(&format!("{scheme}://{base}")))
}

/// `localhost`, a loopback IPv4 (`127.x.x.x`) or `[::1]`, with or without a
/// port, and nothing else: the whole host is read, so that
/// `127.example.com` or `localhost:80@example.com` (a user name before the
/// real host) never mean this machine, and never a connection without
/// encryption.
fn is_loopback(host: &str) -> bool {
    let (name, port) = match host.strip_prefix('[') {
        Some(rest) => match rest.split_once(']') {
            Some((ip, "")) => (ip, None),
            Some((ip, after)) => match after.strip_prefix(':') {
                Some(port) => (ip, Some(port)),
                None => return false,
            },
            None => return false,
        },
        None => match host.split_once(':') {
            Some((name, port)) => (name, Some(port)),
            None => (host, None),
        },
    };
    let port_ok =
        port.is_none_or(|p| p.parse::<u16>().is_ok() && p.bytes().all(|b| b.is_ascii_digit()));
    let name_ok = if host.starts_with('[') {
        name.parse::<Ipv6Addr>().is_ok_and(|ip| ip.is_loopback())
    } else {
        name.eq_ignore_ascii_case("localhost")
            || name.parse::<Ipv4Addr>().is_ok_and(|ip| ip.is_loopback())
    };
    port_ok && name_ok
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
            format!("harmony://sala/{ID}"),
            format!("harmony://sala/{ID}/"),
            format!("harmony://abc.trycloudflare.com/s/{ID}"),
            format!("harmony://127.0.0.1:8080/s/{ID}"),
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
        assert!(RoomId::from_link("harmony://sala/xyz").is_err());
        assert!(RoomId::from_link(&format!("harmony://x/{ID}")).is_err());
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
            signaling_url_from_invite(&format!("harmony://abc.trycloudflare.com/s/{ID}"))
                .as_deref(),
            Some("wss://abc.trycloudflare.com/ws")
        );
        for local in ["127.0.0.1:8080", "localhost:8080", "[::1]:8080"] {
            assert_eq!(
                signaling_url_from_invite(&format!("harmony://{local}/s/{ID}")).as_deref(),
                Some(format!("ws://{local}/ws").as_str())
            );
        }
        assert_eq!(
            signaling_url_from_invite(&format!("harmony://sala/{ID}")),
            None
        );
        assert_eq!(signaling_url_from_invite(ID), None);
    }

    #[test]
    fn invite_from_any_link_form() {
        let id = "0123456789abcdef0123456789abcdef";
        let https = format!("https://abc.trycloudflare.com/s/{id}");
        assert_eq!(invite_from_link(&https).as_deref(), Some(https.as_str()));
        assert_eq!(
            invite_from_link(&format!("harmony://abc.trycloudflare.com/s/{id}")).as_deref(),
            Some(https.as_str())
        );
        assert_eq!(
            invite_from_link(&format!("harmony://127.0.0.1:8080/s/{id}")),
            Some(format!("http://127.0.0.1:8080/s/{id}"))
        );
        assert_eq!(invite_from_link(id), None);
    }

    #[test]
    fn builds_links() {
        let id: RoomId = ID.parse().unwrap();
        assert_eq!(
            id.app_url("abc.trycloudflare.com"),
            format!("harmony://abc.trycloudflare.com/s/{ID}")
        );
        assert_eq!(
            id.invite_url("https://tela.example.org/"),
            format!("https://tela.example.org/s/{ID}")
        );
    }

    #[test]
    fn only_this_machine_goes_without_encryption() {
        for local in [
            "127.0.0.1",
            "127.0.0.5:9000",
            "localhost",
            "LocalHost:80",
            "[::1]",
            "[::1]:8080",
        ] {
            assert!(is_loopback(local), "{local}");
        }
        for remote in [
            "127.example.com",
            "127.0.0.1.example.com",
            "localhost.example.com",
            "localhost:80@example.com",
            "127.0.0.1:80@example.com",
            "[::1]@example.com",
            "[::1]:80@example.com",
            "[::1",
            "localhost:",
            "localhost:+80",
            "localhost:99999",
            "example.com",
            "[::ffff:8.8.8.8]",
        ] {
            assert!(!is_loopback(remote), "{remote}");
        }
        assert_eq!(
            signaling_url_from_invite(&format!("harmony://127.example.com/s/{ID}")).as_deref(),
            Some("wss://127.example.com/ws")
        );
        assert_eq!(
            signaling_url_from_invite(&format!("harmony://localhost:80@example.com/s/{ID}"))
                .as_deref(),
            Some("wss://localhost:80@example.com/ws")
        );
    }
}
