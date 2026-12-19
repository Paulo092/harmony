//! Quick games, to play alone while a room opens or whenever: "Eco de
//! Brasas" and "Hyperflare". Each keeps its rules (no GTK, with tests) apart
//! from its drawing; what they share with the pages is [`view`]. See "Jogos
//! rápidos" in `docs/contexto.md`.

mod badge;
mod draw;
mod echo;
mod echo_board;
mod echo_play;
mod flare;
mod flare_board;
mod flare_play;
mod icon;
mod records;
mod tones;
mod view;

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::widgets::{icon_button, label, text_button};
use badge::{Badge, BadgeView};
use echo_play::{EchoPlay, count_notes};
use flare_play::FlarePlay;
use icon::GameIcon;
use view::{GameView, Play, Status, thousands};

pub(crate) const ICON: &str = "input-gaming-symbolic";
const LIST: &str = "list";
const GAME: &str = "game";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Game {
    Echo,
    Flare,
}

const GAMES: usize = Game::ALL.len();

thread_local! {
    static ECHO: Rc<EchoPlay> = Rc::new(EchoPlay::new());
    static FLARE: Rc<FlarePlay> = Rc::new(FlarePlay::new());
    /// The game of the last run.
    static LAST: Cell<Game> = const { Cell::new(Game::Echo) };
}

impl Game {
    const ALL: [Self; 2] = [Self::Echo, Self::Flare];

    /// Its part of the records' file.
    fn id(self) -> &'static str {
        match self {
            Self::Echo => "eco-de-brasas",
            Self::Flare => "hyperflare",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Echo => "Eco de Brasas",
            Self::Flare => "Hyperflare",
        }
    }

    fn about(self) -> &'static str {
        match self {
            Self::Echo => "Repita a sequência de luzes",
            Self::Flare => "Limpe os asteroides, onda a onda",
        }
    }

    /// The first run, the mark and the legend.
    fn badges(self) -> [Badge; 3] {
        match self {
            Self::Echo => [Badge::FirstEcho, Badge::EmberMemory, Badge::EternalEcho],
            Self::Flare => [Badge::FirstFlight, Badge::CleanBelt, Badge::Supernova],
        }
    }

    /// How far a run gets to earn the last two.
    fn marks(self) -> (u32, u32) {
        match self {
            Self::Echo => (30, 50),
            Self::Flare => (10, 20),
        }
    }

    /// What "how far" is called in the records' file.
    fn reach_key(self) -> &'static str {
        match self {
            Self::Echo => "notes",
            Self::Flare => "wave",
        }
    }

    /// `None` before the first one.
    fn record_text(self) -> Option<String> {
        let record = records::of(self);
        let points = thousands(record.points);
        (record.points > 0).then(|| match self {
            Self::Echo => format!(
                "Recorde: {points} pontos · {}",
                count_notes(record.reach as usize)
            ),
            Self::Flare => format!("Recorde: onda {} · {points} pontos", record.reach),
        })
    }

    fn play(self) -> Rc<dyn Play> {
        match self {
            Self::Echo => ECHO.with(Rc::clone),
            Self::Flare => FLARE.with(Rc::clone),
        }
    }

    /// A run was started and can go on.
    fn under_way(self) -> bool {
        matches!(self.play().status(), Status::Running | Status::Paused)
    }

    /// It is the last one played, from now on.
    fn played(self) {
        LAST.set(self);
    }
}

/// The run to go on with: the last one played, if it is not over.
fn left_game() -> Option<Game> {
    [LAST.get()]
        .into_iter()
        .chain(Game::ALL)
        .find(|game| game.under_way())
}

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

/// Where one of the games shows at a time.
pub(crate) struct GameSpot {
    pub(crate) root: gtk::Stack,
    views: [Rc<GameView>; GAMES],
    shown: Cell<Game>,
}

impl GameSpot {
    /// With the run that was left, or else a game drawn at random.
    /// `interrupted`: it went away with a game running.
    pub(crate) fn new(interrupted: impl Fn() + 'static) -> Self {
        let interrupted: Rc<dyn Fn()> = Rc::new(interrupted);
        let views = Game::ALL.map(|game| GameView::new(game, interrupted.clone()));
        // As tall as the game that shows, not as the tallest. No animation:
        // the one that goes away pauses at once.
        let root = gtk::Stack::builder().vhomogeneous(false).build();
        for (game, view) in Game::ALL.iter().zip(&views) {
            root.add_named(&view.root, Some(game.id()));
        }
        let drawn = glib::random_int_range(0, GAMES as i32);
        let drawn = Game::ALL[usize::try_from(drawn).unwrap_or(0) % GAMES];
        let spot = Self {
            root,
            views,
            shown: Cell::new(drawn),
        };
        spot.show(left_game().unwrap_or(drawn));
        spot
    }

