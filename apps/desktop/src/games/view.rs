//! A quick game on a page: its board, the score, and one or two lines that
//! say what to do. What every game needs is here: starting, pausing when
//! nobody looks, the keys, the summary with the badges won. There is one run
//! of each game for the whole app, so it can start while a room opens and go
//! on later from the games button; each place that shows it has a view of
//! its own.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};

use super::Game;
use super::badge::{Badge, BadgeView};
use crate::widgets::{label, paragraph, text_button};

/// The longest step in time: after a hiccup the game goes on from where it
/// was, it does not skip ahead.
const LONGEST_FRAME: f32 = 0.1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ready,
    Running,
    Paused,
    Over,
}

/// What the page says around the board.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Texts {
    pub score: String,
    pub title: String,
    pub detail: String,
}

/// What a run won so far, for the summary at the end.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct News {
    /// More points than ever.
    pub record: bool,
    pub badges: Vec<Badge>,
}

impl News {
    pub fn add(&mut self, more: News) {
        self.record |= more.record;
        self.badges.extend(more.badges);
    }
}

/// The app's run of one game, whichever view shows it.
pub trait Play {
    /// A new widget that draws the run.
    fn board(&self) -> gtk::Widget;
    /// Something of its own beside the score, while a run is on.
    fn beside_score(&self) -> Option<gtk::Widget> {
        None
    }
    fn status(&self) -> Status;
    fn texts(&self) -> Texts;
    fn news(&self) -> News;
    /// Starts a run, or goes on with the paused one. Does nothing while one
    /// is running, or if the last one ended only just now.
    fn go(&self);
    /// Stops to go on later, and keeps what was reached.
    fn pause(&self);
    /// No view shows it any more: no need to keep the sound open.
    fn rest(&self);
    /// Time passes; `false` once a run that ended has settled.
    fn advance(&self, seconds: f32) -> bool;
    /// Whether the key is one of the game's.
    fn key(&self, key: gdk::Key, pressed: bool) -> bool;
    /// A click on a board this big, with the game running.
    fn click(&self, _at: (f64, f64), _size: (i32, i32)) {}
}

pub struct GameView {
    pub root: gtk::Box,
    game: Game,
    play: Rc<dyn Play>,
    board: gtk::Widget,
    score: gtk::Label,
    beside_score: Option<gtk::Widget>,
    title: gtk::Label,
    detail: gtk::Label,
    badges: gtk::Box,
    again: gtk::Button,
    shown: RefCell<Option<Texts>>,
    tick: RefCell<Option<gtk::TickCallbackId>>,
    last_frame: Cell<Option<i64>>,
    /// Keys that are down: a held key repeats, and is only one press.
    held: RefCell<Vec<u32>>,
    /// The page went away with the game running.
    interrupted: Rc<dyn Fn()>,
}

impl GameView {
    pub fn new(game: Game, interrupted: Rc<dyn Fn()>) -> Rc<Self> {
        let play = game.play();
        let board = play.board();
        board.set_vexpand(true);
        let centered = |label: gtk::Label| {
            label.set_justify(gtk::Justification::Center);
            label.set_xalign(0.5);
            label
        };
        let score = centered(label("", &["harmony-muted", "harmony-small"]));
        let title = centered(label("", &["heading"]));
        let detail = centered(paragraph("", &["harmony-muted", "harmony-small"]));
        detail.set_max_width_chars(52);
        // Room for two lines: the board must not jump when they change.
        detail.set_yalign(0.0);
        detail.set_height_request(40);
        let badges = gtk::Box::builder()
            .spacing(12)
            .halign(gtk::Align::Center)
            .visible(false)
            .build();
        let again = text_button("De novo", true);
        again.set_halign(gtk::Align::Center);
        again.set_visible(false);
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .build();
        let beside_score = play.beside_score();
        let top = gtk::Box::builder()
            .spacing(10)
            .halign(gtk::Align::Center)
            .build();
        top.append(&score);
        if let Some(widget) = &beside_score {
            top.append(widget);
        }
        root.append(&top);
        root.append(&board);
        root.append(&title);
        root.append(&detail);
        root.append(&badges);
        root.append(&again);

        let view = Rc::new(Self {
            root,
            game,
            play,
            board,
            score,
            beside_score,
            title,
            detail,
            badges,
            again,
            shown: RefCell::default(),
            tick: RefCell::default(),
            last_frame: Cell::default(),
            held: RefCell::default(),
            interrupted,
        });
        view.wire();
        view.refresh();
        view
    }

