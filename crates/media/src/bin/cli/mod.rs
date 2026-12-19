//! Shared by the command-line tools: microphone choice, the event printout
//! (pt-BR) and watching everyone who shares.

use std::collections::HashMap;
use std::path::PathBuf;

use anyhow::Context;
use clap::ValueEnum;
use harmony_media::encoder::H264Encoder;
use harmony_media::session::{
    ChatEvent, RoomEnd, RoomEvent, SessionControl, VoiceEvent, WatchEnd, WatchState, chat_line,
};
use harmony_media::voice::Microphone;
use harmony_protocol::PeerId;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

/// Microphone for the voice chat.
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Mic {
    /// Listen only.
    None,
    /// The system's default input.
    Default,
    /// Quiet test tone.
    Test,
}

impl Mic {
    pub fn microphone(self, source: Option<String>) -> Microphone {
        match (self, source) {
            (Self::None, _) => Microphone::None,
            (Self::Default, Some(source)) => Microphone::Target(source),
            (Self::Default, None) => Microphone::Default,
            (Self::Test, _) => Microphone::Test,
        }
    }
}

/// `--encoder`, or the best one found.
pub fn encoder(name: Option<&str>) -> anyhow::Result<H264Encoder> {
    let encoder = match name {
        Some(name) => H264Encoder::from_factory_name(name)
            .with_context(|| format!("unknown encoder {name}"))?,
        None => H264Encoder::detect()?,
    };
    tracing::info!(encoder = encoder.factory_name(), "video encoder");
    Ok(encoder)
}

