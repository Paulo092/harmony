//! Quick games, to play alone while a room opens or whenever: "Eco de
//! Brasas" for now. Each game keeps its rules (no GTK, with tests) apart
//! from its drawing. See "Jogos rápidos" in `docs/contexto.md`.

mod badge;
mod draw;
mod echo;
mod echo_board;
mod echo_view;
mod records;
mod tones;

use std::rc::Rc;

use adw::prelude::*;

use crate::widgets::{icon_button, label, text_button};
use badge::{Badge, BadgeView};
pub(crate) use echo_view::EchoView;
use echo_view::{count_notes, thousands, under_way};

pub(crate) const ICON: &str = "input-gaming-symbolic";
const LIST: &str = "list";
const GAME: &str = "game";

/// Small random numbers (SplitMix64): games need no better, and tests can
/// repeat them.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// 0 to `end` - 1 (0 for an `end` of 0).
    fn below(&mut self, end: u32) -> u32 {
        (((self.next() >> 32) * u64::from(end)) >> 32) as u32
    }

    /// 0.0 to 1.0.
    fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }
}

/// The list of games and the one being played, for a page or in the chat's
/// place in a room.
pub(crate) struct GamesPanel {
    pub(crate) root: gtk::Stack,
    view: Rc<EchoView>,
}

impl GamesPanel {
    pub(crate) fn new() -> Rc<Self> {
        let view = EchoView::new(|| {});
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .valign(gtk::Align::Start)
            .css_classes(["boxed-list"])
            .build();
        let list_page = adw::Clamp::builder().maximum_size(640).child(&list).build();
        crate::window::set_margins(&list_page, 24, 16);

        let back = icon_button("go-previous-symbolic", "Todos os jogos");
        back.set_halign(gtk::Align::Start);
        let game_page = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .build();
        game_page.append(&back);
        view.root.set_vexpand(true);
        game_page.append(&view.root);
        crate::window::set_margins(&game_page, 12, 16);

        // No animation: the page that goes away pauses its game at once.
        let root = gtk::Stack::builder().vexpand(true).build();
        root.add_named(&list_page, Some(LIST));
        root.add_named(&game_page, Some(GAME));
        let panel = Rc::new(Self { root, view });
        let weak = Rc::downgrade(&panel);
        back.connect_clicked(move |_| {
            if let Some(panel) = weak.upgrade() {
                panel.root.set_visible_child_name(LIST);
            }
        });
        let weak = Rc::downgrade(&panel);
        list.connect_map(move |list| {
            list.remove_all();
            list.append(&game_row(weak.clone()));
        });
        panel
    }

    /// Shows the run that was left, if there is one, or else the list.
    /// `playing`: it was running until now, and goes straight on.
    pub(crate) fn open(&self, playing: bool) {
        if !under_way() {
            self.root.set_visible_child_name(LIST);
            return;
        }
        self.root.set_visible_child_name(GAME);
        self.view.focus();
        if playing {
            self.view.go();
        }
    }

    pub(crate) fn pause(&self) {
        self.view.pause();
    }

    fn play(&self) {
        self.root.set_visible_child_name(GAME);
        self.view.focus();
        self.view.go();
    }
}

/// "Eco de Brasas" in the list: its record, badges and "Jogar".
fn game_row(panel: std::rc::Weak<GamesPanel>) -> gtk::ListBoxRow {
    let content = gtk::Box::builder().spacing(16).build();
    crate::window::set_margins(&content, 14, 16);
    let texts = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .valign(gtk::Align::Center)
        .hexpand(true)
        .spacing(4)
        .build();
    texts.append(&label("Eco de Brasas", &["title-4"]));
    texts.append(&label(&record_text(), &["harmony-muted"]));
    let badges = badges(40);
    badges.set_margin_top(4);
    badges.set_halign(gtk::Align::Start);
    texts.append(&badges);
    content.append(&texts);
    let play = text_button(if under_way() { "Continuar" } else { "Jogar" }, true);
    play.set_valign(gtk::Align::Center);
    play.connect_clicked(move |_| {
        if let Some(panel) = panel.upgrade() {
            panel.play();
        }
    });
    content.append(&play);
    gtk::ListBoxRow::builder()
        .child(&content)
        .activatable(false)
        .focusable(false)
        .build()
}

fn record_text() -> String {
    let record = records::echo();
    if record.points == 0 {
        "Repita a sequência de luzes".to_owned()
    } else {
        format!(
            "Recorde: {} pontos · {}",
            thousands(record.points),
            count_notes(record.notes as usize)
        )
    }
}

/// The game's three badges, earned or not.
fn badges(size: i32) -> gtk::Box {
    let row = gtk::Box::builder().spacing(8).build();
    for (badge, earned) in Badge::ALL.into_iter().zip(records::echo().badges) {
        row.append(&BadgeView::new(badge, earned, size));
    }
    row
}

/// The games' line on the home page, with the badges; opens their page.
pub(crate) fn home_entry(nav: &adw::NavigationView) -> gtk::ListBox {
    let content = gtk::Box::builder().spacing(16).build();
    crate::window::set_margins(&content, 10, 16);
    let row = gtk::ListBoxRow::builder().child(&content).build();
    row.update_property(&[gtk::accessible::Property::Label("Jogos rápidos")]);
    row.connect_map(move |_| {
        while let Some(child) = content.first_child() {
            content.remove(&child);
        }
        let icon = gtk::Image::from_icon_name(ICON);
        icon.set_pixel_size(24);
        content.append(&icon);
        let texts = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .spacing(2)
            .build();
        texts.append(&label("Jogos rápidos", &["title-4"]));
        texts.append(&label(
            if under_way() {
                "Você tem uma partida pausada"
            } else {
                "Para jogar sozinho, quando quiser"
            },
            &["harmony-muted"],
        ));
        content.append(&texts);
        content.append(&badges(32));
        let next = gtk::Image::from_icon_name("go-next-symbolic");
        next.add_css_class("harmony-muted");
        content.append(&next);
    });
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    list.append(&row);
    let nav = nav.clone();
    list.connect_row_activated(move |_, _| nav.push(&page()));
    list
}

fn page() -> adw::NavigationPage {
    let panel = GamesPanel::new();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&panel.root));
    let page = adw::NavigationPage::builder()
        .title("Jogos rápidos")
        .child(&toolbar)
        .build();
    // The page keeps the panel: its own widgets only hold it weakly.
    page.connect_shown(move |_| panel.open(false));
    page
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_numbers_stay_in_range_and_reach_everything() {
        let mut rng = Rng::new(42);
        let mut seen = [false; 4];
        for _ in 0..200 {
            seen[rng.below(4) as usize] = true;
            assert!((0.0..1.0).contains(&rng.unit()));
        }
        assert_eq!(seen, [true; 4]);
        assert_eq!(rng.below(0), 0);
    }
}
