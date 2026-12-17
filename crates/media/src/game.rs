//! What people in the room are playing (see
//! `harmony_protocol::ChatMessage::Playing`): our own game, announced to
//! whoever the chat reaches, and everyone else's, with its cover fetched
//! like a profile picture and kept by its hash.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gst::glib;
use gstreamer as gst;
use harmony_protocol::{ChatMessage, Game, PeerId, ProfileImage, check_game_cover};

use crate::chat::{Outbox, Pinned};
use crate::profile::{Wanted, sha256};

/// A game being played, as shown. `cover` is a PNG or JPEG within
/// `harmony_protocol::check_game_cover`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Playing {
    pub name: String,
    pub steam_app_id: Option<u32>,
    pub cover: Option<glib::Bytes>,
    /// When it started, by this computer's clock, if known.
    pub started: Option<Instant>,
}

/// What we play, told to each one who arrives with the time played so far.
#[derive(Debug, Clone)]
pub(crate) struct Announced {
    game: Option<Game>,
    started: Option<Instant>,
}

impl Announced {
    /// The message to send now.
    pub(crate) fn message(&self) -> ChatMessage {
        ChatMessage::playing(self.game.clone().map(|game| Game {
            played_secs: self.started.map(|s| s.elapsed().as_secs()),
            ..game
        }))
    }
}

/// What we play (`None`: nothing), its cover kept in `outbox` for whoever
/// asks for it. A cover that does not pass the checks is left out.
pub(crate) fn announce(playing: Option<&Playing>, outbox: &Outbox) -> Announced {
    let Some(playing) = playing else {
        outbox.pin(Pinned::GameCover, None);
        return Announced {
            game: None,
            started: None,
        };
    };
    let cover = playing.cover.as_ref().and_then(|data| {
        if let Err(err) = check_game_cover(data) {
            tracing::warn!("game cover left out: {err}");
            return None;
        }
        Some(ProfileImage {
            id: outbox.pin(Pinned::GameCover, Some(data.clone()))?,
            size: data.len() as u64,
            sha256: sha256(data),
        })
    });
    if cover.is_none() {
        outbox.pin(Pinned::GameCover, None);
    }
    Announced {
        game: Some(Game {
            name: playing.name.clone(),
            steam_app_id: playing.steam_app_id,
            cover,
            played_secs: None,
        }),
        started: playing.started,
    }
}

/// Everyone else's games; the covers outlive reconnects.
#[derive(Debug, Default)]
pub(crate) struct Games {
    /// What each one plays, and since when by our clock.
    announced: HashMap<PeerId, (Game, Option<Instant>)>,
    /// Covers received, by hash.
    covers: HashMap<String, glib::Bytes>,
    /// Covers being fetched: (from, their file id) → hash.
    fetching: HashMap<(PeerId, u32), String>,
}

impl Games {
    /// `peer` told what they play: what to show now, as far as known.
    pub(crate) fn announced(&mut self, peer: PeerId, game: Option<Game>) -> Option<Playing> {
        match game {
            Some(game) => {
                let started = game
                    .played_secs
                    .and_then(|secs| Instant::now().checked_sub(Duration::from_secs(secs)));
                self.announced.insert(peer, (game, started));
            }
            None => {
                self.announced.remove(&peer);
            }
        }
        self.playing(peer)
    }

    /// What `peer` plays, with the cover if we have it.
    pub(crate) fn playing(&self, peer: PeerId) -> Option<Playing> {
        let (game, started) = self.announced.get(&peer)?;
        Some(Playing {
            name: game.name.clone(),
            steam_app_id: game.steam_app_id,
            cover: game
                .cover
                .as_ref()
                .and_then(|c| self.covers.get(&c.sha256))
                .cloned(),
            started: *started,
        })
    }

    /// The cover of `peer`'s game, if we lack it and are not fetching it.
    pub(crate) fn missing(&self, peer: PeerId) -> Option<Wanted> {
        let cover = self.announced.get(&peer)?.0.cover.as_ref()?;
        let wanted = !self.covers.contains_key(&cover.sha256)
            && !self.fetching.contains_key(&(peer, cover.id));
        wanted.then_some(Wanted {
            id: cover.id,
            size: cover.size,
        })
    }