/// Prints what happens in the room; with `watch`, asks for every
/// transmission as soon as it starts (video in a window of its own); with
/// `save_files`, downloads every file sent in the chat into that folder.
pub fn print_events(
    mut events: UnboundedReceiver<RoomEvent>,
    controls: UnboundedSender<SessionControl>,
    watch: bool,
    save_files: Option<PathBuf>,
) {
    tokio::spawn(async move {
        let mut names: HashMap<PeerId, String> = HashMap::new();
        let mut games: HashMap<PeerId, String> = HashMap::new();
        let mut songs: HashMap<PeerId, String> = HashMap::new();
        let mut files: HashMap<(PeerId, u32), String> = HashMap::new();
        let name_of = |names: &HashMap<PeerId, String>, peer: PeerId| {
            names
                .get(&peer)
                .cloned()
                .unwrap_or_else(|| format!("#{peer}"))
        };
        while let Some(event) = events.recv().await {
            match event {
                RoomEvent::Joined { me, host, invite } => {
                    if me == host {
                        println!("\nSala criada.");
                    } else {
                        println!("\nNa sala.");
                    }
                    if let Some(invite) = invite {
                        println!("Convite: {invite}");
                        println!("Pelo terminal: harmony-recv {invite}");
                    }
                    println!(
                        "(Para conversar no chat, digite e tecle Enter; \
                         /arquivo <caminho> envia um arquivo.)\n"
                    );
                }
                RoomEvent::PeerJoined { peer, name, .. } => {
                    println!("{name} está na sala.");
                    names.insert(peer, name);
                }
                RoomEvent::PeerLeft { peer } => {
                    println!("{} saiu.", name_of(&names, peer));
                    games.remove(&peer);
                    songs.remove(&peer);
                }
                RoomEvent::PeerConnected { peer } => {
                    println!("Conectado direto a {}.", name_of(&names, peer));
                }
                RoomEvent::PeerUnreachable { peer } => println!(
                    "Não foi possível conectar direto a {}: a rede de um dos lados bloqueia \
                     conexões diretas.",
                    name_of(&names, peer)
                ),
                RoomEvent::Sharing { peer, sharing } => {
                    let name = name_of(&names, peer);
                    if sharing {
                        println!("{name} começou a transmitir.");
                        if watch {
                            let _ = controls.send(SessionControl::Watch { peer, sink: None });
                        }
                    } else {
                        println!("{name} parou de transmitir.");
                    }
                }
                RoomEvent::OwnSharing { sharing: true, .. } => println!("Transmitindo."),
                RoomEvent::OwnSharing { error, .. } => match error {
                    Some(error) => println!("Sua transmissão parou: {error}"),
                    None => println!("Sua transmissão parou."),
                },
                RoomEvent::Watcher { peer, watching } => {
                    let name = name_of(&names, peer);
                    if watching {
                        println!("{name} está assistindo à sua transmissão.");
                    } else {
                        println!("{name} parou de assistir.");
                    }
                }
                RoomEvent::Watch { peer, state } => {
                    let name = name_of(&names, peer);
                    match state {
                        WatchState::Playing => println!("Assistindo à transmissão de {name}."),
                        WatchState::Ended(WatchEnd::Unreachable) => {
                            println!("Não deu para conectar à transmissão de {name}.")
                        }
                        WatchState::Ended(WatchEnd::Failed) => {
                            println!("A transmissão de {name} falhou.")
                        }
                        WatchState::Connecting
                        | WatchState::Interrupted
                        | WatchState::Ended(WatchEnd::Stopped) => {}
                    }
                }
                RoomEvent::Reconnecting => println!("A conexão caiu. Entrando de novo na sala..."),
                RoomEvent::WaitingForLink => println!(
                    "O link ainda não responde (um link novo leva alguns minutos para \
                     funcionar). Tentando por até 15 minutos..."
                ),
                RoomEvent::SignalingLost => {
                    println!("O servidor da sala sumiu: quem está conectado continua.");
                }
                RoomEvent::PeerInterrupted { .. } | RoomEvent::Profile { .. } => {}
                RoomEvent::Playing {
                    peer: Some(peer),
                    playing,
                } => {
                    // Again when the cover arrives: only a new game is news.
                    let name = playing.map(|game| game.name);
                    if games.get(&peer) != name.as_ref() {
                        match &name {
                            Some(game) => {
                                println!("{} está jogando {game}.", name_of(&names, peer));
                            }
                            None => println!("{} parou de jogar.", name_of(&names, peer)),
                        }
                    }
                    match name {
                        Some(name) => games.insert(peer, name),
                        None => games.remove(&peer),
                    };
                }
                RoomEvent::Playing { peer: None, .. } => {}
                RoomEvent::Listening {
                    peer: Some(peer),
                    track,
                } => {
                    let song = track.map(|t| match t.artist.as_str() {
                        "" => t.title,
                        artist => format!("{} — {artist}", t.title),
                    });
                    if songs.get(&peer) != song.as_ref() {
                        match &song {
                            Some(song) => {
                                println!("{} está ouvindo {song}.", name_of(&names, peer));
                            }
                            None => println!("{} parou de ouvir música.", name_of(&names, peer)),
                        }
                    }
                    match song {
                        Some(song) => songs.insert(peer, song),
                        None => songs.remove(&peer),
                    };
                }
                RoomEvent::Listening { peer: None, .. } => {}
                RoomEvent::Voice(VoiceEvent::Changed { peer, on }) => println!(
                    "{} {} o modificador de voz.",
                    name_of(&names, peer),
                    if on { "ligou" } else { "desligou" }
                ),
                RoomEvent::Voice(event) => tracing::info!(?event, "voice"),
                RoomEvent::Chat(event) => {
                    if let Some(line) = chat_line(&event, &names) {
                        println!("{line}");
                    }
                    let Some(dir) = &save_files else { continue };
                    match event {
                        ChatEvent::FileOffered {
                            from,
                            id,
                            name,
                            size,
                            ..
                        } => {
                            files.insert((from, id), name);
                            let _ = controls.send(SessionControl::RequestFile { from, id, size });
                        }
                        ChatEvent::FileReceived { from, id, data } => {
                            let name = files.remove(&(from, id)).unwrap_or_default();
                            let mut path = dir.join(&name);
                            if path.exists() {
                                path = dir.join(format!("{from}-{id}-{name}"));
                            }
                            match std::fs::write(&path, &*data) {
                                Ok(()) => println!("(salvo em {})", path.display()),
                                Err(err) => println!("(não deu para salvar {name}: {err})"),
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    });
}

pub fn print_end(end: &RoomEnd) {
    match end {
        RoomEnd::Closed { reason } => println!("A sala foi encerrada ({reason})."),
        RoomEnd::ConnectionLost => println!("Conexão com a sala perdida."),
        RoomEnd::Unreachable => println!(
            "Não foi possível conectar direto a quem abriu a sala: a rede de um dos lados \
             bloqueia conexões diretas. Tente outra rede ou uma VPN como o Tailscale."
        ),
        RoomEnd::Alone => {
            println!("Sem ninguém na sala e sem servidor de sinalização: encerrando.")
        }
        RoomEnd::Stopped => {}
    }
}
