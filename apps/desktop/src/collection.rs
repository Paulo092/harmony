//! The collection: the cards of the people we met (see "Cartão
//! colecionável" in `docs/contexto.md`). A card comes in by itself when we
//! are in a room with someone whose profile has one and lets it be kept;
//! it follows their latest profile, and goes away when they stop letting
//! it be kept or when we take it out.
//!
//! Shown by [`crate::collection_view`].
//!
//! Kept in `$XDG_DATA_HOME/harmony/cards/`: `cards.ini` (a group per card
//! id) and `pictures/<sha256>`, shared by the cards that use it.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use gtk::glib;
use harmony_media::profile::{Profile, sha256};
use harmony_protocol::{
    Holo, MAX_CARD_NUMBER, PeerId, ProfilePart, check_profile_image, clean_bio, valid_card_id,
};

use crate::faces::{self, Who};

/// Someone's card, as last seen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Collected {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) bio: String,
    pub(crate) color: Option<u32>,
    pub(crate) number: Option<u16>,
    pub(crate) holo: Holo,
    /// Counts up as cards come in: the order we met them.
    order: u64,
    /// Seconds since 1970, the first time.
    pub(crate) met: u64,
    /// Looked at in the collection since it came in ("Novo" until then).
    pub(crate) seen: bool,
    avatar: Option<String>,
    banner: Option<String>,
}

impl Collected {
    pub(crate) fn avatar(&self) -> Option<glib::Bytes> {
        picture(&self.avatar, ProfilePart::Avatar)
    }

    pub(crate) fn banner(&self) -> Option<glib::Bytes> {
        picture(&self.banner, ProfilePart::Banner)
    }

    /// The pictures' hashes, to know when they changed.
    pub(crate) fn pictures(&self) -> (Option<&str>, Option<&str>) {
        (self.avatar.as_deref(), self.banner.as_deref())
    }
}

thread_local! {
    static CARDS: RefCell<Option<Vec<Collected>>> = const { RefCell::new(None) };
}

fn with_cards<R>(f: impl FnOnce(&mut Vec<Collected>) -> R) -> R {
    CARDS.with_borrow_mut(|cards| f(cards.get_or_insert_with(load)))
}

/// `peer`'s profile came (again: `complete` once every picture is in).
/// Returns their name the first time their card comes in.
pub(crate) fn met(peer: PeerId, profile: &Profile, complete: bool) -> Option<String> {
    let card = profile.card.as_ref()?;
    if !card.keep {
        forget(&card.id);
        return None;
    }
    let name = faces::name(Who::Peer(peer));
    if name.is_empty() {
        return None;
    }
    let (changed, new) = with_cards(|cards| {
        merge(
            cards,
            card,
            &name,
            profile,
            complete,
            now(),
            &mut store_picture,
        )
    });
    if changed {
        save();
    }
    new.then_some(name)
}

/// Puts `card`, of `name` with `profile`, into `cards` (in place of an
/// older one); pictures kept with `store`. Returns (something changed, it
/// is new).
fn merge(
    cards: &mut Vec<Collected>,
    card: &harmony_protocol::Card,
    name: &str,
    profile: &Profile,
    complete: bool,
    now: u64,
    store: &mut dyn FnMut(&glib::Bytes) -> Option<String>,
) -> (bool, bool) {
    let old = cards.iter().position(|c| c.id == card.id);
    let mut picture = |part: ProfilePart, bytes: &Option<glib::Bytes>| {
        let kept = old.and_then(|i| match part {
            ProfilePart::Avatar => cards[i].avatar.clone(),
            ProfilePart::Banner => cards[i].banner.clone(),
        });
        match bytes {
            Some(bytes) => store(bytes).or(kept),
            // Still coming: the one we had stays until it does.
            None if !complete => kept,
            None => None,
        }
    };
    let avatar = picture(ProfilePart::Avatar, &profile.avatar);
    let banner = picture(ProfilePart::Banner, &profile.banner);
    let updated = Collected {
        id: card.id.clone(),
        name: name.to_owned(),
        bio: profile.bio.clone(),
        color: profile.color,
        number: card.number,
        holo: card.holo,
        order: match old {
            Some(i) => cards[i].order,
            None => cards.iter().map(|c| c.order).max().unwrap_or(0) + 1,
        },
        met: old.map_or(now, |i| cards[i].met),
        seen: old.is_some_and(|i| cards[i].seen),
        avatar,
        banner,
    };
    match old {
        Some(i) if cards[i] == updated => (false, false),
        Some(i) => {
            cards[i] = updated;
            (true, false)
        }
        None => {
            cards.push(updated);
            (true, true)
        }
    }
}

