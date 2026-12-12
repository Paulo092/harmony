//! Where the host's room lives: a local `harmony-signaling` process exposed
//! through a Cloudflare Quick Tunnel (no account; new address every run).
//!
//! `HARMONY_SIGNALING_URL` + `HARMONY_PUBLIC_URL` skip both and use an
//! existing server; `HARMONY_NO_TUNNEL=1` keeps the server local (tests on
//! one machine).

use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, bail};
use harmony_protocol::RoomId;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

const TUNNEL_TIMEOUT: Duration = Duration::from_secs(40);

/// Keeps the helper processes alive; [`Relay::stop`] (or dropping it) stops
/// them.
pub struct Relay {
    /// URL the host connects to.
    pub server: String,
    /// Base of the invite link sent to viewers.
    pub public_url: String,
    /// The local server's own address, when the invite goes through the
    /// tunnel: on this machine the room opens without it (tests with a
    /// second window). `None` when the invite is local already, or the
    /// server is not ours.
    pub local_url: Option<String>,
    children: Vec<Child>,
}

impl Relay {
    pub async fn start() -> anyhow::Result<Self> {
        if let (Some(server), Some(public_url)) =
            (env("HARMONY_SIGNALING_URL"), env("HARMONY_PUBLIC_URL"))
        {
            return Ok(Self {
                server,
                public_url,
                local_url: None,
                children: Vec::new(),
            });
        }

        let port = free_port()?;
        // Only we may open a room there: whoever comes through the tunnel
        // can only join ours. The key never leaves this machine (the invite
        // is built from `public_url`).
        let key = RoomId::random().context("no randomness for the host key")?;
        let mut signaling = Command::new(signaling_binary());
        signaling
            .env("HARMONY_BIND", format!("127.0.0.1:{port}"))
            .env("HARMONY_HOST_KEY", key.as_str())
            .stdin(Stdio::null())
            .kill_on_drop(true);
        die_with_app(&mut signaling);
        let signaling = signaling
            .spawn()
            .context("could not start harmony-signaling")?;
        let server = format!("ws://127.0.0.1:{port}/ws?key={}", key.as_str());
        let local = format!("http://127.0.0.1:{port}");

        if env("HARMONY_NO_TUNNEL").is_some() {
            return Ok(Self {
                server,
                public_url: local,
                local_url: None,
                children: vec![signaling],
            });
        }

        let (tunnel, public_url) = start_tunnel(&local).await?;
        Ok(Self {
            server,
            public_url,
            local_url: Some(local),
            children: vec![signaling, tunnel],
        })
    }

    /// Stops the helpers and waits for them to exit. Dropping only sends the
    /// kill, leaving a zombie until something reaps it.
    pub async fn stop(mut self) {
        for child in &mut self.children {
            if let Err(err) = child.kill().await {
                tracing::warn!("cannot stop a helper process: {err}");
            }
        }
    }
}

/// Starts `cloudflared` and waits for the `https://…trycloudflare.com`
/// address it prints on stderr.
async fn start_tunnel(local: &str) -> anyhow::Result<(Child, String)> {
    let mut command = Command::new(helper_binary("cloudflared"));
    command
        .args(["tunnel", "--no-autoupdate", "--url", local])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    die_with_app(&mut command);
    let mut child = match command.spawn() {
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

/// The helper gets SIGTERM when the app dies, even killed or crashed:
/// `kill_on_drop` only covers an orderly exit, and a tunnel must never stay
/// open without the app.
///
/// The signal comes when the *thread* that started the helper ends. Helpers
/// start from the tokio runtime's worker threads, which last as long as the
/// app.
fn die_with_app(command: &mut Command) {
    let app = libc::pid_t::try_from(std::process::id()).unwrap_or(0);
    // SAFETY: runs in the child between fork and exec, where only
    // async-signal-safe calls are allowed: prctl and getppid are, and
    // building the error allocates nothing.
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            // The app died before prctl: no signal will ever come.
            if libc::getppid() != app {
                return Err(std::io::Error::from_raw_os_error(libc::ESRCH));
            }
            Ok(())
        });
    }
}

/// `harmony-signaling` next to this binary (installed packages, `cargo
/// build`), else from `PATH`.
fn signaling_binary() -> PathBuf {
    helper_binary("harmony-signaling")
}

/// A helper program next to this executable (the AppImage bundles them in
/// its `usr/bin`), else whatever `PATH` finds.
fn helper_binary(name: &str) -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(name)))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from(name))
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

    /// `cargo test -p harmony-desktop -- --ignored` (needs cloudflared,
    /// internet and `harmony-signaling` built next to the test binary or
    /// on PATH).
    #[tokio::test]
    #[ignore = "needs cloudflared and internet access"]
    async fn opens_a_reachable_room() {
        let relay = Relay::start().await.expect("relay starts");
        assert!(relay.public_url.ends_with(".trycloudflare.com"));
        let wss = relay.public_url.replacen("https://", "wss://", 1) + "/ws";
        harmony_protocol::client::connect(&wss)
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
