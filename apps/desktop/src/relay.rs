//! Where the host's room lives: a local `harmony-signaling` process exposed
//! through a Cloudflare Quick Tunnel (no account; new address every run).
//!
//! `HARMONY_SIGNALING_URL` + `HARMONY_PUBLIC_URL` skip both and use an
//! existing server; `HARMONY_NO_TUNNEL=1` keeps the server local (tests on
//! one machine).

use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use harmony_protocol::RoomId;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

const TUNNEL_TIMEOUT: Duration = Duration::from_secs(40);
/// Checks of the link while it is not ready, and once it is.
const CHECK_PREPARING: Duration = Duration::from_secs(5);
const CHECK_READY: Duration = Duration::from_secs(30);
const CHECK_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a fresh link keeps "getting ready" after it first works: the
/// sites that build link previews (WhatsApp, Discord…) ask other
/// resolvers, which may not know the new name yet, and do not ask again.
const READY_GRACE: Duration = Duration::from_secs(20);
/// Public DNS-over-HTTPS resolvers, by address: the system resolver keeps a
/// "does not exist" for a while, and the name may not resolve yet there.
/// Either one finding the name is enough.
const RESOLVERS: [&str; 2] = [
    "https://1.1.1.1/dns-query?type=A&name=",
    "https://8.8.8.8/resolve?type=A&name=",
];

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
        let local = format!("http://127.0.0.1:{port}");
        // The tunnel first: the server puts its public address in the
        // invite page's preview card. Nothing reaches the tunnel before its
        // name is published, and by then the server is up.
        let (tunnel, public_url) = if env("HARMONY_NO_TUNNEL").is_some() {
            (None, local.clone())
        } else {
            let (tunnel, public_url) = start_tunnel(&local).await?;
            (Some(tunnel), public_url)
        };

        // Only we may open a room there: whoever comes through the tunnel
        // can only join ours. The key never leaves this machine (the invite
        // is built from `public_url`).
        let key = RoomId::random().context("no randomness for the host key")?;
        let mut signaling = Command::new(signaling_binary());
        signaling
            .env("HARMONY_BIND", format!("127.0.0.1:{port}"))
            .env("HARMONY_HOST_KEY", key.as_str())
            .env("HARMONY_PUBLIC_URL", &public_url)
            .stdin(Stdio::null())
            .kill_on_drop(true);
        die_with_app(&mut signaling);
        let signaling = signaling
            .spawn()
            .context("could not start harmony-signaling")?;
        let server = format!("ws://127.0.0.1:{port}/ws?key={}", key.as_str());

        let local_url = tunnel.is_some().then_some(local);
        Ok(Self {
            server,
            public_url,
            local_url,
            children: [Some(signaling), tunnel].into_iter().flatten().collect(),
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
            tracing::info!(target: "cloudflared", "{line}");
            if let Some(url) = tunnel_url(&line) {
                return Ok(url);
            }
        }
        bail!("cloudflared exited before opening the tunnel")
    })
    .await
    .context("cloudflared did not open the tunnel in time")??;
    tracing::info!(%url, "tunnel open");

    // Keep draining stderr (a full pipe would block cloudflared), into the
    // log: it says when the tunnel drops or reconnects.
    tokio::spawn(async move {
        while let Ok(Some(line)) = lines.next_line().await {
            tracing::info!(target: "cloudflared", "{line}");
        }
    });
    Ok((child, url))
}

/// Whether the invite link works from the internet, as far as we can tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    /// The address does not exist yet: a fresh Quick Tunnel's can take
    /// minutes (seen: over ten).
    Preparing,
    /// The address exists and leads to our server.
    Ready,
    /// The address exists but our server does not answer through it (the
    /// tunnel dropped, or the name still points at an old tunnel).
    NotResponding,
    /// The checks themselves failed (no internet, resolvers blocked):
    /// nothing to say either way.
    Unknown,
}