/// Takes the card `id` out of the collection.
pub(crate) fn forget(id: &str) {
    let removed = with_cards(|cards| {
        let before = cards.len();
        cards.retain(|c| c.id != id);
        cards.len() != before
    });
    if removed {
        save();
    }
}

/// The card `id` was looked at: no longer "Novo".
pub(crate) fn see(id: &str) {
    let changed = with_cards(|cards| {
        cards
            .iter_mut()
            .find(|c| c.id == id && !c.seen)
            .map(|c| c.seen = true)
            .is_some()
    });
    if changed {
        save();
    }
}

/// The cards, in the order we met them.
pub(crate) fn all() -> Vec<Collected> {
    let mut cards = with_cards(|cards| cards.clone());
    cards.sort_by_key(|c| c.order);
    cards
}

/// A picture of a kept card.
fn picture(sha: &Option<String>, part: ProfilePart) -> Option<glib::Bytes> {
    let dir = pictures_dir()?;
    let data = std::fs::read(dir.join(sha.as_deref()?)).ok()?;
    check_profile_image(part, &data).ok()?;
    Some(glib::Bytes::from_owned(data))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

// ---------------------------------------------------------------- disk ----

fn dir() -> Option<PathBuf> {
    let dir = glib::user_data_dir();
    (!dir.as_os_str().is_empty()).then(|| dir.join("harmony").join("cards"))
}

fn pictures_dir() -> Option<PathBuf> {
    dir().map(|d| d.join("pictures"))
}

/// Keeps `bytes` by their hash; returns it.
fn store_picture(bytes: &glib::Bytes) -> Option<String> {
    let dir = pictures_dir()?;
    let sha = sha256(bytes);
    let path = dir.join(&sha);
    if !path.exists() {
        let written = std::fs::create_dir_all(&dir)
            .map_err(|e| e.to_string())
            .and_then(|()| glib::file_set_contents(&path, bytes).map_err(|e| e.to_string()));
        if let Err(err) = written {
            tracing::warn!("cannot keep a card's picture: {err}");
            return None;
        }
    }
    Some(sha)
}

fn is_sha256(name: &str) -> bool {
    name.len() == 64
        && name
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn load() -> Vec<Collected> {
    let Some(dir) = dir() else {
        return Vec::new();
    };
    let keys = glib::KeyFile::new();
    if keys
        .load_from_file(dir.join("cards.ini"), glib::KeyFileFlags::NONE)
        .is_err()
    {
        return Vec::new();
    }
    let text = |group: &str, key: &str| {
        keys.string(group, key)
            .ok()
            .map(|s| s.to_string())
            .filter(|s| !s.is_empty())
    };
    keys.groups()
        .iter()
        .map(|g| g.to_string())
        .filter(|id| valid_card_id(id))
        .map(|id| Collected {
            name: text(&id, "name").unwrap_or_default(),
            bio: clean_bio(&text(&id, "bio").unwrap_or_default()),
            color: text(&id, "color").and_then(|c| crate::widgets::parse_color(&c)),
            number: keys
                .integer(&id, "number")
                .ok()
                .and_then(|n| u16::try_from(n).ok())
                .filter(|n| *n <= MAX_CARD_NUMBER),
            holo: text(&id, "holo").map_or_else(Holo::default, |h| Holo::from_name(&h)),
            order: keys.uint64(&id, "order").unwrap_or(0),
            met: keys.uint64(&id, "met").unwrap_or(0),
            seen: keys.boolean(&id, "seen").unwrap_or(true),
            avatar: text(&id, "avatar").filter(|s| is_sha256(s)),
            banner: text(&id, "banner").filter(|s| is_sha256(s)),
            id,
        })
        .filter(|c| !c.name.is_empty())
        .collect()
}

fn save() {
    let Some(dir) = dir() else {
        return;
    };
    let keys = glib::KeyFile::new();
    let used = with_cards(|cards| {
        let mut used = HashSet::new();
        for c in cards.iter() {
            keys.set_string(&c.id, "name", &c.name);
            keys.set_string(&c.id, "bio", &c.bio);
            if let Some(color) = c.color {
                keys.set_string(&c.id, "color", &format!("#{color:06x}"));
            }
            if let Some(number) = c.number {
                keys.set_integer(&c.id, "number", i32::from(number));
            }
            keys.set_string(&c.id, "holo", c.holo.as_str());
            keys.set_uint64(&c.id, "order", c.order);
            keys.set_uint64(&c.id, "met", c.met);
            keys.set_boolean(&c.id, "seen", c.seen);
            for (key, sha) in [("avatar", &c.avatar), ("banner", &c.banner)] {
                if let Some(sha) = sha {
                    keys.set_string(&c.id, key, sha);
                    used.insert(sha.clone());
                }
            }
        }
        used
    });
    let written = std::fs::create_dir_all(&dir)
        .map_err(|e| e.to_string())
        .and_then(|()| {
            keys.save_to_file(dir.join("cards.ini"))
                .map_err(|e| e.to_string())
        });
    if let Err(err) = written {
        tracing::warn!("cannot keep the collection: {err}");
        return;
    }
    // Pictures no card uses any more.
    let Some(pictures) = pictures_dir() else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(&pictures) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_sha256(&name)
            && !used.contains(&name)
            && let Err(err) = std::fs::remove_file(entry.path())
        {
            tracing::warn!("cannot remove an unused card picture: {err}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(id: &str) -> harmony_protocol::Card {
        harmony_protocol::Card {
            id: id.repeat(16),
            number: Some(7),
            holo: Holo::Sparkles,
            keep: true,
        }
    }

    #[test]
    fn cards_come_in_and_follow_the_profile() {
        let gif = glib::Bytes::from_static(b"GIF89a");
        let mut stored = Vec::new();
        let mut store = |b: &glib::Bytes| {
            stored.push(b.clone());
            Some("a".repeat(64))
        };
        let mut cards = Vec::new();
        let ana = card("a1");
        // The text first; the picture is still coming.
        let mut profile = Profile {
            bio: "oi".into(),
            card: Some(ana.clone()),
            ..Profile::default()
        };
        assert_eq!(
            merge(&mut cards, &ana, "Ana", &profile, false, 100, &mut store),
            (true, true)
        );
        assert_eq!((cards[0].order, cards[0].met), (1, 100));
        assert!(!cards[0].seen);
        cards[0].seen = true;
        assert_eq!(cards[0].avatar, None);
        // The picture came.
        profile.avatar = Some(gif.clone());
        assert_eq!(
            merge(&mut cards, &ana, "Ana", &profile, true, 200, &mut store),
            (true, false)
        );
        assert_eq!(cards[0].avatar.as_deref(), Some(&*"a".repeat(64)));
        // Again, in another room: nothing changes; the picture we have
        // stays while theirs is coming.
        profile.avatar = None;
        assert_eq!(
            merge(&mut cards, &ana, "Ana", &profile, false, 300, &mut store),
            (false, false)
        );
        // They took their picture out.
        assert_eq!(
            merge(&mut cards, &ana, "Ana", &profile, true, 300, &mut store),
            (true, false)
        );
        assert_eq!(cards[0].avatar, None);
        assert_eq!(cards[0].met, 100);
        assert!(cards[0].seen, "an update keeps it seen");
        // Someone else comes after.
        let bia = card("b2");
        let other = Profile {
            card: Some(bia.clone()),
            ..Profile::default()
        };
        merge(&mut cards, &bia, "Bia", &other, true, 400, &mut store);
        assert_eq!(cards[1].order, 2);
        assert_eq!(stored.len(), 1);
    }

    #[test]
    fn picture_names() {
        assert!(is_sha256(&"ab".repeat(32)));
        assert!(!is_sha256("../cards.ini"));
        assert!(!is_sha256(&"AB".repeat(32)));
    }
}
