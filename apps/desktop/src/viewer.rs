//! Viewer session as the window runs it: the video goes to the window's
//! `gtk4paintablesink`, the audio to its own PipeWire stream.

use harmony_media::gst;
use harmony_media::receiver::ReceiverConfig;
use harmony_media::session::{
    SessionControl, SessionError, ViewerEnd, ViewerEvent, ViewerSession, run_viewer,
};
use harmony_media::voice::Microphone;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;

use crate::runtime;

pub enum ViewerUpdate {
    Event(ViewerEvent),
    /// `Err` holds a message for the user (pt-BR).
    Finished(Result<ViewerEnd, String>),
}

/// Controls a running viewer session.
pub struct ViewerHandle {
    /// Send (or drop) to stop.
    pub stop: oneshot::Sender<()>,
    /// Mute, voice and transmission volumes.
    pub voice: UnboundedSender<SessionControl>,
}

/// Starts watching in the background.
pub fn start(
    link: String,
    name: String,
    microphone: Microphone,
    video_sink: gst::Element,
    ui: UnboundedSender<ViewerUpdate>,
) -> ViewerHandle {
    let (stop_tx, stop_rx) = oneshot::channel();
    let (voice_tx, voice_rx) = unbounded_channel();
    runtime().spawn(async move {
        let session = ViewerSession {
            link,
            server: None,
            name,
            receiver: ReceiverConfig {
                video_sink: Some(video_sink),
                microphone,
                ..ReceiverConfig::default()
            },
        };
        let (events_tx, mut events) = unbounded_channel();
        let forward = ui.clone();
        runtime().spawn(async move {
            while let Some(event) = events.recv().await {
                let _ = forward.send(ViewerUpdate::Event(event));
            }
        });
        let result = run_viewer(session, events_tx, voice_rx, async move {
            let _ = stop_rx.await;
        })
        .await
        .map_err(|err| {
            tracing::error!("viewer session failed: {err}");
            describe(&err)
        });
        let _ = ui.send(ViewerUpdate::Finished(result));
    });
    ViewerHandle {
        stop: stop_tx,
        voice: voice_tx,
    }
}

fn describe(err: &SessionError) -> String {
    match err {
        SessionError::Link(_) => "Esse link não é um convite do Harmony.".into(),
        SessionError::Signaling(_) => "Não foi possível falar com a sala. Confira o link: \
             o endereço muda toda vez que quem transmite abre uma sala nova."
            .into(),
        SessionError::Refused { code, .. } => {
            use harmony_protocol::ErrorCode;
            match code {
                ErrorCode::RoomNotFound => {
                    "Essa sala não existe mais. Peça um link novo a quem transmite.".into()
                }
                ErrorCode::RoomFull => "A sala está cheia.".into(),
                ErrorCode::InvalidName => "Use um nome de 1 a 32 caracteres.".into(),
                _ => format!("A sala recusou a entrada: {code}."),
            }
        }
        other => format!("A transmissão parou com um erro.\n\n{other}"),
    }
}