    fn show(&self, game: Game) {
        self.shown.set(game);
        self.root.set_visible_child_name(game.id());
    }

    /// Changes to the run that was left elsewhere, if there is one.
    pub(crate) fn follow(&self) {
        if let Some(game) = left_game() {
            self.show(game);
        }
    }

    fn view(&self) -> &Rc<GameView> {
        &self.views[self.shown.get() as usize]
    }

    pub(crate) fn playing(&self) -> bool {
        self.view().playing()
    }

    pub(crate) fn focus(&self) {
        self.view().focus();
    }

    pub(crate) fn has_focus(&self) -> bool {
        self.view().has_focus()
    }

    /// Whether a run was really interrupted.
    pub(crate) fn pause(&self) -> bool {
        self.view().pause()
    }
}

/// The list of games and the one being played, for a page or in the chat's
/// place in a room.
pub(crate) struct GamesPanel {
    pub(crate) root: gtk::Stack,
    spot: GameSpot,
}

impl GamesPanel {
    pub(crate) fn new() -> Rc<Self> {
        let spot = GameSpot::new(|| {});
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
        spot.root.set_vexpand(true);
        game_page.append(&spot.root);
        crate::window::set_margins(&game_page, 12, 16);

        // No animation: the page that goes away pauses its game at once.
        let root = gtk::Stack::builder().vexpand(true).build();
        root.add_named(&list_page, Some(LIST));
        root.add_named(&game_page, Some(GAME));
        let panel = Rc::new(Self { root, spot });
        let weak = Rc::downgrade(&panel);
        back.connect_clicked(move |_| {
            if let Some(panel) = weak.upgrade() {
                panel.root.set_visible_child_name(LIST);
            }
        });
        let weak = Rc::downgrade(&panel);
        list.connect_map(move |list| {
            list.remove_all();
            for game in Game::ALL {
                list.append(&game_row(game, weak.clone()));
            }
        });
        panel
    }

    /// Shows the run that was left, if there is one, or else the list.
    /// `playing`: it was running until now, and goes straight on.
    pub(crate) fn open(&self, playing: bool) {
        let Some(game) = left_game() else {
            self.root.set_visible_child_name(LIST);
            return;
        };
        self.open_game(game);
        if playing {
            self.spot.view().go();
        }
    }

    pub(crate) fn pause(&self) {
        self.spot.pause();
    }

    fn open_game(&self, game: Game) {
        self.spot.show(game);
        self.root.set_visible_child_name(GAME);
        self.spot.focus();
    }
}

/// A game in the list: its record, badges and "Jogar".
fn game_row(game: Game, panel: std::rc::Weak<GamesPanel>) -> gtk::ListBoxRow {
    let content = gtk::Box::builder().spacing(16).build();
    crate::window::set_margins(&content, 14, 16);
    content.append(&GameIcon::new(game, 56));
    let texts = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .valign(gtk::Align::Center)
        .hexpand(true)
        .spacing(4)
        .build();
    texts.append(&label(game.name(), &["title-4"]));
    let record = game.record_text();
    let about = record.as_deref().unwrap_or(game.about());
    texts.append(&label(about, &["harmony-muted"]));
    let badges = badges(game, 40);
    badges.set_margin_top(4);
    badges.set_halign(gtk::Align::Start);
    texts.append(&badges);
    content.append(&texts);
    let paused = game.under_way();
    let play = text_button(if paused { "Continuar" } else { "Jogar" }, true);
    play.set_valign(gtk::Align::Center);
    play.connect_clicked(move |_| {
        if let Some(panel) = panel.upgrade() {
            panel.open_game(game);
            panel.spot.view().go();
        }
    });
    content.append(&play);
    gtk::ListBoxRow::builder()
        .child(&content)
        .activatable(false)
        .focusable(false)
        .build()
}

/// The game's three badges, earned or not.
fn badges(game: Game, size: i32) -> gtk::Box {
    let row = gtk::Box::builder().spacing(8).build();
    for (badge, earned) in game.badges().into_iter().zip(records::of(game).badges) {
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
            if left_game().is_some() {
                "Você tem uma partida pausada"
            } else {
                "Para jogar sozinho, quando quiser"
            },
            &["harmony-muted"],
        ));
        content.append(&texts);
        let all = gtk::Box::builder().spacing(12).build();
        for game in Game::ALL {
            all.append(&badges(game, 32));
        }
        content.append(&all);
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
