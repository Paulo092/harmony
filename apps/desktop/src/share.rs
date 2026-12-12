//! Sharing the screen from the window: the capture (portal on Wayland,
//! X11 otherwise) and the system audio are set up here, then handed to the
//! room session, which keeps them alive while the transmission runs.

use std::sync::{Arc, Mutex, PoisonError, Weak};

use harmony_audio_patchbay::{AppKey, Rules};
use harmony_capture::{CaptureError, PortalCapture, SessionKind};
use harmony_media::encoder::H264Encoder;
use harmony_media::sender::{AudioSource, SenderConfig, VideoSource};
use harmony_media::session::{SessionControl, Sharing};
use harmony_media::system_audio::SystemAudio;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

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

pub struct ShareOptions {
    pub audio: AudioChoice,
    /// 720 or 1080.
    pub max_height: u32,
}

pub enum ShareUpdate {
    /// Whether the audio can be changed while sharing (false when PipeWire
    /// could not separate the apps).
    AudioAdjustable(bool),
    /// Shown as a toast; sharing goes on (pt-BR).
    Warning(&'static str),
    /// Sharing did not start (pt-BR). On success the session reports
    /// `RoomEvent::OwnSharing`.
    Failed(String),
}

/// Changes the apps heard while sharing; dropping it is fine.
pub struct ShareHandle {
    pub audio: UnboundedSender<AudioChoice>,
}

/// What the session keeps alive while sharing. The capture goes with it.
struct Resources {
    _portal: Option<PortalCapture>,
    _audio: Arc<Mutex<SystemAudio>>,
}

/// Sets the capture up in the background (the portal asks the user what to
/// share) and hands it to the session.
pub fn start(
    options: ShareOptions,
    session: UnboundedSender<SessionControl>,
    ui: UnboundedSender<ShareUpdate>,
) -> ShareHandle {
    let (audio_tx, audio_rx) = unbounded_channel();
    runtime().spawn(async move {
        match prepare(options, &ui).await {
            Ok((sharing, audio)) => {
                if session
                    .send(SessionControl::StartSharing(Box::new(sharing)))
                    .is_err()
                {
                    return;
                }
                follow_audio_changes(audio, audio_rx).await;
            }
            Err(err) => {
                tracing::error!("cannot share the screen: {err:#}");
                let _ = ui.send(ShareUpdate::Failed(describe(&err)));
            }
        }
    });
    ShareHandle { audio: audio_tx }
}

async fn prepare(
    options: ShareOptions,
    ui: &UnboundedSender<ShareUpdate>,
) -> anyhow::Result<(Sharing, Weak<Mutex<SystemAudio>>)> {
    // Development: a moving test pattern instead of the screen, so tests
    // never open the portal dialog.
    let test_screen = std::env::var_os("HARMONY_TEST_SCREEN").is_some();
    let portal = if test_screen || SessionKind::detect() == SessionKind::X11 {
        None
    } else {
        Some(PortalCapture::start(None).await?)
    };
    let video = match &portal {
        Some(p) => VideoSource::Portal {
            fd: p.fd(),
            node_id: p.node_id(),
            size: p.size(),
        },
        None if test_screen => VideoSource::Test,
        None => VideoSource::X11,
    };
    // Created even when muted, so the audio can be turned on later without
    // reconnecting anyone.
    let rules = options.audio.rules();
    let system_audio = tokio::task::spawn_blocking(move || SystemAudio::capture(rules)).await?;
    let audio = if system_audio.is_filtered() {
        system_audio.source.clone()
    } else if options.audio == AudioChoice::None {
        AudioSource::None
    } else {
        let _ = ui.send(ShareUpdate::Warning(
            "Não deu para separar os apps: vai todo o som do computador",
        ));
        system_audio.source.clone()
    };
    let _ = ui.send(ShareUpdate::AudioAdjustable(system_audio.is_filtered()));
    // Trial encodes block for a moment: keep them off the runtime threads.
    let encoder = tokio::task::spawn_blocking(H264Encoder::detect).await??;
    tracing::info!(encoder = encoder.factory_name(), "video encoder");

    let system_audio = Arc::new(Mutex::new(system_audio));
    let weak = Arc::downgrade(&system_audio);
    let sharing = Sharing {
        config: SenderConfig {
            video,
            audio,
            encoder,
            max_width: options.max_height * 16 / 9,
            max_height: options.max_height,
            fps: 30,
            // 720p is also the choice for a weak connection: less to send.
            bitrate_kbps: if options.max_height <= 720 {
                2500
            } else {
                4000
            },
        },
        keep_alive: Box::new(Resources {
            _portal: portal,
            _audio: system_audio,
        }),
    };
    Ok((sharing, weak))
}

/// Applies the window's audio choices while the transmission (which owns
/// the virtual source) lasts.
async fn follow_audio_changes(
    audio: Weak<Mutex<SystemAudio>>,
    mut changes: UnboundedReceiver<AudioChoice>,
) {
    while let Some(choice) = changes.recv().await {
        let Some(audio) = audio.upgrade() else {
            break;
        };
        tracing::info!(?choice, "audio changed");
        audio
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .set_rules(choice.rules());
    }
}

fn describe(err: &anyhow::Error) -> String {
    if err.downcast_ref::<CaptureError>().is_some() {
        return format!("A captura de tela não foi permitida ou falhou.\n\n{err:#}");
    }
    format!("Não deu para começar a transmitir.\n\n{err:#}")
}
