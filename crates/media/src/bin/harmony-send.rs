//! v0.1 proof of concept: share the screen and system audio with the viewers
//! of a new room.

use anyhow::Context;
use clap::{Parser, ValueEnum};
use harmony_audio_patchbay::{AppKey, Rules};
use harmony_capture::{PortalCapture, SessionKind};
use harmony_media::encoder::H264Encoder;
use harmony_media::sender::{AudioSource, SenderConfig, VideoSource};
use harmony_media::session::{
    HostEnd, HostEvent, HostSession, chat_from_stdin, chat_line, run_host,
};
use harmony_media::system_audio::SystemAudio;
use harmony_media::voice::Microphone;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Source {
    /// Portal on Wayland, ximagesrc on X11.
    Auto,
    Portal,
    X11,
    Test,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Audio {
    None,
    System,
    Test,
}

/// Microphone for the voice chat.
#[derive(Debug, Clone, Copy, ValueEnum)]
enum Mic {
    /// Listen only.
    None,
    /// The system's default input.
    Default,
    /// Quiet test tone.
    Test,
}

impl Mic {
    fn microphone(self, source: Option<String>) -> Microphone {
        match (self, source) {
            (Self::None, _) => Microphone::None,
            (Self::Default, Some(source)) => Microphone::Target(source),
            (Self::Default, None) => Microphone::Default,
            (Self::Test, _) => Microphone::Test,
        }
    }
}

#[derive(Debug, Parser)]
#[command(about = "Share your screen in a new Harmony room")]
struct Args {
    /// Signaling WebSocket URL.
    #[arg(
        long,
        env = "HARMONY_SIGNALING_URL",
        default_value = "ws://127.0.0.1:8080/ws"
    )]
    server: String,
    /// Base URL for the https invite link.
    #[arg(
        long,
        env = "HARMONY_PUBLIC_URL",
        default_value = "http://127.0.0.1:8080"
    )]
    public_url: String,
    #[arg(long, value_enum, default_value_t = Source::Auto)]
    source: Source,
    /// `system`: every app's sound except Harmony's (or only `--app`s).
    #[arg(long, value_enum, default_value_t = Audio::System)]
    audio: Audio,
    /// Only share this app's sound (binary, Flatpak id or app name);
    /// repeat for more apps. Run with --audio system.
    #[arg(long = "app", value_name = "APP")]
    apps: Vec<String>,
    /// 720 or 1080; width follows 16:9.
    #[arg(long, default_value_t = 1080, value_parser = clap::value_parser!(u32).range(240..=1080))]
    max_height: u32,
    #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u32).range(1..=60))]
    fps: u32,
    /// Video bitrate per viewer, kbit/s.
    #[arg(long, default_value_t = 4000, value_parser = clap::value_parser!(u32).range(500..=20000))]
    bitrate: u32,
    /// Force an encoder: vah264enc, nvh264enc or x264enc.
    #[arg(long)]
    encoder: Option<String>,
    #[arg(long, default_value = "Host")]
    name: String,
    /// Voice chat microphone.
    #[arg(long, value_enum, default_value_t = Mic::None)]
    mic: Mic,
    /// With `--mic default`: a specific PipeWire source (`node.name`, see
    /// `wpctl status`) instead of the system default.
    #[arg(long, value_name = "NODE")]
    mic_source: Option<String>,
    /// Portal restore token printed by a previous run (skips the dialog).
    #[arg(long, env = "HARMONY_RESTORE_TOKEN")]
    restore_token: Option<String>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();
    let args = Args::parse();
    harmony_media::init()?;

    let encoder = match &args.encoder {
        Some(name) => H264Encoder::from_factory_name(name)
            .with_context(|| format!("unknown encoder {name}"))?,
        None => H264Encoder::detect()?,
    };
    tracing::info!(encoder = encoder.factory_name(), "video encoder");

    let use_portal = match args.source {
        Source::Portal => true,
        Source::Auto => SessionKind::detect() != SessionKind::X11,
        Source::X11 | Source::Test => false,
    };
    // Kept alive for the whole run: dropping it ends the screencast.
    let portal = if use_portal {
        let portal = PortalCapture::start(args.restore_token.as_deref())
            .await
            .context("screen capture was not granted")?;
        if let Some(token) = portal.restore_token() {
            tracing::info!(
                "to skip the portal dialog next time: export HARMONY_RESTORE_TOKEN={token}"
            );
        }
        Some(portal)
    } else {
        None
    };
    let video = match (&portal, args.source) {
        (Some(p), _) => VideoSource::Portal {
            fd: p.fd(),
            node_id: p.node_id(),
        },
        (None, Source::Test) => VideoSource::Test,
        (None, _) => VideoSource::X11,
    };
    // Kept alive for the whole run: dropping it removes the virtual source.
    let system_audio = match args.audio {
        Audio::System => {
            let rules = rules_for(&args.apps);
            Some(tokio::task::spawn_blocking(move || SystemAudio::capture(rules)).await?)
        }
        Audio::None | Audio::Test => None,
    };
    let audio = match (&system_audio, args.audio) {
        (Some(system), _) => system.source.clone(),
        (None, Audio::Test) => AudioSource::Test,
        (None, _) => AudioSource::None,
    };

    let (events_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut names = std::collections::HashMap::new();
        while let Some(event) = events.recv().await {
            match event {
                HostEvent::RoomReady { invite } => {
                    println!(
                        "\nSala criada. Mande este link para quem vai assistir:\n  {invite}\n"
                    );
                    println!("Quem assiste (v0.1): harmony-recv {invite}\n");
                    println!("(Para conversar no chat, digite e tecle Enter.)\n");
                }
                HostEvent::ViewerJoined { peer, name } => {
                    println!("{name} entrou na sala.");
                    names.insert(peer, name);
                }
                HostEvent::ViewerUnreachable { .. } => println!(
                    "Não foi possível conectar direto a um espectador: a rede de um dos lados \
                     bloqueia conexões diretas."
                ),
                HostEvent::ViewerConnected { .. }
                | HostEvent::ViewerInterrupted { .. }
                | HostEvent::ViewerLeft { .. }
                | HostEvent::SignalingLost => {}
                HostEvent::Voice(event) => tracing::info!(?event, "voice"),
                HostEvent::Chat(event) => println!("{}", chat_line(&event, &names)),
            }
        }
    });

    let session = HostSession {
        server: args.server,
        public_url: args.public_url,
        name: args.name,
        sender: SenderConfig {
            video,
            audio,
            encoder,
            max_width: args.max_height * 16 / 9,
            max_height: args.max_height,
            fps: args.fps,
            bitrate_kbps: args.bitrate,
            microphone: args.mic.microphone(args.mic_source),
        },
    };
    let (controls, controls_rx) = tokio::sync::mpsc::unbounded_channel();
    chat_from_stdin(controls);
    let end = run_host(session, events_tx, controls_rx, async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await;
    drop(system_audio);
    drop(portal);
    if end? == HostEnd::Alone {
        println!("Sem espectadores e sem servidor de sinalização: encerrando.");
    }
    Ok(())
}

/// `--app firefox` matches the binary, the Flatpak id or the app name.
fn rules_for(apps: &[String]) -> Rules {
    if apps.is_empty() {
        return Rules::everything();
    }
    let keys: Vec<AppKey> = apps
        .iter()
        .flat_map(|app| {
            [
                AppKey::Binary(app.clone()),
                AppKey::Flatpak(app.clone()),
                AppKey::Name(app.clone()),
            ]
        })
        .collect();
    Rules::only(&keys)
}
