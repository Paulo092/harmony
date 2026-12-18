//! The song we are listening to, told to the room ("Ouvindo X"): read from
//! the desktop's "now playing", which players publish on the session bus
//! (MPRIS: `org.mpris.MediaPlayer2.*`; Spotify, browsers, Rhythmbox…).
//! Only a song that is playing counts (paused is none), and only its title
//! and artist leave this computer. Off in the settings ("Mostrar na sala a
//! música que estou ouvindo").

use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib};
use harmony_media::session::SessionControl;
use harmony_protocol::Track;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::watch;

/// How often the players are asked.
const CHECK_EVERY: Duration = Duration::from_secs(10);
/// How long a player may take to answer, in milliseconds.
const ANSWER_MS: i32 = 1000;

const PLAYERS: &str = "org.mpris.MediaPlayer2.";
const PLAYER_PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER_INTERFACE: &str = "org.mpris.MediaPlayer2.Player";

/// Tells the room what we listen to, as it changes, until `controls`
/// closes. `show` is the setting: off, nothing is asked and the room hears
/// we listen to nothing.
pub async fn follow(controls: UnboundedSender<SessionControl>, mut show: watch::Receiver<bool>) {
    let mut told: Option<Track> = None;
    loop {
        let found = if *show.borrow_and_update() {
            tokio::task::spawn_blocking(detect).await.ok().flatten()
        } else {
            None
        };
        if found != told {
            tracing::info!(song = ?found.as_ref().map(|t| &t.title), "listening");
            if controls
                .send(SessionControl::SetListening(found.clone()))
                .is_err()
            {
                return;
            }
            told = found;
        }
        tokio::select! {
            () = tokio::time::sleep(CHECK_EVERY) => {}
            changed = show.changed() => {
                if changed.is_err() {
                    return;
                }
            }
        }
        if controls.is_closed() {
            return;
        }
    }
}

/// The song some player is playing now, if any.
pub fn detect() -> Option<Track> {
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
        .inspect_err(|err| tracing::debug!("no session bus: {err}"))
        .ok()?;
    players(&bus)
        .into_iter()
        .find_map(|player| playing_on(&bus, &player))
}

/// The players on the bus, in name order.
fn players(bus: &gio::DBusConnection) -> Vec<String> {
    let names = bus.call_sync(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "ListNames",
        None,
        None,
        gio::DBusCallFlags::NONE,
        ANSWER_MS,
        gio::Cancellable::NONE,
    );
    let mut players: Vec<String> = names
        .ok()
        .and_then(|reply| reply.get::<(Vec<String>,)>())
        .map(|(names,)| names)
        .unwrap_or_default()
        .into_iter()
        .filter(|name| name.starts_with(PLAYERS))
        .collect();
    players.sort();
    players
}

/// What `player` plays, if it is playing.
fn playing_on(bus: &gio::DBusConnection, player: &str) -> Option<Track> {
    let reply = bus
        .call_sync(
            Some(player),
            PLAYER_PATH,
            "org.freedesktop.DBus.Properties",
            "GetAll",
            Some(&(PLAYER_INTERFACE,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            ANSWER_MS,
            gio::Cancellable::NONE,
        )
        .inspect_err(|err| tracing::debug!(player, "player does not answer: {err}"))
        .ok()?;
    if !reply.is_type(glib::VariantTy::new("(a{sv})").ok()?) {
        return None;
    }
    let properties = glib::VariantDict::new(Some(&reply.child_value(0)));
    let status = properties.lookup::<String>("PlaybackStatus").ok()??;
    if status != "Playing" {
        return None;
    }
    let metadata = glib::VariantDict::new(Some(&properties.lookup_value("Metadata", None)?));
    track_in(&metadata)
}

/// Title and artists of a player's `Metadata`.
fn track_in(metadata: &glib::VariantDict) -> Option<Track> {
    let title = metadata.lookup::<String>("xesam:title").ok()??;
    let artist = metadata
        .lookup::<Vec<String>>("xesam:artist")
        .ok()
        .flatten()
        .unwrap_or_default()
        .into_iter()
        .map(|a| a.trim().to_owned())
        .filter(|a| !a.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
    let title = title.trim().to_owned();
    (!title.is_empty()).then_some(Track { title, artist })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_title_and_artists() {
        let metadata = glib::VariantDict::new(None);
        metadata.insert_value("xesam:title", &" Águas de Março ".to_variant());
        metadata.insert_value(
            "xesam:artist",
            &vec!["Elis Regina", " ", "Tom Jobim"].to_variant(),
        );
        metadata.insert_value("xesam:album", &"Elis & Tom".to_variant());
        assert_eq!(
            track_in(&metadata),
            Some(Track {
                title: "Águas de Março".into(),
                artist: "Elis Regina, Tom Jobim".into(),
            })
        );
        let untitled = glib::VariantDict::new(None);
        untitled.insert_value("xesam:artist", &vec!["Alguém"].to_variant());
        assert_eq!(track_in(&untitled), None);
        let no_artist = glib::VariantDict::new(None);
        no_artist.insert_value("xesam:title", &"Vídeo".to_variant());
        assert_eq!(track_in(&no_artist).map(|t| t.artist), Some(String::new()));
    }

    /// Prints the song playing now (`cargo test -p harmony-desktop --
    /// --ignored --nocapture listening`): play one first.
    #[test]
    #[ignore = "needs a song playing"]
    fn detects_the_song_playing() {
        eprintln!("{:?}", detect());
    }
}
