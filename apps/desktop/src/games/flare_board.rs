//! The field of "Hyperflare": coloured rocks with flat faces and the ship
//! Vex flies, seen from above, loose on the page with no frame or background
//! of their own. Only draws; the state is the caller's [`Flare`].

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{glib, graphene, gsk, pango};

use super::Rng;
use super::draw::{alpha, circle, fill, octagon, polygon, ship, star};
use super::flare::{Flare, HEIGHT, Kind, LIVES, Mote, Phase, Rock, SHIP_R, Ship, WIDTH};
use crate::widgets::mix;

/// The rocks' sides away from the light tend to this.
const SHADE: u32 = 0x10182c;
const INK: u32 = 0xececef;
const EYE: u32 = 0xffe066;
const FIELD: u32 = 0x14213d;
const GLOW: u32 = 0x9cc7ff;
/// Plain rocks come in a few colours, none of them another kind's.
const ROCKS: [u32; 4] = [0x8b7be0, 0x3fa7a3, 0x5b87d6, 0xc46a9a];
const METAL: u32 = 0x9aa3b5;
const COMET: u32 = 0x8fe3ff;
const BOMB: u32 = 0xff6a3d;
/// The ship's drawing is 48 wide; in the field, this much of it.
const SHIP_SCALE: f32 = 0.5;
/// Pixels for each ship beside the score.
const LIFE: i32 = 18;
/// Biggest on screen, in pixels per unit.
const MOST: f32 = 2.2;
/// How far from its edges the field fades, and from where the edge glows as
/// the ship gets near.
const FADE: f32 = 18.0;
const NEAR: f32 = 46.0;
/// Seconds that "Onda 4" stays over the field.
const BANNER: f32 = 1.8;

