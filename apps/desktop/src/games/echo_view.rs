//! "Eco de Brasas" on a page: the piece, the score and one or two lines that
//! say what to do. There is one run for the whole app, so it can start while
//! a room opens and go on later from the games button; each place that shows
//! it has a view of its own.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};

use super::badge::BadgeView;
use super::echo::{Cue, Echo, Phase};
use super::echo_board::{EchoBoard, slot_at};
use super::records::{self, News};
use super::tones::Tones;
use crate::widgets::{label, paragraph, text_button};

/// After a miss: the right note blinks, and a click in a hurry does not
/// start another run yet.
const SETTLE: f32 = 2.2;
const NOT_YET: f32 = 0.7;
/// The longest step in time: after a hiccup the game goes on from where it
/// was, it does not skip notes.
const LONGEST_FRAME: f32 = 0.1;

struct Run {
    game: Rc<RefCell<Echo>>,
    tones: Tones,
    /// What this run won so far, for the summary at the end.
    news: RefCell<News>,
}

thread_local! {
    static RUN: Rc<Run> = Rc::new(Run {
        game: Rc::new(RefCell::new(Echo::new(
            u64::from(glib::random_int()) << 32 | u64::from(glib::random_int()),
        ))),
        tones: Tones::default(),
        news: RefCell::default(),
    });
}

fn run() -> Rc<Run> {
    RUN.with(Rc::clone)
}

/// A run was started and is waiting to go on.
pub fn under_way() -> bool {
    run().game.borrow().under_way()
}

impl Run {
    /// Writes down what the run reached so far.
    fn keep(&self, over: bool) {
        let (points, notes) = {
            let game = self.game.borrow();
            let points = if over {
                game.points()
            } else {
                game.banked_points()
            };
            (points, game.notes_done())
        };
        let news = records::keep_echo(points, notes, over);
        let mut all = self.news.borrow_mut();
        all.record |= news.record;
        all.badges.extend(news.badges);
    }
}

pub struct EchoView {
    pub root: gtk::Box,
    board: EchoBoard,
    score: gtk::Label,
    title: gtk::Label,
    detail: gtk::Label,
    badges: gtk::Box,
    again: gtk::Button,
    run: Rc<Run>,
    tick: RefCell<Option<gtk::TickCallbackId>>,
    last_frame: Cell<Option<i64>>,
    /// The page went away with the game running.
    interrupted: Box<dyn Fn()>,
}

