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
    /// `HARMONY_TURN_SECRET` and `HARMONY_TURN_TTL_SECS`.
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
        Ok(Self {
            bind,
            stun_urls,
            turn,
        })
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