fn color(kind: Kind, seed: u32) -> u32 {
    match kind {
        Kind::Rock => ROCKS[(seed % 4) as usize],
        Kind::Metal => METAL,
        Kind::Comet => COMET,
        Kind::Bomb => BOMB,
    }
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct FlareLives {
        pub game: RefCell<Option<Rc<RefCell<Flare>>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for FlareLives {
        const NAME: &'static str = "HarmonyFlareLives";
        type Type = super::FlareLives;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for FlareLives {}

    impl WidgetImpl for FlareLives {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let size = match orientation {
                gtk::Orientation::Horizontal => LIFE * LIVES as i32,
                _ => LIFE,
            };
            (size, size, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let lives = self
                .game
                .borrow()
                .as_ref()
                .map_or(0, |g| g.borrow().lives());
            let life = LIFE as f32;
            for i in 0..LIVES {
                snapshot.save();
                snapshot.translate(&graphene::Point::new(
                    life * (i as f32 + 0.5),
                    self.obj().height() as f32 / 2.0 + 1.5,
                ));
                snapshot.scale(life / 56.0, life / 56.0);
                // The ones lost stay as a shadow: the line does not move.
                snapshot.push_opacity(if i < lives { 1.0 } else { 0.22 });
                ship(snapshot, 0xff7a1a, 0.0);
                snapshot.pop();
                snapshot.restore();
            }
        }
    }

    #[derive(Default)]
    pub struct FlareBoard {
        pub game: RefCell<Option<Rc<RefCell<Flare>>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for FlareBoard {
        const NAME: &'static str = "HarmonyFlareBoard";
        type Type = super::FlareBoard;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for FlareBoard {}

    impl WidgetImpl for FlareBoard {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            match orientation {
                gtk::Orientation::Horizontal => (256, WIDTH as i32, -1, -1),
                _ => (160, HEIGHT as i32, -1, -1),
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            if let Some(game) = self.game.borrow().as_ref() {
                self.obj().draw(snapshot, &game.borrow());
            }
        }
    }
}

glib::wrapper! {
    pub struct FlareBoard(ObjectSubclass<imp::FlareBoard>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

glib::wrapper! {
    /// The ships left, beside the score.
    pub struct FlareLives(ObjectSubclass<imp::FlareLives>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl FlareLives {
    pub fn new(game: Rc<RefCell<Flare>>) -> Self {
        // Only for the eye: the words below say it when one is lost.
        let lives: Self = glib::Object::builder()
            .property("accessible-role", gtk::AccessibleRole::Presentation)
            .build();
        lives.imp().game.replace(Some(game));
        lives.set_valign(gtk::Align::Center);
        lives
    }
}

impl FlareBoard {
    pub fn new(game: Rc<RefCell<Flare>>) -> Self {
        let board: Self = glib::Object::builder()
            .property("accessible-role", gtk::AccessibleRole::Img)
            .property("focusable", true)
            .build();
        board.imp().game.replace(Some(game));
        board
    }

    fn draw(&self, snapshot: &gtk::Snapshot, game: &Flare) {
        let (w, h) = (self.width() as f32, self.height() as f32);
        let scale = (w / WIDTH).min(h / HEIGHT).min(MOST);
        snapshot.save();
        snapshot.translate(&graphene::Point::new(
            (w - WIDTH * scale) / 2.0,
            (h - HEIGHT * scale) / 2.0,
        ));
        snapshot.scale(scale, scale);
        let field = graphene::Rect::new(0.0, 0.0, WIDTH, HEIGHT);
        snapshot.push_clip(&field);
        // Quieter while the words say what is going on.
        snapshot.push_opacity(match game.phase() {
            Phase::Paused | Phase::Over => 0.45,
            Phase::Countdown => 0.65,
            _ => 1.0,
        });

        // Nothing shows where the field ends: what leaves fades away.
        for across in [true, false] {
            snapshot.push_mask(gsk::MaskMode::Alpha);
            append_fade(snapshot, &field, across);
            snapshot.pop();
        }
        for spark in game.sparks() {
            draw_spark(snapshot, spark);
        }
        for rock in game.rocks() {
            around_edges(snapshot, rock.at, 2.4 * rock.radius(), |snapshot| {
                draw_rock(snapshot, rock);
            });
        }
        for shard in game.shards() {
            let piece = star(shard.at, 4.5, 2.0, 3, 120.0 * shard.left);
            fill(snapshot, &piece, BOMB, (shard.left * 4.0).min(1.0));
        }
        for shot in game.shots() {
            draw_shot(snapshot, shot);
        }
        snapshot.pop();
        snapshot.pop();

        // The ship never fades.
        if let Some(ship) = game.ship() {
            draw_edges(snapshot, ship.at);
            around_edges(snapshot, ship.at, 24.0, |snapshot| {
                draw_ship(snapshot, ship, game.phase_time());
            });
        }
        snapshot.pop();
        self.draw_signs(snapshot, game);
        snapshot.pop();
        snapshot.restore();
    }

    /// Over the field: the wave that came, the countdown.
    fn draw_signs(&self, snapshot: &gtk::Snapshot, game: &Flare) {
        if let Some(count) = game.count() {
            self.draw_text(snapshot, &count.to_string(), 64.0, HEIGHT / 2.0, 1.0);
        } else if game.phase() == Phase::Flying && game.wave_time() < BANNER {
            let a = ((BANNER - game.wave_time()) / 0.5).min(1.0);
            let wave = format!("Onda {}", game.wave());
            self.draw_text(snapshot, &wave, 30.0, HEIGHT * 0.26, a);
        }
    }

    fn draw_text(&self, snapshot: &gtk::Snapshot, text: &str, size: f64, y: f32, a: f32) {
        let layout = self.create_pango_layout(Some(text));
        let mut font = pango::FontDescription::new();
        font.set_weight(pango::Weight::Bold);
        font.set_absolute_size(size * f64::from(pango::SCALE));
        layout.set_font_description(Some(&font));
        let (w, h) = layout.pixel_size();
        snapshot.save();
        snapshot.translate(&graphene::Point::new(
            (WIDTH - w as f32) / 2.0,
            y - h as f32 / 2.0,
        ));
        snapshot.append_layout(&layout, &alpha(INK, a));
        snapshot.restore();
    }
}

/// Draws around `at`, and again on the other side of every edge it crosses.
fn around_edges(
    snapshot: &gtk::Snapshot,
    (x, y): (f32, f32),
    reach: f32,
    draw: impl Fn(&gtk::Snapshot),
) {
    let copies = |v: f32, all: f32| {
        let other = if v < reach {
            Some(v + all)
        } else if v > all - reach {
            Some(v - all)
        } else {
            None
        };
        [Some(v), other].into_iter().flatten()
    };
    for x in copies(x, WIDTH) {
        for y in copies(y, HEIGHT) {
            snapshot.save();
            snapshot.translate(&graphene::Point::new(x, y));
            draw(snapshot);
            snapshot.restore();
        }
    }
}

/// Opaque in the middle and clear at both ends, `across` or down the field.
fn append_fade(snapshot: &gtk::Snapshot, field: &graphene::Rect, across: bool) {
    let (length, end) = if across {
        (WIDTH, graphene::Point::new(WIDTH, 0.0))
    } else {
        (HEIGHT, graphene::Point::new(0.0, HEIGHT))
    };
    let edge = FADE / length;
    snapshot.append_linear_gradient(
        field,
        &graphene::Point::new(0.0, 0.0),
        &end,
        &[
            gsk::ColorStop::new(0.0, alpha(0xffffff, 0.0)),
            gsk::ColorStop::new(edge, alpha(0xffffff, 1.0)),
            gsk::ColorStop::new(1.0 - edge, alpha(0xffffff, 1.0)),
            gsk::ColorStop::new(1.0, alpha(0xffffff, 0.0)),
        ],
    );
}

/// A faint light on the edge the ship gets near, where it will cross.
fn draw_edges(snapshot: &gtk::Snapshot, (x, y): (f32, f32)) {
    const HALF: f32 = 52.0;
    let light = |distance: f32, across: bool, at: f32| {
        let a = 1.0 - distance / NEAR;
        if a <= 0.0 {
            return;
        }
        for (thick, strength) in [(9.0, 0.10), (2.5, 0.55)] {
            let (strip, from, to) = if across {
                (
                    graphene::Rect::new(x - HALF, at - thick / 2.0, 2.0 * HALF, thick),
                    graphene::Point::new(x - HALF, 0.0),
                    graphene::Point::new(x + HALF, 0.0),
                )
            } else {
                (
                    graphene::Rect::new(at - thick / 2.0, y - HALF, thick, 2.0 * HALF),
                    graphene::Point::new(0.0, y - HALF),
                    graphene::Point::new(0.0, y + HALF),
                )
            };
            snapshot.append_linear_gradient(
                &strip,
                &from,
                &to,
                &[
                    gsk::ColorStop::new(0.0, alpha(GLOW, 0.0)),
                    gsk::ColorStop::new(0.5, alpha(GLOW, a * strength)),
                    gsk::ColorStop::new(1.0, alpha(GLOW, 0.0)),
                ],
            );
        }
    };
    light(x, false, 0.0);
    light(WIDTH - x, false, WIDTH);
    light(y, true, 0.0);
    light(HEIGHT - y, true, HEIGHT);
}

/// The corners of a rock, uneven but always the same for the same seed.
fn corners(rock: &Rock) -> Vec<(f32, f32)> {
    let mut rng = Rng::new(u64::from(rock.seed));
    let (count, uneven) = match rock.kind {
        Kind::Rock => (8, 0.26),
        Kind::Metal => (6, 0.0),
        Kind::Comet => (6, 0.12),
        Kind::Bomb => (14, 0.0),
    };
    (0..count)
        .map(|i| {
            let turn = (i as f32 + 0.5 * uneven * rng.unit()) / count as f32;
            let (sin, cos) = (turn * std::f32::consts::TAU).sin_cos();
            let mut r = rock.radius() * (1.04 - uneven * rng.unit());
            if rock.kind == Kind::Bomb && i % 2 == 1 {
                r *= 0.78;
            }
            (cos * r, sin * r)
        })
        .collect()
}

fn draw_rock(snapshot: &gtk::Snapshot, rock: &Rock) {
    let color = color(rock.kind, rock.seed);
    let r = rock.radius();
    if rock.kind == Kind::Comet {
        // Its tail, away from where it goes.
        snapshot.save();
        let heading = rock.speed.1.atan2(rock.speed.0).to_degrees();
        snapshot.rotate(heading);
        for (length, width, a) in [(2.4, 0.95, 0.22), (1.7, 0.6, 0.35)] {
            let tail = polygon(&[(0.0, -width * r), (-length * r, 0.0), (0.0, width * r)]);
            fill(snapshot, &tail, color, a);
        }
        snapshot.restore();
    }
    snapshot.save();
    snapshot.rotate(rock.angle.to_degrees());
    let corners = corners(rock);
    fill(snapshot, &polygon(&corners), mix(color, SHADE, 0.30), 1.0);
    // Two flat faces, one in the light and one between.
    let half = corners.len() / 2;
    let inner = (corners[1].0 * 0.16, corners[1].1 * 0.16);
    let face = |from: usize, to: usize| {
        let mut face = vec![inner];
        face.extend_from_slice(&corners[from..=to]);
        polygon(&face)
    };
    fill(snapshot, &face(0, half), color, 1.0);
    fill(
        snapshot,
        &face(0, half / 2),
        mix(color, 0xffffff, 0.22),
        1.0,
    );
    match rock.kind {
        Kind::Rock => {}
        Kind::Metal => {
            // A plate, gone with the first shot.
            let plate = |r: f32| octagon((0.0, 0.0), r, 22.5);
            if rock.hits > 1 {
                fill(snapshot, &plate(r * 0.62), 0xd5dbe6, 1.0);
                fill(snapshot, &plate(r * 0.44), METAL, 1.0);
            } else {
                let crack = polygon(&[
                    (-0.62 * r, -0.2 * r),
                    (-0.1 * r, 0.12 * r),
                    (0.2 * r, -0.16 * r),
                    (0.6 * r, 0.3 * r),
                    (0.16 * r, 0.06 * r),
                    (-0.1 * r, 0.34 * r),
                ]);
                fill(snapshot, &crack, SHADE, 0.8);
            }
        }
        Kind::Comet => fill(snapshot, &circle((0.0, 0.0), r * 0.42), 0xffffff, 1.0),
        Kind::Bomb => {
            fill(
                snapshot,
                &star((0.0, 0.0), r * 0.62, r * 0.3, 7, 0.0),
                0xffd23f,
                1.0,
            );
            fill(snapshot, &circle((0.0, 0.0), r * 0.2), 0xfff3c4, 1.0);
        }
    }
    snapshot.restore();
}

fn draw_shot(snapshot: &gtk::Snapshot, shot: &Mote) {
    snapshot.save();
    snapshot.translate(&graphene::Point::new(shot.at.0, shot.at.1));
    snapshot.rotate(shot.speed.0.atan2(-shot.speed.1).to_degrees());
    let a = (shot.left * 8.0).min(1.0);
    let ember = |w: f32, h: f32| polygon(&[(0.0, -h), (w, 0.0), (0.0, h * 1.3), (-w, 0.0)]);
    fill(snapshot, &ember(2.6, 5.0), 0xff7a1a, a);
    fill(snapshot, &ember(1.3, 2.8), 0xffe066, a);
    snapshot.restore();
}

fn draw_spark(snapshot: &gtk::Snapshot, spark: &Mote) {
    let color = spark
        .from
        .map_or(INK, |(kind, seed)| mix(color(kind, seed), 0xffffff, 0.2));
    let side = 1.2 + 2.6 * spark.left;
    snapshot.append_color(
        &alpha(color, (spark.left * 3.0).min(0.9)),
        &graphene::Rect::new(spark.at.0 - side / 2.0, spark.at.1 - side / 2.0, side, side),
    );
}

fn draw_ship(snapshot: &gtk::Snapshot, at: &Ship, time: f32) {
    if at.shield > 0.0 {
        // Steady, and it goes away little by little: nothing blinks.
        let a = (at.shield / 0.6).min(1.0);
        let shield = circle((0.0, 0.0), 2.6 * SHIP_R);
        fill(snapshot, &shield, 0x60a5fa, 0.14 * a);
        snapshot.append_stroke(&shield, &gsk::Stroke::new(1.4), &alpha(GLOW, 0.8 * a));
    }
    snapshot.save();
    snapshot.rotate(at.angle.to_degrees());
    snapshot.scale(SHIP_SCALE, SHIP_SCALE);
    let flame = if at.thrusting {
        0.85 + 0.15 * (time * 31.0).sin()
    } else {
        0.0
    };
    ship(snapshot, 0xff7a1a, flame);
    // Vex at the helm: the eyes, as a sticker on the hull.
    let visor = polygon(&[
        (-7.0, -13.0),
        (7.0, -13.0),
        (12.5, -6.0),
        (11.0, 2.0),
        (-11.0, 2.0),
        (-12.5, -6.0),
    ]);
    fill(snapshot, &visor, FIELD, 1.0);
    for x in [-5.4, 5.4] {
        fill(snapshot, &circle((x, -5.4), 4.3), EYE, 1.0);
        fill(snapshot, &circle((x, -6.2), 2.0), 0xffffff, 1.0);
    }
    snapshot.restore();
}
