//! The room session as the window runs it: for a new room, the local
//! signaling server and the tunnel first; then the session itself, in the
//! background.

use anyhow::Context;
use harmony_media::session::{
    RoomEnd, RoomEntry, RoomEvent, RoomSession, SessionControl, SessionError, run_room,
};
use harmony_media::voice::Microphone;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;

use crate::relay::{LinkState, Relay, TunnelMissing};
use crate::runtime;

pub struct RoomOptions {
    /// The invite to join; `None` opens a new room.
    pub link: Option<String>,
    pub name: String,
    pub microphone: Microphone,
}

pub enum RoomUpdate {
    /// While the room is being opened (pt-BR).
    Status(&'static str),
    /// Our room's server answers here too, on this machine only
    /// ([`Relay::local_url`]).
    LocalServer(String),
    /// Whether our room's invite works from the internet yet; only for a
    /// room we opened through the tunnel.
    Link(LinkState),
    Event(RoomEvent),
    /// `Err` holds a message for the user (pt-BR).
    Finished(Result<RoomEnd, String>),
}

/// Controls a running room session.
pub struct RoomHandle {
    /// Send (or drop) to leave.
    pub stop: oneshot::Sender<()>,
    pub controls: UnboundedSender<SessionControl>,
}

/// Starts the session in the background.
pub fn start(options: RoomOptions, ui: UnboundedSender<RoomUpdate>) -> RoomHandle {
    let (stop_tx, stop_rx) = oneshot::channel();
    let (controls_tx, controls_rx) = unbounded_channel();
    runtime().spawn(async move {
        let (events_tx, mut events) = unbounded_channel();
        let forward = ui.clone();
        runtime().spawn(async move {
            while let Some(event) = events.recv().await {
                let _ = forward.send(RoomUpdate::Event(event));
            }
        });
        let stop = async move {
            let _ = stop_rx.await;
        };
        let result = run(options, &ui, events_tx, controls_rx, stop)
            .await
            .map_err(|err| {
                tracing::error!("room session failed: {err:#}");
                describe(&err)
            });
        let _ = ui.send(RoomUpdate::Finished(result));
    });
    RoomHandle {
        stop: stop_tx,
        controls: controls_tx,
    }
}

async fn run(
    options: RoomOptions,
    ui: &UnboundedSender<RoomUpdate>,
    events: UnboundedSender<RoomEvent>,
    controls: tokio::sync::mpsc::UnboundedReceiver<SessionControl>,
    stop: impl std::future::Future<Output = ()>,
) -> anyhow::Result<RoomEnd> {
    tokio::pin!(stop);
    // Kept for the whole session: dropping it stops the server and tunnel.
    let mut relay = None;
    let mut link_check = None;
    let entry = match options.link {
        Some(link) => {
            let _ = ui.send(RoomUpdate::Status("Entrando na sala…"));
            RoomEntry::Join { link, server: None }
        }
        None => {
            let _ = ui.send(RoomUpdate::Status("Abrindo a sala na internet…"));
            let started = tokio::select! {
                started = Relay::start() => started?,
                () = &mut stop => return Ok(RoomEnd::Stopped),
            };
            let entry = RoomEntry::Create {
                server: started.server.clone(),
                public_url: started.public_url.clone(),
            };
            if let Some(local) = &started.local_url {
                let _ = ui.send(RoomUpdate::LocalServer(local.clone()));
                // Through the tunnel: its address may take minutes to exist.
                let report = ui.clone();
                link_check = Some(tokio::spawn(crate::relay::watch_link(
                    started.public_url.clone(),
                    move |state| {
                        let _ = report.send(RoomUpdate::Link(state));
                    },
                )));
            }
            relay = Some(started);
            entry
        }
    };
    let session = RoomSession {
        entry,
        name: options.name,
        microphone: options.microphone,
    };
    let end = run_room(session, events, controls, stop)
        .await
        .context("room session failed");
    if let Some(check) = link_check {
        check.abort();
    }
    if let Some(relay) = relay {
        relay.stop().await;
    }
    end
}

fn describe(err: &anyhow::Error) -> String {
    if err.downcast_ref::<TunnelMissing>().is_some() {
        return "O cloudflared não está instalado. Ele abre a sala na internet sem precisar \
                de conta.\n\nNo Arch: sudo pacman -S cloudflared\nNo Zorin/Ubuntu: siga \
                https://pkg.cloudflare.com/ e instale o pacote cloudflared."
            .into();
    }
    match err.downcast_ref::<SessionError>() {
        Some(SessionError::Link(_)) => "Esse link não é um convite do Harmony.".into(),
        Some(SessionError::Signaling(err)) if err.tunnel_gone() => {
            "Esse link não leva mais a uma sala aberta: a sala fechou, ou o link é de uma sala \
             antiga. Peça um link novo a quem abriu a sala."
                .into()
        }
        Some(SessionError::Signaling(_)) => "Não foi possível falar com a sala. Se o link é \
             novo, ele ainda pode não estar pronto: um link novo leva alguns minutos para \
             funcionar. Se a sala fechou, peça um link novo a quem abriu a sala."
            .into(),
        Some(SessionError::Refused { code, .. }) => {
            use harmony_protocol::ErrorCode;
            match code {
                ErrorCode::RoomNotFound => {
                    "Essa sala não existe mais. Peça um link novo a quem abriu a sala.".into()
                }
                ErrorCode::RoomFull => "A sala está cheia (até 5 pessoas).".into(),
                ErrorCode::InvalidName => {
                    "Use um nome de 1 a 32 caracteres, numa linha só e sem símbolos de controle."
                        .into()
                }
                _ => format!("A sala recusou a entrada: {code}."),
            }
        }
        _ => format!("A sala parou com um erro.\n\n{err:#}"),
    }
}
