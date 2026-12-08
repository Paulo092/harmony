//! Where the host's room lives: a local `telap2p-signaling` process exposed
//! through a Cloudflare Quick Tunnel (no account; new address every run).
//!
//! `TELAP2P_SIGNALING_URL` + `TELAP2P_PUBLIC_URL` skip both and use an
//! existing server; `TELAP2P_NO_TUNNEL=1` keeps the server local (tests on
//! one machine).

use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, bail};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

const TUNNEL_TIMEOUT: Duration = Duration::from_secs(40);

/// Keeps the helper processes alive; dropping it stops them.
pub struct Relay {
    /// URL the host connects to.
    pub server: String,
    /// Base of the invite link sent to viewers.
    pub public_url: String,
    _children: Vec<Child>,
}

impl Relay {
    pub async fn start() -> anyhow::Result<Self> {
        if let (Some(server), Some(public_url)) =
            (env("TELAP2P_SIGNALING_URL"), env("TELAP2P_PUBLIC_URL"))
        {
            return Ok(Self {
                server,
                public_url,
                _children: Vec::new(),
            });
        }

        let port = free_port()?;
        let signaling = Command::new(signaling_binary())
            .env("TELAP2P_BIND", format!("127.0.0.1:{port}"))
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .context("could not start telap2p-signaling")?;
        let server = format!("ws://127.0.0.1:{port}/ws");
        let local = format!("http://127.0.0.1:{port}");

        if env("TELAP2P_NO_TUNNEL").is_some() {
            return Ok(Self {
                server,
                public_url: local,
                _children: vec![signaling],
            });
        }

        let (tunnel, public_url) = start_tunnel(&local).await?;
        Ok(Self {
            server,
            public_url,
            _children: vec![signaling, tunnel],
        })
    }
}

/// Starts `cloudflared` and waits for the `https://…trycloudflare.com`
/// address it prints on stderr.
async fn start_tunnel(local: &str) -> anyhow::Result<(Child, String)> {
    let mut child = match Command::new("cloudflared")
        .args(["tunnel", "--no-autoupdate", "--url", local])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
    {
        Ok(child) => child,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            bail!(TunnelMissing)
        }
        Err(err) => return Err(err).context("could not start cloudflared"),
    };
    let stderr = child.stderr.take().context("cloudflared has no stderr")?;
    let mut lines = BufReader::new(stderr).lines();

    let url = tokio::time::timeout(TUNNEL_TIMEOUT, async {
        while let Some(line) = lines.next_line().await? {
            tracing::debug!(target: "cloudflared", "{line}");
            if let Some(url) = tunnel_url(&line) {
                return Ok(url);
            }
        }
        bail!("cloudflared exited before opening the tunnel")
    })
    .await
    .context("cloudflared did not open the tunnel in time")??;
    tracing::info!(%url, "tunnel open");

    // Keep draining stderr: a full pipe would block cloudflared.
    tokio::spawn(async move {
        while let Ok(Some(line)) = lines.next_line().await {
            tracing::debug!(target: "cloudflared", "{line}");
        }
    });
    Ok((child, url))
}

/// `cloudflared` is not installed. Shown with installation instructions.
#[derive(Debug)]
pub struct TunnelMissing;

impl std::fmt::Display for TunnelMissing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("cloudflared is not installed")
    }
}

impl std::error::Error for TunnelMissing {}

fn tunnel_url(line: &str) -> Option<String> {
    let start = line.find("https://")?;
    let rest = &line[start..];
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, ':' | '/' | '.' | '-')))
        .unwrap_or(rest.len());
    let url = &rest[..end];
    url.ends_with(".trycloudflare.com").then(|| url.to_owned())
}

/// `telap2p-signaling` next to this binary (installed packages, `cargo
/// build`), else from `PATH`.
fn signaling_binary() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("telap2p-signaling")))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from("telap2p-signaling"))
}

fn free_port() -> anyhow::Result<u16> {
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
        .context("no free local port for the signaling server")?;
    Ok(listener.local_addr()?.port())
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `cargo test -p telap2p-desktop -- --ignored` (needs cloudflared,
    /// internet and `telap2p-signaling` built next to the test binary or
    /// on PATH).
    #[tokio::test]
    #[ignore = "needs cloudflared and internet access"]
    async fn opens_a_reachable_room() {
        let relay = Relay::start().await.expect("relay starts");
        assert!(relay.public_url.ends_with(".trycloudflare.com"));
        let wss = relay.public_url.replacen("https://", "wss://", 1) + "/ws";
        telap2p_protocol::client::connect(&wss)
            .await
            .expect("signaling reachable through the tunnel");
    }

    #[test]
    fn finds_tunnel_url_in_cloudflared_output() {
        let line = "2026-12-07T21:52:58Z INF |  https://negotiation-column-colored-sitemap.trycloudflare.com                          |";
        assert_eq!(
            tunnel_url(line).as_deref(),
            Some("https://negotiation-column-colored-sitemap.trycloudflare.com")
        );
        assert_eq!(
            tunnel_url("INF Requesting new quick Tunnel on trycloudflare.com..."),
            None
        );
        assert_eq!(
            tunnel_url("see https://developers.cloudflare.com/x for docs"),
            None
        );
    }
}
