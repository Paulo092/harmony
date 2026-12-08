//! Viewer session as the window runs it: the video goes to the window's
//! `gtk4paintablesink`, the audio to its own PipeWire stream.

use telap2p_media::gst;
use telap2p_media::receiver::ReceiverConfig;
use telap2p_media::session::{SessionError, ViewerEnd, ViewerEvent, ViewerSession, run_viewer};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;

use crate::runtime;

pub enum ViewerUpdate {
    Event(ViewerEvent),
    /// `Err` holds a message for the user (pt-BR).
    Finished(Result<ViewerEnd, String>),
}

/// Starts watching in the background; send on the returned channel (or drop
/// it) to stop.
pub fn start(
    link: String,
    name: String,
    video_sink: gst::Element,
    ui: UnboundedSender<ViewerUpdate>,
) -> oneshot::Sender<()> {
    let (stop_tx, stop_rx) = oneshot::channel();
    runtime().spawn(async move {
        let session = ViewerSession {
            link,
            server: None,
            name,
            receiver: ReceiverConfig {
                video_sink: Some(video_sink),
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
        let result = run_viewer(session, events_tx, async move {
            let _ = stop_rx.await;
        })
        .await
        .map_err(|err| {
            tracing::error!("viewer session failed: {err}");
            describe(&err)
        });
        let _ = ui.send(ViewerUpdate::Finished(result));
    });
    stop_tx
}

fn describe(err: &SessionError) -> String {
    match err {
        SessionError::Link(_) => "Esse link não é um convite do TelaP2P.".into(),
        SessionError::Signaling(_) => "Não foi possível falar com a sala. Confira o link: \
             o endereço muda toda vez que quem transmite abre uma sala nova."
            .into(),
        SessionError::Refused { code, .. } => {
            use telap2p_protocol::ErrorCode;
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