impl EchoView {
    pub fn new(interrupted: impl Fn() + 'static) -> Rc<Self> {
        let run = run();
        let board = EchoBoard::new(run.game.clone());
        board.set_vexpand(true);
        board.set_cursor_from_name(Some("pointer"));
        let centered = |label: gtk::Label| {
            label.set_justify(gtk::Justification::Center);
            label.set_xalign(0.5);
            label
        };
        let score = centered(label("", &["harmony-muted", "harmony-small"]));
        let title = centered(label("", &["heading"]));
        let detail = centered(paragraph("", &["harmony-muted", "harmony-small"]));
        detail.set_max_width_chars(52);
        // Room for two modifiers: the piece must not jump when they change.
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
        root.append(&score);
        root.append(&board);
        root.append(&title);
        root.append(&detail);
        root.append(&badges);
        root.append(&again);

        let view = Rc::new(Self {
            root,
            board,
            score,
            title,
            detail,
            badges,
            again,
            run,
            tick: RefCell::default(),
            last_frame: Cell::default(),
            interrupted: Box::new(interrupted),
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
                    let (w, h) = (view.board.width(), view.board.height());
                    if let Some(slot) = slot_at(x, y, w, h) {
                        view.press(slot);
                    }
                } else {
                    view.go();
                }
            }
        });
        self.board.add_controller(click);

        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            let shortcut = gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK;
            match weak.upgrade() {
                Some(view) if !modifiers.intersects(shortcut) => view.key(key),
                _ => glib::Propagation::Proceed,
            }
        });
        self.board.add_controller(keys);
    }

    fn key(self: &Rc<Self>, key: gdk::Key) -> glib::Propagation {
        let slot = match key {
            gdk::Key::Up | gdk::Key::KP_Up | gdk::Key::w | gdk::Key::W => Some(0),
            gdk::Key::Right | gdk::Key::KP_Right | gdk::Key::d | gdk::Key::D => Some(1),
            gdk::Key::Down | gdk::Key::KP_Down | gdk::Key::s | gdk::Key::S => Some(2),
            gdk::Key::Left | gdk::Key::KP_Left | gdk::Key::a | gdk::Key::A => Some(3),
            _ => None,
        };
        match (slot, key) {
            (Some(slot), _) if self.playing() => self.press(slot),
            (None, gdk::Key::space | gdk::Key::Return | gdk::Key::KP_Enter) => {
                if !self.playing() {
                    self.go();
                }
            }
            (None, gdk::Key::Escape) if self.playing() => {
                self.pause();
            }
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    }

    /// The run moves on in this view.
    pub fn playing(&self) -> bool {
        self.tick.borrow().is_some() && self.run.game.borrow().under_way()
    }

    pub fn focus(&self) {
        self.board.grab_focus();
    }

    pub fn has_focus(&self) -> bool {
        self.board.has_focus()
    }

    /// Starts a run, or goes on with the one that was left.
    pub fn go(self: &Rc<Self>) {
        let phase = self.run.game.borrow().phase();
        let cues = match phase {
            Phase::Over if self.run.game.borrow().phase_time() < NOT_YET => return,
            Phase::Ready | Phase::Over => {
                self.run.news.take();
                self.run.game.borrow_mut().start()
            }
            Phase::Paused { .. } => self.run.game.borrow_mut().resume(),
            // Running already, here or (for one frame) in another view.
            _ => return,
        };
        self.run.tones.open();
        self.hear(cues);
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
        self.run.tones.close();
        let interrupted = self.run.game.borrow().under_way();
        if interrupted {
            self.run.game.borrow_mut().pause();
            self.run.keep(false);
        }
        self.refresh();
        interrupted
    }

    fn press(&self, slot: u8) {
        let cues = {
            let mut game = self.run.game.borrow_mut();
            let pad = game.pad_at(slot);
            game.press(pad)
        };
        if self.run.game.borrow().phase() == Phase::Over {
            self.run.keep(true);
        }
        self.hear(cues);
        self.refresh();
    }

    fn hear(&self, cues: Vec<Cue>) {
        for cue in cues {
            self.run.tones.play(cue);
        }
    }

    fn frame(&self, now: i64) -> glib::ControlFlow {
        // Nobody is looking: another window is in front.
        let window = self.board.root().and_downcast::<gtk::Window>();
        if self.playing() && window.is_some_and(|w| !w.is_active()) {
            // Not from inside the callback that `pause` removes.
            self.tick.take();
            self.run.tones.close();
            self.run.game.borrow_mut().pause();
            self.run.keep(false);
            self.refresh();
            return glib::ControlFlow::Break;
        }
        let seconds = self.last_frame.replace(Some(now)).map_or(0.0, |last| {
            ((now - last) as f32 / 1_000_000.0).clamp(0.0, LONGEST_FRAME)
        });
        let cues = self.run.game.borrow_mut().advance(seconds);
        self.hear(cues);
        let over = {
            let game = self.run.game.borrow();
            game.phase() == Phase::Over && game.phase_time() > SETTLE
        };
        if over {
            self.tick.take();
            self.run.tones.close();
            self.refresh();
            return glib::ControlFlow::Break;
        }
        self.refresh();
        glib::ControlFlow::Continue
    }

    fn refresh(&self) {
        let game = self.run.game.borrow();
        let phase = game.phase();
        let record = records::echo();
        let (notes, points) = (game.notes_done(), game.points());

        self.score.set_label(&match phase {
            Phase::Ready | Phase::Over if record.points > 0 => format!(
                "Recorde: {} pontos · {}",
                thousands(record.points),
                count_notes(record.notes as usize)
            ),
            Phase::Ready | Phase::Over => "Ainda sem recorde".to_owned(),
            _ => format!(
                "{} · {} pontos · ×{}",
                count_notes(notes),
                thousands(points),
                multiplier(game.half_multiplier())
            ),
        });

        let (at, all) = game.progress();
        let title = match phase {
            Phase::Ready => "Eco de Brasas".to_owned(),
            Phase::Announce if game.modifiers().len() > 1 => "Dois modificadores!".to_owned(),
            Phase::Announce => "Modificador novo!".to_owned(),
            Phase::Show | Phase::Turn => "Observe".to_owned(),
            Phase::Repeat => format!("Sua vez: {at} de {all}"),
            Phase::Cheer => "Isso!".to_owned(),
            Phase::Paused { .. } => "Jogo pausado".to_owned(),
            Phase::Over => format!(
                "Fim de jogo: {}, {} pontos",
                count_notes(notes),
                thousands(points)
            ),
        };
        self.title.set_label(&title);

        let detail = match phase {
            Phase::Ready => {
                "Veja as luzes e repita com as setas ou o mouse. Espaço ou clique começa."
                    .to_owned()
            }
            Phase::Paused { .. } => {
                "Espaço ou clique para continuar. A sequência aparece de novo.".to_owned()
            }
            Phase::Over if self.run.news.borrow().record => "Novo recorde!".to_owned(),
            Phase::Over => "O setor que piscou era o certo.".to_owned(),
            _ if game.modifiers().is_empty() => {
                "Repita na mesma ordem, com as setas ou o mouse. Esc pausa.".to_owned()
            }
            _ => {
                let lines: Vec<_> = game
                    .modifiers()
                    .iter()
                    .map(|m| format!("{}: {}", m.name(), m.explanation()))
                    .collect();
                lines.join("\n")
            }
        };
        self.detail.set_label(&detail);
        drop(game);

        let over = phase == Phase::Over;
        if over != self.again.is_visible() {
            self.again.set_visible(over);
            while let Some(child) = self.badges.first_child() {
                self.badges.remove(&child);
            }
            let news = self.run.news.borrow();
            for badge in news.badges.iter().filter(|_| over) {
                let won = gtk::Box::builder().spacing(8).build();
                won.append(&BadgeView::new(*badge, true, 56));
                let texts = gtk::Box::builder()
                    .orientation(gtk::Orientation::Vertical)
                    .valign(gtk::Align::Center)
                    .build();
                texts.append(&label("Insígnia nova", &["harmony-muted", "harmony-small"]));
                texts.append(&label(badge.name(), &["heading"]));
                won.append(&texts);
                self.badges.append(&won);
            }
            self.badges.set_visible(over && !news.badges.is_empty());
        }
        self.board
            .update_property(&[gtk::accessible::Property::Label(&format!(
                "{title}. {detail}"
            ))]);
        self.board.queue_draw();
    }
}

impl Drop for EchoView {
    fn drop(&mut self) {
        self.pause();
    }
}

pub fn count_notes(notes: usize) -> String {
    match notes {
        1 => "1 nota".to_owned(),
        n => format!("{n} notas"),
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

/// Halves as "1,5".
fn multiplier(halves: u32) -> String {
    let whole = halves / 2;
    if halves.is_multiple_of(2) {
        whole.to_string()
    } else {
        format!("{whole},5")
    }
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
        assert_eq!(multiplier(2), "1");
        assert_eq!(multiplier(3), "1,5");
        assert_eq!(count_notes(1), "1 nota");
        assert_eq!(count_notes(0), "0 notas");
    }
}