    /// The widgets hold the view weakly; whoever made it keeps it.
    fn wire(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.again.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() {
                view.go();
            }
        });
        let weak = Rc::downgrade(self);
        self.board.connect_map(move |_| {
            if let Some(view) = weak.upgrade() {
                view.refresh();
            }
        });
        let weak = Rc::downgrade(self);
        self.board.connect_unmap(move |_| {
            if let Some(view) = weak.upgrade()
                && view.pause()
            {
                (view.interrupted)();
            }
        });

        let click = gtk::GestureClick::new();
        let weak = Rc::downgrade(self);
        click.connect_pressed(move |_, _, x, y| {
            if let Some(view) = weak.upgrade() {
                view.board.grab_focus();
                if view.playing() {
                    let size = (view.board.width(), view.board.height());
                    view.play.click((x, y), size);
                    view.refresh();
                } else {
                    view.go();
                }
            }
        });
        self.board.add_controller(click);

        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, code, modifiers| {
            let shortcut = gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK;
            match weak.upgrade() {
                Some(view) if !modifiers.intersects(shortcut) => view.pressed(key, code),
                _ => glib::Propagation::Proceed,
            }
        });
        let weak = Rc::downgrade(self);
        keys.connect_key_released(move |_, key, code, _| {
            if let Some(view) = weak.upgrade() {
                view.held.borrow_mut().retain(|held| *held != code);
                view.play.key(key, false);
            }
        });
        self.board.add_controller(keys);
        // What is let go elsewhere is not heard of here.
        let focus = gtk::EventControllerFocus::new();
        let weak = Rc::downgrade(self);
        focus.connect_leave(move |_| {
            if let Some(view) = weak.upgrade() {
                view.held.take();
            }
        });
        self.board.add_controller(focus);
    }

    fn pressed(self: &Rc<Self>, key: gdk::Key, code: u32) -> glib::Propagation {
        let repeated = self.held.borrow().contains(&code);
        if !repeated {
            self.held.borrow_mut().push(code);
        }
        let start = matches!(key, gdk::Key::space | gdk::Key::Return | gdk::Key::KP_Enter);
        // Never move the focus away, not even when still held as a run ends.
        let arrow = matches!(
            key,
            gdk::Key::Up | gdk::Key::Down | gdk::Key::Left | gdk::Key::Right
        );
        let mut handled = start || arrow;
        if !self.playing() {
            if start && !repeated {
                self.go();
            }
        } else if key == gdk::Key::Escape {
            self.pause();
            handled = true;
        } else if !repeated && self.play.key(key, true) {
            self.refresh();
            handled = true;
        }
        if handled {
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    }

    /// The run moves on in this view.
    pub fn playing(&self) -> bool {
        self.tick.borrow().is_some() && self.play.status() == Status::Running
    }

    pub fn focus(&self) {
        self.board.grab_focus();
    }

    pub fn has_focus(&self) -> bool {
        self.board.has_focus()
    }

    /// Starts a run, or goes on with the one that was left.
    pub fn go(self: &Rc<Self>) {
        self.play.go();
        if self.play.status() != Status::Running {
            return;
        }
        self.game.played();
        self.last_frame.set(None);
        if self.tick.borrow().is_none() {
            let weak = Rc::downgrade(self);
            let id = self.board.add_tick_callback(move |_, clock| {
                weak.upgrade().map_or(glib::ControlFlow::Break, |view| {
                    view.frame(clock.frame_time())
                })
            });
            *self.tick.borrow_mut() = Some(id);
        }
        self.board.grab_focus();
        self.refresh();
    }

    /// Stops here, to go on later; whether a run was really interrupted.
    pub fn pause(&self) -> bool {
        let Some(tick) = self.tick.take() else {
            return false;
        };
        tick.remove();
        let interrupted = self.play.status() == Status::Running;
        self.stop();
        interrupted
    }

    fn stop(&self) {
        self.play.pause();
        self.play.rest();
        self.refresh();
    }

    fn frame(&self, now: i64) -> glib::ControlFlow {
        // Nobody is looking: another window is in front.
        let window = self.board.root().and_downcast::<gtk::Window>();
        let hidden = self.playing() && window.is_some_and(|w| !w.is_active());
        let seconds = self.last_frame.replace(Some(now)).map_or(0.0, |last| {
            ((now - last) as f32 / 1_000_000.0).clamp(0.0, LONGEST_FRAME)
        });
        if hidden || !self.play.advance(seconds) {
            // Not `pause`: it would remove the callback we are in.
            self.tick.take();
            self.stop();
            return glib::ControlFlow::Break;
        }
        self.refresh();
        glib::ControlFlow::Continue
    }

    fn refresh(&self) {
        let texts = self.play.texts();
        if self.shown.borrow().as_ref() != Some(&texts) {
            self.score.set_label(&texts.score);
            self.title.set_label(&texts.title);
            self.detail.set_label(&texts.detail);
            self.board
                .update_property(&[gtk::accessible::Property::Label(&format!(
                    "{}. {}",
                    texts.title, texts.detail
                ))]);
            self.shown.replace(Some(texts));
        }
        let status = self.play.status();
        if let Some(widget) = &self.beside_score {
            widget.set_visible(matches!(status, Status::Running | Status::Paused));
            widget.queue_draw();
        }
        let over = status == Status::Over;
        if over != self.again.is_visible() {
            self.again.set_visible(over);
            self.show_badges(if over {
                self.play.news().badges
            } else {
                Vec::new()
            });
        }
        self.board.queue_draw();
    }

    fn show_badges(&self, badges: Vec<Badge>) {
        while let Some(child) = self.badges.first_child() {
            self.badges.remove(&child);
        }
        self.badges.set_visible(!badges.is_empty());
        for badge in badges {
            let won = gtk::Box::builder().spacing(8).build();
            won.append(&BadgeView::new(badge, true, 56));
            let texts = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .valign(gtk::Align::Center)
                .build();
            texts.append(&label("Insígnia nova", &["harmony-muted", "harmony-small"]));
            texts.append(&label(badge.name(), &["heading"]));
            won.append(&texts);
            self.badges.append(&won);
        }
    }
}

impl Drop for GameView {
    fn drop(&mut self) {
        self.pause();
    }
}

/// 12.340, as numbers are written in pt-BR.
pub fn thousands(n: u32) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push('.');
        }
        out.push(digit);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_numbers_in_portuguese() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1340), "1.340");
        assert_eq!(thousands(1_234_567), "1.234.567");
    }
}
