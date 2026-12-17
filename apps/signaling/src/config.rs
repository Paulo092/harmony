use std::env;
use std::net::SocketAddr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail};
use harmony_protocol::IceServer;

use crate::turn;

pub struct Config {
    pub bind: SocketAddr,
    pub stun_urls: Vec<String>,
    pub turn: Option<TurnConfig>,
    /// Set by the app that starts this server for its own room: only a
    /// connection to `/ws?key=<this>` may open a room (role `host`); anyone
    /// else can only join one. Unset: anyone may open a room.
    host_key: Option<String>,
    /// The address people reach this server at (`https://…`, no trailing
    /// slash), for the invite's preview card. Unset: the card has no picture.
    pub public_url: Option<String>,
}

pub struct TurnConfig {
    pub urls: Vec<String>,
    /// coturn `static-auth-secret` (REST API credentials).
    pub secret: String,
    pub ttl: Duration,
}

const DEFAULT_STUN_URL: &str = "stun:stun.l.google.com:19302";

impl Config {
    /// Reads `HARMONY_BIND`, `HARMONY_STUN_URLS`, `HARMONY_TURN_URLS`,
    /// `HARMONY_TURN_SECRET`, `HARMONY_TURN_TTL_SECS`, `HARMONY_HOST_KEY` and
    /// `HARMONY_PUBLIC_URL`.
    pub fn from_env() -> anyhow::Result<Self> {
        let bind = var("HARMONY_BIND")
            .unwrap_or_else(|| "127.0.0.1:8080".into())
            .parse()
            .context("HARMONY_BIND must be host:port")?;
        // Unset: public Google STUN (docs/contexto.md). Set but empty: none.
        let stun_urls = match env::var("HARMONY_STUN_URLS") {
            Ok(_) => list("HARMONY_STUN_URLS"),
            Err(_) => vec![DEFAULT_STUN_URL.to_owned()],
        };
        let turn_urls = list("HARMONY_TURN_URLS");
        let turn = match (turn_urls.is_empty(), var("HARMONY_TURN_SECRET")) {
            (true, None) => None,
            (false, Some(secret)) => {
                let ttl = var("HARMONY_TURN_TTL_SECS")
                    .map(|s| s.parse::<u64>())
                    .transpose()
                    .context("HARMONY_TURN_TTL_SECS must be a number of seconds")?
                    .unwrap_or(3600);
                Some(TurnConfig {
                    urls: turn_urls,
                    secret,
                    ttl: Duration::from_secs(ttl),
                })
            }
            _ => bail!("set both HARMONY_TURN_URLS and HARMONY_TURN_SECRET, or neither"),
        };
        if turn.is_none() {
            tracing::info!("TURN disabled: media only flows directly between peers");
        }
        let host_key = var("HARMONY_HOST_KEY");
        if host_key.is_some() {
            tracing::info!("only the holder of the host key may open a room");
        }
        let public_url = var("HARMONY_PUBLIC_URL")
            .map(|url| url.trim_end_matches('/').to_owned())
            .filter(|url| public_url_ok(url));
        Ok(Self {
            bind,
            stun_urls,
            turn,
            host_key,
            public_url,
        })
    }

    /// Whether a connection that gave `key` may open a room.
    pub fn may_host(&self, key: Option<&str>) -> bool {
        match (&self.host_key, key) {
            (None, _) => true,
            (Some(expected), Some(key)) => same(expected.as_bytes(), key.as_bytes()),
            (Some(_), None) => false,
        }
    }

    /// ICE servers for a newly joined peer, with fresh TURN credentials.
    pub fn ice_servers(&self) -> Vec<IceServer> {
        let mut servers = Vec::new();
        if !self.stun_urls.is_empty() {
            servers.push(IceServer {
                urls: self.stun_urls.clone(),
                username: None,
                credential: None,
            });
        }
        if let Some(turn) = &self.turn {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default();
            let (username, credential) = turn::credentials(&turn.secret, now + turn.ttl);
            servers.push(IceServer {
                urls: turn.urls.clone(),
                username: Some(username),
                credential: Some(credential),
            });
        }
        servers
    }
}

/// Compares in a time that does not depend on where they differ.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |diff, (x, y)| diff | (x ^ y)) == 0
}

fn var(name: &str) -> Option<String> {
    env::var(name).ok().filter(|v| !v.trim().is_empty())
}

fn list(name: &str) -> Vec<String> {
    var(name)
        .map(|v| {
            v.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

/// Whether `url` can go into the invite page as is: `http(s)://` and no
/// characters that would break out of an HTML attribute.
fn public_url_ok(url: &str) -> bool {
    let ok = (url.starts_with("https://") || url.starts_with("http://"))
        && url
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-._~:/[]@%".contains(c));
    if !ok {
        tracing::warn!("HARMONY_PUBLIC_URL ignored: not a plain http(s) address");
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(host_key: Option<&str>) -> Config {
        Config {
            bind: "127.0.0.1:0".parse().unwrap(),
            stun_urls: Vec::new(),
            turn: None,
            host_key: host_key.map(str::to_owned),
            public_url: None,
        }
    }

    #[test]
    fn public_url_must_be_plain() {
        assert!(public_url_ok("https://a-b.trycloudflare.com"));
        assert!(public_url_ok("http://127.0.0.1:8080"));
        for bad in [
            "ftp://a.com",
            "https://a.com\"><script>",
            "https://a.com/'x",
            "https://a b.com",
        ] {
            assert!(!public_url_ok(bad), "{bad}");
        }
    }

    #[test]
    fn only_the_key_opens_rooms() {
        let open = config(None);
        assert!(open.may_host(None) && open.may_host(Some("x")));
        let app = config(Some("0123abcd"));
        assert!(app.may_host(Some("0123abcd")));
        for wrong in [
            None,
            Some(""),
            Some("0123abc"),
            Some("0123abcd0"),
            Some("0123abce"),
        ] {
            assert!(!app.may_host(wrong), "{wrong:?}");
        }
    }
}
