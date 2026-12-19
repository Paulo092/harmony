//! "Eco de Brasas" as played: its rules, sounds and what it keeps, for the
//! views that show it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};

use super::Game;
use super::echo::{Cue, Echo, Phase};
use super::echo_board::{EchoBoard, slot_at};
use super::records;
use super::tones::EchoTones;
use super::view::{News, Play, Status, Texts, thousands};

/// After a miss: the right note blinks, and a click in a hurry does not
/// start another run yet.
const SETTLE: f32 = 2.2;
const NOT_YET: f32 = 0.7;

pub struct EchoPlay {
    game: Rc<RefCell<Echo>>,
    tones: EchoTones,
    news: RefCell<News>,
    /// The record when this run started.
    to_beat: Cell<u32>,
}

impl EchoPlay {
    pub fn new() -> Self {
        let seed = u64::from(glib::random_int()) << 32 | u64::from(glib::random_int());
        Self {
            game: Rc::new(RefCell::new(Echo::new(seed))),
            tones: EchoTones::default(),
            news: RefCell::default(),
            to_beat: Cell::default(),
        }
    }

    fn hear(&self, cues: Vec<Cue>) {
        for cue in cues {
            self.tones.play(cue);
        }
    }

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
        let notes = u32::try_from(notes).unwrap_or(u32::MAX);
        let news = records::keep(Game::Echo, (points, notes), self.to_beat.get(), over);
        self.news.borrow_mut().add(news);
    }

    fn press(&self, slot: u8) {
        let cues = {
            let mut game = self.game.borrow_mut();
            let pad = game.pad_at(slot);
            game.press(pad)
        };
        if self.game.borrow().phase() == Phase::Over {
            self.keep(true);
        }
        self.hear(cues);
    }
}

impl Play for EchoPlay {
    fn board(&self) -> gtk::Widget {
        let board = EchoBoard::new(self.game.clone());
        board.set_cursor_from_name(Some("pointer"));
        board.upcast()
    }

    fn status(&self) -> Status {
        match self.game.borrow().phase() {
            Phase::Ready => Status::Ready,
            Phase::Paused { .. } => Status::Paused,
            Phase::Over => Status::Over,
            _ => Status::Running,
        }
    }

    fn news(&self) -> News {
        self.news.borrow().clone()
    }

    fn go(&self) {
        let phase = self.game.borrow().phase();
        let cues = match phase {
            Phase::Over if self.game.borrow().phase_time() < NOT_YET => return,
            Phase::Ready | Phase::Over => {
                self.news.take();
                self.to_beat.set(records::of(Game::Echo).points);
                self.game.borrow_mut().start()
            }
            Phase::Paused { .. } => self.game.borrow_mut().resume(),
            _ => return,
        };
        self.tones.open();
        self.hear(cues);
    }

    fn pause(&self) {
        if self.game.borrow().under_way() {
            self.game.borrow_mut().pause();
            self.keep(false);
        }
    }

    fn rest(&self) {
        self.tones.close();
    }

    fn advance(&self, seconds: f32) -> bool {
        let cues = self.game.borrow_mut().advance(seconds);
        self.hear(cues);
        let game = self.game.borrow();
        game.phase() != Phase::Over || game.phase_time() <= SETTLE
    }

    fn key(&self, key: gdk::Key, pressed: bool) -> bool {
        let slot = match key {
            gdk::Key::Up | gdk::Key::KP_Up | gdk::Key::w | gdk::Key::W => 0,
            gdk::Key::Right | gdk::Key::KP_Right | gdk::Key::d | gdk::Key::D => 1,
            gdk::Key::Down | gdk::Key::KP_Down | gdk::Key::s | gdk::Key::S => 2,
            gdk::Key::Left | gdk::Key::KP_Left | gdk::Key::a | gdk::Key::A => 3,
            _ => return false,
        };
        if pressed {
            self.press(slot);
        }
        true
    }

    fn click(&self, (x, y): (f64, f64), (w, h): (i32, i32)) {
        if let Some(slot) = slot_at(x, y, w, h) {
            self.press(slot);
        }
    }

    fn texts(&self) -> Texts {
        let game = self.game.borrow();
        let phase = game.phase();
        let (notes, points) = (game.notes_done(), game.points());
        let score = match phase {
            Phase::Ready | Phase::Over => Game::Echo.record_text().unwrap_or_default(),
            _ => format!(
                "{} · {} pontos · ×{}",
                count_notes(notes),
                thousands(points),
                multiplier(game.half_multiplier())
            ),
        };
        let (at, all) = game.progress();
        let title = match phase {
            Phase::Ready => Game::Echo.name().to_owned(),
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
        let detail = match phase {
            Phase::Ready => {
                "Veja as luzes e repita com as setas ou o mouse. Espaço ou clique começa."
                    .to_owned()
            }
            Phase::Paused { .. } => {
                "Espaço ou clique para continuar. A sequência aparece de novo.".to_owned()
            }
            Phase::Over if self.news.borrow().record => "Novo recorde!".to_owned(),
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
        Texts {
            score,
            title,
            detail,
        }
    }
}

pub fn count_notes(notes: usize) -> String {
    match notes {
        1 => "1 nota".to_owned(),
        n => format!("{n} notas"),
    }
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
    fn writes_the_score() {
        assert_eq!(multiplier(2), "1");
        assert_eq!(multiplier(3), "1,5");
        assert_eq!(count_notes(1), "1 nota");
        assert_eq!(count_notes(0), "0 notas");
    }
}
