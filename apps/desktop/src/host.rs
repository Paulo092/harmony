//! Host session as the window runs it: open the room (local signaling +
//! tunnel) and the screen capture at the same time, then share.

use anyhow::Context;
use harmony_audio_patchbay::{AppKey, Rules};

use harmony_capture::{CaptureError, PortalCapture, SessionKind};
use harmony_media::encoder::H264Encoder;
use harmony_media::sender::{AudioSource, SenderConfig, VideoSource};
use harmony_media::session::{HostEnd, HostEvent, HostSession, SessionControl, run_host};
use harmony_media::system_audio::SystemAudio;
use harmony_media::voice::Microphone;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;

use crate::relay::{Relay, TunnelMissing};
use crate::runtime;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioChoice {
    /// Muted: the audio track exists but carries silence, so it can be
    /// turned on mid-transmission.
    None,
    /// Every app except Harmony.
    Everything,
    Only(Vec<AppKey>),
}

impl AudioChoice {
    pub fn rules(&self) -> Rules {
        match self {
            Self::None => Rules::nothing(),
            Self::Everything => Rules::everything(),
            Self::Only(apps) => Rules::only(apps),
        }
    }
}

pub struct HostOptions {
    pub name: String,
    pub audio: AudioChoice,
    /// 720 or 1080.
    pub max_height: u32,
    pub microphone: Microphone,
}

pub enum HostUpdate {
    Status(&'static str),
    /// Whether the audio can be changed while transmitting (false when
    /// PipeWire could not separate the apps, or with no audio at all).
    AudioAdjustable(bool),
    /// Shown as a toast; the transmission goes on.
    Warning(&'static str),
    Event(HostEvent),
    /// `Err` holds a message for the user (pt-BR).
    Finished(Result<HostEnd, String>),
}

/// Controls a running host session.
pub struct HostHandle {
    /// Send (or drop) to stop.
    pub stop: oneshot::Sender<()>,
    /// Which apps are heard, changed mid-transmission.
    pub audio: UnboundedSender<AudioChoice>,
    /// Mute and voice volumes.
    pub voice: UnboundedSender<SessionControl>,
}

/// Starts the session in the background.
pub fn start(options: HostOptions, ui: UnboundedSender<HostUpdate>) -> HostHandle {
    let (stop_tx, stop_rx) = oneshot::channel();
    let (audio_tx, audio_rx) = unbounded_channel();
    let (voice_tx, voice_rx) = unbounded_channel();
    runtime().spawn(async move {
        let result = run(options, &ui, stop_rx, audio_rx, voice_rx)
            .await
            .map_err(|err| {
                tracing::error!("host session failed: {err:#}");
                describe(&err)
            });
        let _ = ui.send(HostUpdate::Finished(result));
    });
    HostHandle {
        stop: stop_tx,
        audio: audio_tx,
        voice: voice_tx,
    }
}

async fn run(
    options: HostOptions,
    ui: &UnboundedSender<HostUpdate>,
    mut stop: oneshot::Receiver<()>,
    mut audio_changes: UnboundedReceiver<AudioChoice>,
    voice: UnboundedReceiver<SessionControl>,
) -> anyhow::Result<HostEnd> {
    let _ = ui.send(HostUpdate::Status(
        "Escolha o que transmitir no diálogo do sistema. Enquanto isso, a sala está sendo aberta na internet…",
    ));
    let use_portal = SessionKind::detect() != SessionKind::X11;
    let setup = async {
        let capture = async {
            if use_portal {
                PortalCapture::start(None).await.map(Some)
            } else {
                Ok(None)
            }
        };
        let (relay, portal) = tokio::join!(Relay::start(), capture);
        anyhow::Ok((relay?, portal?))
    };
    let (relay, portal) = tokio::select! {
        ready = setup => ready?,
        _ = &mut stop => return Ok(HostEnd::Stopped),
    };
    let _ = ui.send(HostUpdate::Status("Criando a sala…"));

    let video = match &portal {
        Some(p) => VideoSource::Portal {
            fd: p.fd(),
            node_id: p.node_id(),
        },
        None => VideoSource::X11,
    };
    // Kept alive for the whole transmission: dropping it removes the
    // virtual source. Created even when muted, so audio can be turned on
    // later without reconnecting the viewers.
    let rules = options.audio.rules();
    let system_audio = tokio::task::spawn_blocking(move || SystemAudio::capture(rules)).await?;
    let audio_source = if system_audio.is_filtered() {
        system_audio.source.clone()
    } else if options.audio == AudioChoice::None {
        AudioSource::None
    } else {
        let _ = ui.send(HostUpdate::Warning(
            "Não deu para separar os apps: vai todo o som do computador",
        ));
        system_audio.source.clone()
    };
    let _ = ui.send(HostUpdate::AudioAdjustable(system_audio.is_filtered()));
    let encoder = H264Encoder::detect()?;
    tracing::info!(encoder = encoder.factory_name(), "video encoder");
    let session = HostSession {
        server: relay.server.clone(),
        public_url: relay.public_url.clone(),
        name: options.name,
        sender: SenderConfig {
            video,
            audio: audio_source,
            encoder,
            max_width: options.max_height * 16 / 9,
            max_height: options.max_height,
            fps: 30,
            bitrate_kbps: 4000,
            microphone: options.microphone,
        },
    };

    let (events_tx, mut events) = unbounded_channel();
    let forward = ui.clone();
    runtime().spawn(async move {
        while let Some(event) = events.recv().await {
            let _ = forward.send(HostUpdate::Event(event));
        }
    });
    let apply_audio_changes = async {
        while let Some(choice) = audio_changes.recv().await {
            tracing::info!(?choice, "audio changed");
            system_audio.set_rules(choice.rules());
        }
        // The window went away; keep the session itself running.
        std::future::pending::<()>().await;
    };
    let end = tokio::select! {
        end = run_host(session, events_tx, voice, async move {
            let _ = stop.await;
        }) => end.context("transmission failed"),
        // Never completes; here only to satisfy `select!`.
        () = apply_audio_changes => Ok(HostEnd::Stopped),
    };
    // The capture and the helper processes end here, after the pipeline.
    drop(system_audio);
    drop(portal);
    drop(relay);
    end
}

fn describe(err: &anyhow::Error) -> String {
    if err.downcast_ref::<TunnelMissing>().is_some() {
        return "O cloudflared não está instalado. Ele abre a sala na internet sem precisar \
                de conta.\n\nNo Arch: sudo pacman -S cloudflared\nNo Zorin/Ubuntu: siga \
                https://pkg.cloudflare.com/ e instale o pacote cloudflared."
            .into();
    }
    if err.downcast_ref::<CaptureError>().is_some() {
        return format!("A captura de tela não foi permitida ou falhou.\n\n{err:#}");
    }
    format!("A transmissão parou com um erro.\n\n{err:#}")
}
