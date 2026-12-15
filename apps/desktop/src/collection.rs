//! The collection: the cards of the people we met (see "Cartão
//! colecionável" in `docs/contexto.md`). A card comes in by itself when we
//! are in a room with someone whose profile has one and lets it be kept;
//! it follows their latest profile, and goes away when they stop letting
//! it be kept or when we take it out.
//!
//! Kept in `$XDG_DATA_HOME/harmony/cards/`: `cards.ini` (a group per card
//! id) and `pictures/<sha256>`, shared by the cards that use it.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use adw::prelude::*;
use gtk::glib;
use harmony_media::profile::{Profile, sha256};
use harmony_protocol::{
    Holo, MAX_CARD_NUMBER, PeerId, ProfilePart, check_profile_image, clean_bio, valid_card_id,
};

use crate::card::{HoloCard, Look};
use crate::faces::{self, Who};
use crate::widgets::{label, paragraph};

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
    met: u64,
    avatar: Option<String>,
    banner: Option<String>,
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

// ------------------------------------------------------------------ ui ----

/// A kept card as it shows, its pictures decoded in the background.
fn card_widget(card: &Collected, place: Option<(usize, usize)>, scale: f32) -> HoloCard {
    let look = Look {
        name: card.name.clone(),
        color: card.color,
        number: card.number,
        holo: card.holo,
        art: None,
        backdrop: None,
        place,
    };
    let widget = HoloCard::new(look.clone(), scale);
    let avatar = picture(&card.avatar, ProfilePart::Avatar);
    let banner = picture(&card.banner, ProfilePart::Banner);
    if avatar.is_some() || banner.is_some() {
        let weak = widget.downgrade();
        glib::spawn_future_local(async move {
            let art = match avatar {
                Some(bytes) => faces::picture(ProfilePart::Avatar, bytes).await,
                None => None,
            };
            let backdrop = match banner {
                Some(bytes) => faces::picture(ProfilePart::Banner, bytes).await,
                None => None,
            };
            if let Some(widget) = weak.upgrade() {
                widget.set_look(Look {
                    art,
                    backdrop,
                    ..look
                });
            }
        });
    }
    widget
}

/// The collection's dialog: a grid of the cards; a click shows one large.
pub(crate) fn dialog(parent: &impl IsA<gtk::Widget>) {
    let dialog = adw::Dialog::builder()
        .title("Coleção")
        .content_width(760)
        .content_height(640)
        .build();
    let nav = adw::NavigationView::new();
    let grid_page = adw::NavigationPage::builder().title("Coleção").build();
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    grid_page.set_child(Some(&view));
    nav.add(&grid_page);
    dialog.set_child(Some(&nav));
    fill(&view, &nav);
    dialog.present(Some(parent));
}

/// The grid, or a word when there is nothing yet.
fn fill(view: &adw::ToolbarView, nav: &adw::NavigationView) {
    let cards = all();
    if cards.is_empty() {
        let empty = adw::StatusPage::builder()
            .icon_name("view-grid-symbolic")
            .title("Nenhum cartão ainda")
            .description(
                "Quando você está numa sala com alguém, o cartão da pessoa vem \
                 para cá. Cada um escolhe o seu em “Editar perfil”.",
            )
            .build();
        view.set_content(Some(&empty));
        return;
    }
    let grid = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(true)
        .max_children_per_line(6)
        .column_spacing(4)
        .row_spacing(4)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .valign(gtk::Align::Start)
        .build();
    let total = cards.len();
    for (i, card) in cards.into_iter().enumerate() {
        let place = (i + 1, total);
        let widget = card_widget(&card, Some(place), 0.5);
        widget.set_cursor_from_name(Some("pointer"));
        widget.set_tooltip_text(Some(&card.name));
        let click = gtk::GestureClick::new();
        click.connect_released({
            let (view, nav) = (view.clone(), nav.clone());
            move |_, _, _, _| show_one(&card, place, &view, &nav)
        });
        widget.add_controller(click);
        grid.append(&widget);
    }
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&grid)
        .build();
    view.set_content(Some(&scroll));
}

/// One card, large, with what the person wrote and a way to take it out.
fn show_one(
    card: &Collected,
    place: (usize, usize),
    grid_view: &adw::ToolbarView,
    nav: &adw::NavigationView,
) {
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .halign(gtk::Align::Center)
        .margin_bottom(24)
        .build();
    content.append(&card_widget(card, Some(place), 1.0));
    if !card.bio.is_empty() {
        let bio = paragraph(&card.bio, &["harmony-profile-bio"]);
        bio.set_max_width_chars(40);
        bio.set_justify(gtk::Justification::Center);
        content.append(&bio);
    }
    if let Some(date) = glib::DateTime::from_unix_local(i64::try_from(card.met).unwrap_or(0))
        .ok()
        .and_then(|d| d.format("%d/%m/%Y").ok())
        .filter(|_| card.met > 0)
    {
        content.append(&label(
            &format!("Na coleção desde {date}"),
            &["harmony-muted", "harmony-small"],
        ));
    }
    let remove = gtk::Button::builder()
        .label("Tirar da coleção")
        .halign(gtk::Align::Center)
        .margin_top(8)
        .css_classes(["destructive-action"])
        .build();
    content.append(&remove);
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&content)
        .build();
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&scroll));
    let page = adw::NavigationPage::builder()
        .title(card.name.as_str())
        .child(&view)
        .build();
    remove.connect_clicked({
        let (id, grid_view, nav) = (card.id.clone(), grid_view.clone(), nav.clone());
        move |_| {
            forget(&id);
            fill(&grid_view, &nav);
            nav.pop();
        }
    });
    nav.push(&page);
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