/// Checks `public_url` (our tunnel's `https://…` address) until dropped,
/// reporting each change of [`LinkState`] to `report`.
pub async fn watch_link(public_url: String, report: impl Fn(LinkState)) {
    let Some(host) = public_url.strip_prefix("https://").map(str::to_owned) else {
        return;
    };
    let resolver = match http_client().build() {
        Ok(client) => client,
        Err(err) => {
            tracing::warn!("cannot check the invite link: {err}");
            return;
        }
    };
    let mut shown = None;
    let mut ever_ready = false;
    let mut first_worked: Option<Instant> = None;
    // A single failed check after the link worked may be a hiccup.
    let mut failures = 0u32;
    loop {
        let mut state = check_link(&resolver, &host).await;
        // A fresh name can resolve a few seconds before Cloudflare routes it
        // to our tunnel (seen: HTTP 530 for ~8 s): still getting ready.
        if state == LinkState::NotResponding && !ever_ready {
            state = LinkState::Preparing;
        }
        if state == LinkState::Ready && !ever_ready {
            let first = first_worked.get_or_insert_with(|| {
                tracing::info!("invite link answers; held back while the name spreads");
                Instant::now()
            });
            if first.elapsed() < READY_GRACE {
                state = LinkState::Preparing;
            }
        }
        ever_ready |= state == LinkState::Ready;
        if state == LinkState::NotResponding && shown == Some(LinkState::Ready) {
            failures += 1;
            if failures < 2 {
                state = LinkState::Ready;
            }
        } else {
            failures = 0;
        }
        if shown != Some(state) {
            tracing::info!(?state, "invite link");
            report(state);
            shown = Some(state);
        }
        tokio::time::sleep(match state {
            LinkState::Ready => CHECK_READY,
            _ => CHECK_PREPARING,
        })
        .await;
    }
}

async fn check_link(resolver: &reqwest::Client, host: &str) -> LinkState {
    let addresses = match published(resolver, host).await {
        Some(addresses) => addresses,
        None => return LinkState::Unknown,
    };
    let Some(&ip) = addresses.first() else {
        return LinkState::Preparing;
    };
    // Straight to that address: the system resolver may still hold the
    // "does not exist" it got before.
    let client = match http_client()
        .resolve(host, SocketAddr::new(ip, 443))
        .build()
    {
        Ok(client) => client,
        Err(err) => {
            tracing::warn!("cannot check the invite link: {err}");
            return LinkState::Unknown;
        }
    };
    let healthy = match client.get(format!("https://{host}/healthz")).send().await {
        Ok(response) if response.status().is_success() => {
            response.text().await.is_ok_and(|body| body.trim() == "ok")
        }
        Ok(response) => {
            tracing::debug!(status = %response.status(), "invite link answers with an error");
            false
        }
        Err(err) => {
            tracing::debug!("invite link does not answer: {err}");
            false
        }
    };
    if healthy {
        LinkState::Ready
    } else {
        LinkState::NotResponding
    }
}

/// The addresses public resolvers give for `host`: empty when it does not
/// exist (yet), `None` when no resolver could be asked.
async fn published(client: &reqwest::Client, host: &str) -> Option<Vec<IpAddr>> {
    let (first, second) = tokio::join!(
        resolve(client, RESOLVERS[0], host),
        resolve(client, RESOLVERS[1], host)
    );
    match (first, second) {
        (Some(a), Some(b)) => Some(if a.is_empty() { b } else { a }),
        (Some(found), None) | (None, Some(found)) => Some(found),
        (None, None) => None,
    }
}

async fn resolve(client: &reqwest::Client, resolver: &str, host: &str) -> Option<Vec<IpAddr>> {
    let reply = async {
        client
            .get(format!("{resolver}{host}"))
            .header("accept", "application/dns-json")
            .send()
            .await?
            .error_for_status()?
            .bytes()
            .await
    }
    .await;
    match reply {
        Ok(body) => dns_answers(&body),
        Err(err) => {
            tracing::debug!(resolver, "DNS over HTTPS failed: {err}");
            None
        }
    }
}

/// The IPv4 addresses in a DNS-over-HTTPS JSON reply (the format both
/// Cloudflare and Google use); empty for "no such name".
fn dns_answers(body: &[u8]) -> Option<Vec<IpAddr>> {
    let reply: serde_json::Value = serde_json::from_slice(body).ok()?;
    let status = reply.get("Status")?.as_u64()?;
    // 0: found; 3: no such name. Anything else says nothing.
    if status == 3 {
        return Some(Vec::new());
    }
    if status != 0 {
        return None;
    }
    let answers = reply.get("Answer").and_then(|a| a.as_array());
    Some(
        answers
            .into_iter()
            .flatten()
            .filter(|answer| answer.get("type").and_then(|t| t.as_u64()) == Some(1))
            .filter_map(|answer| answer.get("data")?.as_str()?.parse().ok())
            .collect(),
    )
}

