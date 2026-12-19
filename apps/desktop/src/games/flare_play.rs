//! "Hyperflare" as played: its rules, sounds and what it keeps, for the
//! views that show it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};

use super::Game;
use super::flare::{Cue, Flare, Phase};
use super::flare_board::{FlareBoard, FlareLives};
use super::records;
use super::tones::FlareTones;
use super::view::{News, Play, Status, Texts, thousands};

/// After the last life: the rocks drift on for a moment, and the space bar,
/// which was shooting until now, does not start another run yet.
const SETTLE: f32 = 2.2;
const NOT_YET: f32 = 1.0;

pub struct FlarePlay {
    game: Rc<RefCell<Flare>>,
    tones: FlareTones,
    news: RefCell<News>,
    /// The record when this run started.
    to_beat: Cell<u32>,
}

impl FlarePlay {
    pub fn new() -> Self {
        let seed = u64::from(glib::random_int()) << 32 | u64::from(glib::random_int());
        Self {
            game: Rc::new(RefCell::new(Flare::new(seed))),
            tones: FlareTones::default(),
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
        let (points, wave) = {
            let game = self.game.borrow();
            (game.points(), game.wave())
        };
        let news = records::keep(Game::Flare, (points, wave), self.to_beat.get(), over);
        self.news.borrow_mut().add(news);
    }
}

impl Play for FlarePlay {
    fn board(&self) -> gtk::Widget {
        FlareBoard::new(self.game.clone()).upcast()
    }

    fn beside_score(&self) -> Option<gtk::Widget> {
        Some(FlareLives::new(self.game.clone()).upcast())
    }

    fn status(&self) -> Status {
        match self.game.borrow().phase() {
            Phase::Ready => Status::Ready,
            Phase::Countdown | Phase::Flying => Status::Running,
            Phase::Paused => Status::Paused,
            Phase::Over => Status::Over,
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
                self.to_beat.set(records::of(Game::Flare).points);
                self.game.borrow_mut().start()
            }
            Phase::Paused => self.game.borrow_mut().resume(),
            Phase::Countdown | Phase::Flying => return,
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
        let before = self.game.borrow().phase();
        let cues = self.game.borrow_mut().advance(seconds);
        self.hear(cues);
        let (phase, time) = {
            let game = self.game.borrow();
            (game.phase(), game.phase_time())
        };
        if phase == Phase::Over && before != Phase::Over {
            self.keep(true);
        }
        phase != Phase::Over || time <= SETTLE
    }

    fn key(&self, key: gdk::Key, pressed: bool) -> bool {
        let mut game = self.game.borrow_mut();
        match key {
            gdk::Key::Left | gdk::Key::KP_Left | gdk::Key::a | gdk::Key::A => {
                game.controls.left = pressed;
            }
            gdk::Key::Right | gdk::Key::KP_Right | gdk::Key::d | gdk::Key::D => {
                game.controls.right = pressed;
            }
            gdk::Key::Up | gdk::Key::KP_Up | gdk::Key::w | gdk::Key::W => {
                game.controls.thrust = pressed;
            }
            gdk::Key::space => {
                game.controls.fire = pressed;
                if pressed {
                    game.pull_trigger();
                }
            }
            _ => return false,
        }
        true
    }

    fn texts(&self) -> Texts {
        let game = self.game.borrow();
        let phase = game.phase();
        let (wave, points, lives) = (game.wave(), game.points(), game.lives());
        let score = match phase {
            Phase::Ready | Phase::Over => Game::Flare.record_text().unwrap_or_default(),
            _ => format!("Onda {wave} · {} pontos", thousands(points)),
        };
        let title = match phase {
            Phase::Ready => Game::Flare.name().to_owned(),
            Phase::Countdown => "Prepare-se".to_owned(),
            Phase::Flying if game.ship().is_none() && lives == 1 => {
                "Nave perdida: resta 1".to_owned()
            }
            Phase::Flying if game.ship().is_none() => format!("Nave perdida: restam {lives}"),
            Phase::Flying => format!("Onda {wave}"),
            Phase::Paused => "Jogo pausado".to_owned(),
            Phase::Over => format!("Fim de jogo: onda {wave}, {} pontos", thousands(points)),
        };
        let detail = match phase {
            Phase::Ready => {
                "← → giram a nave, ↑ acelera e Espaço atira. Espaço ou clique começa.".to_owned()
            }
            Phase::Paused => "Espaço ou clique para continuar, com contagem até 3.".to_owned(),
            Phase::Over if self.news.borrow().record => "Novo recorde!".to_owned(),
            Phase::Over => "A próxima corrida volta à onda 1.".to_owned(),
            Phase::Countdown | Phase::Flying => game.novelty().map_or_else(
                || "← → giram a nave, ↑ acelera e Espaço atira. Esc pausa.".to_owned(),
                |kind| kind.news().to_owned(),
            ),
        };
        Texts {
            score,
            title,
            detail,
        }
    }
}
