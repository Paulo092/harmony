//! v0.1 proof of concept: join a room and play the host's screen and audio.

use clap::Parser;
use telap2p_media::receiver::ReceiverConfig;
use telap2p_media::session::{ViewerEnd, ViewerEvent, ViewerSession, run_viewer};
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(about = "Watch a TelaP2P room")]
struct Args {
    /// Invite link (telap2p://sala/<id> or https://<host>/s/<id>) or room id.
    link: String,
    /// Signaling WebSocket URL. Default: taken from an https invite link,
    /// else $TELAP2P_SIGNALING_URL, else ws://127.0.0.1:8080/ws.
    #[arg(long)]
    server: Option<String>,
    #[arg(long, default_value = "Viewer")]
    name: String,
    /// Jitter buffer in ms.
    #[arg(long, default_value_t = 75, value_parser = clap::value_parser!(u32).range(20..=500))]
    latency: u32,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();
    let args = Args::parse();
    telap2p_media::init()?;

    let (events_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            match event {
                ViewerEvent::Joined { host_name } => {
                    println!("Entrou na sala de {host_name}. Conectando...")
                }
                ViewerEvent::Connected => println!("Conectado direto a quem transmite."),
                ViewerEvent::Interrupted | ViewerEvent::SignalingLost => {}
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
        },
    };
    let end = run_viewer(session, events_tx, async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await?;
    match end {
        ViewerEnd::RoomClosed { reason } => println!("Transmissão encerrada ({reason})."),
        ViewerEnd::ConnectionLost => println!("Conexão com quem transmite perdida."),
        ViewerEnd::Stopped | ViewerEnd::EndOfStream => {}
    }
    Ok(())
}