pub(crate) fn http_client() -> reqwest::ClientBuilder {
    // reqwest brings no crypto provider of its own. Building a rustls
    // config installs the process-wide one from rustls' features (ring
    // only, see the workspace), as the signaling client gets it.
    let _ = rustls::ClientConfig::builder();
    reqwest::Client::builder()
        .timeout(CHECK_TIMEOUT)
        .user_agent("harmony")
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
        // The invite page's card points at the public address (asked here
        // through the local address, once the server is up: the tunnel
        // itself is tested below).
        let local = relay.local_url.clone().expect("a local address");
        let client = http_client().build().expect("client");
        let room = RoomId::random().expect("room id");
        let mut tries = 0;
        let page = loop {
            match client
                .get(format!("{local}/s/{}", room.as_str()))
                .send()
                .await
            {
                Ok(response) => break response.text().await.expect("page text"),
                Err(err) if tries < 50 => {
                    tries += 1;
                    eprintln!("server not up yet: {err}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Err(err) => panic!("invite page: {err}"),
            }
        };
        let image = format!("{}/preview.png", relay.public_url);
        assert!(
            page.contains(&format!(r#"<meta property="og:image" content="{image}">"#)),
            "{page}"
        );
        let picture = client
            .get(format!("{local}/preview.png"))
            .send()
            .await
            .expect("preview picture");
        assert_eq!(picture.headers()["content-type"], "image/png");

        // A new name can take minutes to exist; asking the system for it
        // before then would cache its absence.
        let host = relay.public_url.trim_start_matches("https://").to_owned();
        let checker = http_client().build().expect("client");
        let started = std::time::Instant::now();
        while check_link(&checker, &host).await != LinkState::Ready {
            assert!(
                started.elapsed() < Duration::from_secs(15 * 60),
                "the link never worked"
            );
            tokio::time::sleep(CHECK_PREPARING).await;
        }
        let wss = relay.public_url.replacen("https://", "wss://", 1) + "/ws";
        harmony_protocol::client::connect(&wss)
            .await
            .expect("signaling reachable through the tunnel");

        relay.stop().await;
    }

    #[test]
    fn reads_dns_over_https_replies() {
        let found = br#"{"Status":0,"Answer":[{"name":"a.trycloudflare.com","type":5,"data":"b."},{"name":"b","type":1,"data":"104.16.230.132"}]}"#;
        assert_eq!(
            dns_answers(found),
            Some(vec!["104.16.230.132".parse().expect("address")])
        );
        let missing =
            br#"{"Status":3,"Authority":[{"name":"trycloudflare.com","type":6,"TTL":60}]}"#;
        assert_eq!(dns_answers(missing), Some(Vec::new()));
        assert_eq!(dns_answers(br#"{"Status":2}"#), None);
        assert_eq!(dns_answers(b"<html>"), None);
    }

    /// Needs internet access.
    #[tokio::test]
    #[ignore = "needs internet access"]
    async fn missing_link_is_preparing() {
        let client = http_client().build().expect("client");
        assert_eq!(
            check_link(&client, "harmony-no-such-name-zz9.trycloudflare.com").await,
            LinkState::Preparing
        );
    }

    /// Opens a real tunnel and reports how long its link takes to work
    /// (needs what `opens_a_reachable_room` needs; can take many minutes).
    #[tokio::test]
    #[ignore = "needs cloudflared and internet access; slow"]
    async fn link_becomes_ready() {
        let relay = Relay::start().await.expect("relay starts");
        let host = relay
            .public_url
            .strip_prefix("https://")
            .expect("https link")
            .to_owned();
        let client = http_client().build().expect("client");
        let started = std::time::Instant::now();
        let mut last = None;
        while started.elapsed() < Duration::from_secs(25 * 60) {
            let state = check_link(&client, &host).await;
            if last != Some(state) {
                eprintln!("{:>5}s {host}: {state:?}", started.elapsed().as_secs());
                last = Some(state);
            }
            if state == LinkState::Ready {
                break;
            }
            tokio::time::sleep(CHECK_PREPARING).await;
        }
        relay.stop().await;
        assert_eq!(last, Some(LinkState::Ready));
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
