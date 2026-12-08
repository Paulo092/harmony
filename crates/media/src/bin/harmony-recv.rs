//! v0.1 proof of concept: join a room and play the host's screen and audio.

use clap::{Parser, ValueEnum};
use harmony_media::receiver::ReceiverConfig;
use harmony_media::session::{
    ViewerEnd, ViewerEvent, ViewerSession, chat_from_stdin, chat_line, run_viewer,
};
use harmony_media::voice::Microphone;
use tracing_subscriber::EnvFilter;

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

#[derive(Debug, Parser)]
#[command(about = "Watch a Harmony room")]
struct Args {
    /// Invite link (harmony://sala/<id> or https://<host>/s/<id>) or room id.
    link: String,
    /// Signaling WebSocket URL. Default: taken from an https invite link,
    /// else $HARMONY_SIGNALING_URL, else ws://127.0.0.1:8080/ws.
    #[arg(long)]
    server: Option<String>,
    #[arg(long, default_value = "Viewer")]
    name: String,
    /// Jitter buffer in ms.
    #[arg(long, default_value_t = 75, value_parser = clap::value_parser!(u32).range(20..=500))]
    latency: u32,
    /// Voice chat microphone.
    #[arg(long, value_enum, default_value_t = Mic::None)]
    mic: Mic,
    /// With `--mic default`: a specific PipeWire source (`node.name`, see
    /// `wpctl status`) instead of the system default.
    #[arg(long, value_name = "NODE")]
    mic_source: Option<String>,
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

    let (events_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut names = std::collections::HashMap::new();
        while let Some(event) = events.recv().await {
            match event {
                ViewerEvent::Joined { host, host_name } => {
                    println!("Entrou na sala de {host_name}. Conectando...");
                    println!("(Para conversar no chat, digite e tecle Enter.)");
                    names.insert(host, host_name);
                }
                ViewerEvent::Connected => println!("Conectado direto a quem transmite."),
                ViewerEvent::Reconnecting => {
                    println!("A conexão caiu. Entrando de novo na sala...")
                }
                ViewerEvent::PeerJoined { peer, name } => {
                    println!("{name} está na sala.");
                    names.insert(peer, name);
                }
                ViewerEvent::Interrupted
                | ViewerEvent::SignalingLost
                | ViewerEvent::PeerLeft { .. } => {}
                ViewerEvent::Voice(event) => tracing::info!(?event, "voice"),
                ViewerEvent::Chat(event) => println!("{}", chat_line(&event, &names)),
            }
        }
    });

    let session = ViewerSession {
        link: args.link,
        server: args.server,
        name: args.name,
        receiver: ReceiverConfig {
            latency_ms: args.latency,
            video_sink: None,
            microphone: match (args.mic, args.mic_source) {
                (Mic::None, _) => Microphone::None,
                (Mic::Default, Some(source)) => Microphone::Target(source),
                (Mic::Default, None) => Microphone::Default,
                (Mic::Test, _) => Microphone::Test,
            },
        },
    };
    let (controls, controls_rx) = tokio::sync::mpsc::unbounded_channel();
    chat_from_stdin(controls);
    let end = run_viewer(session, events_tx, controls_rx, async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await?;
    match end {
        ViewerEnd::RoomClosed { reason } => println!("Transmissão encerrada ({reason})."),
        ViewerEnd::ConnectionLost => println!("Conexão com quem transmite perdida."),
        ViewerEnd::Unreachable => println!(
            "Não foi possível conectar direto a quem transmite: a rede de um dos lados \
             bloqueia conexões diretas. Tente outra rede ou uma VPN como o Tailscale."
        ),
        ViewerEnd::Stopped | ViewerEnd::EndOfStream => {}
    }
    Ok(())
}
