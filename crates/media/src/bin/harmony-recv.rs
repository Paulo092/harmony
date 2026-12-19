//! Joins a room through its invite and watches whoever shares; optionally
//! shares a test pattern too. Every line typed goes to the room's chat.

mod cli;

use clap::{Parser, ValueEnum};
use harmony_media::sender::{AudioSource, SenderConfig, VideoSource};
use harmony_media::session::{
    RoomEntry, RoomSession, SessionControl, Sharing, chat_from_stdin, run_room,
};
use harmony_media::voice_fx::VoiceEffect;
use tracing_subscriber::EnvFilter;

use cli::Mic;

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Share {
    None,
    /// Moving test pattern and a quiet tone.
    Test,
}

#[derive(Debug, Parser)]
#[command(about = "Join a Harmony room")]
struct Args {
    /// Invite link (https://<host>/s/<id> or harmony://<host>/s/<id>) or room id.
    link: String,
    /// Signaling WebSocket URL. Default: taken from the invite link, else
    /// $HARMONY_SIGNALING_URL, else ws://127.0.0.1:8080/ws.
    #[arg(long)]
    server: Option<String>,
    #[arg(long, default_value = "Guest")]
    name: String,
    /// Voice chat microphone.
    #[arg(long, value_enum, default_value_t = Mic::None)]
    mic: Mic,
    /// With `--mic default`: a specific PipeWire source (`node.name`, see
    /// `wpctl status`) instead of the system default.
    #[arg(long, value_name = "NODE")]
    mic_source: Option<String>,
    /// Speak with another voice: robot, radio, ghost, squirrel, orc, demon or
    /// alien.
    #[arg(long, value_parser = voice_effect)]
    voice: Option<VoiceEffect>,
    /// Share something in the room too.
    #[arg(long, value_enum, default_value_t = Share::None)]
    share: Share,
    /// Force an encoder for `--share`: vah264enc, nvcudah264enc, nvh264enc or
    /// x264enc.
    #[arg(long)]
    encoder: Option<String>,
    /// Do not watch other people's transmissions.
    #[arg(long)]
    no_watch: bool,
    /// Download every file sent in the chat into this folder.
    #[arg(long, value_name = "DIR")]
    save_files: Option<std::path::PathBuf>,
}

fn voice_effect(id: &str) -> Result<VoiceEffect, String> {
    VoiceEffect::from_id(id).ok_or_else(|| format!("there is no voice called {id}"))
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

    let (controls, controls_rx) = tokio::sync::mpsc::unbounded_channel();
    if let Share::Test = args.share {
        let config = SenderConfig {
            video: VideoSource::Test,
            audio: AudioSource::Test,
            encoder: cli::encoder(args.encoder.as_deref())?,
            max_width: 1280,
            max_height: 720,
            fps: 30,
            bitrate_kbps: 2500,
        };
        controls
            .send(SessionControl::StartSharing(Box::new(Sharing {
                config,
                keep_alive: Box::new(()),
            })))
            .map_err(|_| anyhow::anyhow!("session gone"))?;
    }
    if args.voice.is_some() {
        controls
            .send(SessionControl::SetVoiceEffect(args.voice))
            .map_err(|_| anyhow::anyhow!("session gone"))?;
    }
    let (events_tx, events) = tokio::sync::mpsc::unbounded_channel();
    cli::print_events(
        events,
        controls.clone(),
        !args.no_watch,
        args.save_files.clone(),
    );
    chat_from_stdin(controls);

    let session = RoomSession {
        entry: RoomEntry::Join {
            link: args.link,
            server: args.server,
        },
        name: args.name,
        microphone: args.mic.microphone(args.mic_source),
    };
    let end = run_room(session, events_tx, controls_rx, async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await?;
    cli::print_end(&end);
    Ok(())
}