    /// We asked `peer` for their file `id`, their game's cover.
    pub(crate) fn fetching(&mut self, peer: PeerId, id: u32) {
        if let Some(cover) = self
            .announced
            .get(&peer)
            .and_then(|(g, _)| g.cover.as_ref())
            .filter(|c| c.id == id)
        {
            self.fetching.insert((peer, id), cover.sha256.clone());
        }
    }

    pub(crate) fn is_fetching(&self, peer: PeerId, id: u32) -> bool {
        self.fetching.contains_key(&(peer, id))
    }

    /// A cover arrived: kept if it is what was announced. Returns what to
    /// show now, if `peer` still plays that game.
    pub(crate) fn arrived(&mut self, peer: PeerId, id: u32, data: glib::Bytes) -> Option<Playing> {
        let hash = self.fetching.remove(&(peer, id))?;
        if sha256(&data) != hash {
            tracing::warn!(%peer, "game cover does not match its hash");
            return None;
        }
        if let Err(err) = check_game_cover(&data) {
            tracing::warn!(%peer, "game cover refused: {err}");
            return None;
        }
        self.covers.insert(hash.clone(), data);
        let current = self.announced.get(&peer)?.0.cover.as_ref()?.sha256 == hash;
        current.then(|| self.playing(peer)).flatten()
    }

    /// The fetch of `peer`'s file `id` failed; `true` if it was a cover.
    pub(crate) fn failed(&mut self, peer: PeerId, id: u32) -> bool {
        self.fetching.remove(&(peer, id)).is_some()
    }

    /// `peer` left: what they played goes (they tell it again when they
    /// come back); the covers stay.
    pub(crate) fn forget(&mut self, peer: PeerId) {
        self.announced.remove(&peer);
        self.fetching.retain(|(from, _), _| *from != peer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An 8×6 orange PNG.
    fn png() -> glib::Bytes {
        glib::Bytes::from_static(&[
            137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 8, 0, 0, 0, 6,
            8, 2, 0, 0, 0, 200, 23, 233, 220, 0, 0, 0, 20, 73, 68, 65, 84, 120, 156, 99, 248, 95,
            165, 130, 31, 49, 12, 40, 68, 33, 0, 106, 54, 42, 29, 99, 214, 232, 168, 0, 0, 0, 0,
            73, 69, 78, 68, 174, 66, 96, 130,
        ])
    }

    #[test]
    fn announces_and_receives_a_game() {
        let outbox = Outbox::default();
        let ours = Playing {
            name: "Portal 2".into(),
            steam_app_id: Some(620),
            cover: Some(png()),
            started: Instant::now().checked_sub(Duration::from_secs(600)),
        };
        let message = announce(Some(&ours), &outbox).message();
        let ChatMessage::Playing { game: Some(game) } = message.clone() else {
            panic!("unexpected {message:?}");
        };
        let cover = game.cover.clone().expect("a cover");
        assert!(game.played_secs.is_some_and(|s| (600..610).contains(&s)));
        assert_eq!(outbox.get(cover.id).as_deref(), Some(&png()[..]));

        // On the other side: the name first, then the cover.
        let peer = PeerId(2);
        let mut games = Games::default();
        let shown = games.announced(peer, Some(game.clone())).expect("shown");
        assert_eq!((shown.name.as_str(), shown.cover), ("Portal 2", None));
        let played = shown.started.map(|s| s.elapsed().as_secs());
        assert!(
            played.is_some_and(|s| (600..620).contains(&s)),
            "{played:?}"
        );
        assert_eq!(
            games.missing(peer),
            Some(Wanted {
                id: cover.id,
                size: cover.size
            })
        );
        games.fetching(peer, cover.id);
        assert!(games.is_fetching(peer, cover.id));
        assert_eq!(games.missing(peer), None);
        let wrong = glib::Bytes::from_static(b"nope");
        assert_eq!(games.arrived(peer, cover.id, wrong), None);
        games.fetching(peer, cover.id);
        let shown = games.arrived(peer, cover.id, png()).expect("shown");
        assert_eq!(shown.cover, Some(png()));

        // Stopped, then back with the same game: the cover is here.
        assert_eq!(games.announced(peer, None), None);
        let shown = games.announced(peer, Some(game)).expect("shown");
        assert_eq!(shown.cover, Some(png()));
        assert_eq!(games.missing(peer), None);

        // We stop: the cover leaves the outbox.
        assert_eq!(
            announce(None, &outbox).message(),
            ChatMessage::playing(None)
        );
        assert_eq!(outbox.get(cover.id), None);
    }
}
