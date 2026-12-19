//! The piece of "Eco de Brasas": an octagon in four sectors around Vex's
//! eyes. Only draws; the state is the caller's [`Echo`].

use std::cell::RefCell;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{glib, graphene, gsk, pango};

use super::badge::SECTOR_COLORS;
use super::draw::{alpha, octagon, polygon};
use super::echo::{Echo, Light, Modifier, PADS, Pad, Phase};
use crate::widgets::mix;

/// The drawing's own units: a square this wide, centred on its middle.
const BOX: f32 = 240.0;
const OUTER: f32 = 112.0;
/// The hole the sectors leave for the middle, corner to corner like them.
const CORE: f32 = 42.0;
/// The middle itself: the gap around it is as wide as between sectors.
const MIDDLE: f32 = CORE - 1.6;
/// Between sectors.
const GAP: f32 = 3.0;
const FIELD: u32 = 0x14213d;
const DECOY: u32 = 0xb4b6be;
const EYE: u32 = 0xffe066;
const EYE_X: f32 = 14.0;
const EYE_R: f32 = 10.5;

/// Pixels per unit of the drawing: it grows with the room there is, up to a
/// size that still looks like a toy and not like a wall.
fn scale_for(width: i32, height: i32) -> f32 {
    (width.min(height) as f32 / BOX).min(1.6)
}

/// Which slot of the piece (clockwise from the top) is at `(x, y)` of a
/// board `width` × `height`; none on the middle or outside.
pub fn slot_at(x: f64, y: f64, width: i32, height: i32) -> Option<u8> {
    let scale = f64::from(scale_for(width, height));
    let (dx, dy) = (
        (x - f64::from(width) / 2.0) / scale,
        (y - f64::from(height) / 2.0) / scale,
    );
    let distance = dx.hypot(dy);
    if !(f64::from(CORE)..=f64::from(OUTER) + 6.0).contains(&distance) {
        return None;
    }
    Some(match (dx.abs() > dy.abs(), dx > 0.0, dy > 0.0) {
        (true, true, _) => 1,
        (true, false, _) => 3,
        (false, _, true) => 2,
        (false, _, false) => 0,
    })
}

/// The modifiers' icons, as strokes in a 24 × 24 box.
fn icon(modifier: Modifier) -> &'static str {
    match modifier {
        Modifier::Decoy => "M15 3V15A4.5 4.5 0 0 1 6 15V12L9 14",
        Modifier::Spin => "M19 12A7 7 0 1 1 16.5 6.6M17 2.5V7H12.5",
        Modifier::SlyLook => "M2 12Q12 3 22 12Q12 21 2 12ZM18 12A2 2 0 1 1 14 12A2 2 0 1 1 18 12",
        Modifier::LightOnly => {
            "M16 12A4 4 0 1 1 8 12A4 4 0 1 1 16 12M12 2V5M12 19V22M2 12H5M19 12H22"
        }
        Modifier::Double => "M4 4H14V14H4ZM10 18V20H20V10H18",
        Modifier::Mirror => "M12 3V21M9 7L3 17H9ZM15 7L21 17H15Z",
        Modifier::Crooked => "M4 13V19M8 5V19M15 10V19M20 3V19",
        Modifier::Asleep => "M4 5H11L4 14H11M14 12H20L14 20H20",
        Modifier::OnlyNew => "M12 4V20M4 12H20",
    }
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct EchoBoard {
        pub game: RefCell<Option<std::rc::Rc<RefCell<Echo>>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for EchoBoard {
        const NAME: &'static str = "HarmonyEchoBoard";
        type Type = super::EchoBoard;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for EchoBoard {}

    impl WidgetImpl for EchoBoard {
        fn measure(&self, _: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            (160, BOX as i32, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            if let Some(game) = self.game.borrow().as_ref() {
                self.obj().draw(snapshot, &game.borrow());
            }
        }
    }
}

glib::wrapper! {
    pub struct EchoBoard(ObjectSubclass<imp::EchoBoard>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl EchoBoard {
    pub fn new(game: std::rc::Rc<RefCell<Echo>>) -> Self {
        let board: Self = glib::Object::builder()
            .property("accessible-role", gtk::AccessibleRole::Img)
            .property("focusable", true)
            .build();
        board.imp().game.replace(Some(game));
        board
    }

    fn draw(&self, snapshot: &gtk::Snapshot, game: &Echo) {
        let (w, h) = (self.width() as f32, self.height() as f32);
        let scale = scale_for(self.width(), self.height());
        snapshot.save();
        snapshot.translate(&graphene::Point::new(w / 2.0, h / 2.0));
        snapshot.scale(scale, scale);

        let (turns, side) = game.pose();
        let light = game.light();
        snapshot.save();
        snapshot.rotate(turns * 90.0);
        // Never quite flat: a zero scale cannot be drawn.
        let side = if side.abs() < 0.02 { 0.02 } else { side };
        snapshot.scale(side, 1.0);
        for pad in 0..PADS {
            draw_sector(snapshot, pad, light, game.phase());
        }
        snapshot.restore();

        self.draw_core(snapshot, game, light);
        snapshot.restore();
    }

    fn draw_core(&self, snapshot: &gtk::Snapshot, game: &Echo, light: Option<Light>) {
        let core = octagon((0.0, 0.0), MIDDLE, 0.0);
        snapshot.append_fill(&core, gsk::FillRule::Winding, &alpha(FIELD, 1.0));
        let pulse = match light {
            Some(Light::Pulse(n)) => Some(n),
            _ => None,
        };
        if pulse.is_some() {
            let ring = octagon((0.0, 0.0), MIDDLE - 3.0, 0.0);
            snapshot.append_stroke(&ring, &gsk::Stroke::new(5.0), &alpha(DECOY, 0.9));
        }

        let modifiers = game.modifiers();
        // The eyes make room for what shows over them; under them it would
        // read as a mouth, and Vex has none.
        let above = pulse.is_some() || !modifiers.is_empty();
        let eye_y = if above { 10.0 } else { 0.0 };
        draw_eyes(snapshot, game, eye_y);
        if let Some(n) = pulse {
            self.draw_count(snapshot, n);
        } else {
            let count = modifiers.len() as f32;
            for (i, modifier) in modifiers.iter().enumerate() {
                let x = (i as f32 - (count - 1.0) / 2.0) * 23.0;
                draw_icon(snapshot, *modifier, (x, -18.0), 18.0);
            }
        }
    }

    fn draw_count(&self, snapshot: &gtk::Snapshot, n: usize) {
        let layout = self.create_pango_layout(Some(&n.to_string()));
        let mut font = pango::FontDescription::new();
        font.set_weight(pango::Weight::Bold);
        font.set_absolute_size(16.0 * f64::from(pango::SCALE));
        layout.set_font_description(Some(&font));
        let (w, h) = layout.pixel_size();
        snapshot.save();
        snapshot.translate(&graphene::Point::new(
            -w as f32 / 2.0,
            -18.0 - h as f32 / 2.0,
        ));
        snapshot.append_layout(&layout, &alpha(0xececef, 1.0));
        snapshot.restore();
    }
}

fn draw_sector(snapshot: &gtk::Snapshot, pad: Pad, light: Option<Light>, phase: Phase) {
    let color = SECTOR_COLORS[usize::from(pad % PADS)];
    let lit = match light {
        Some(Light::Note(p)) if p == pad => Some(mix(color, 0xffffff, 0.30)),
        Some(Light::Decoy(p)) if p == pad => Some(DECOY),
        _ => None,
    };
    let d = OUTER * std::f32::consts::FRAC_1_SQRT_2;
    // From the core's edge out, so the middle stays the core's.
    let c = CORE * std::f32::consts::FRAC_1_SQRT_2;
    snapshot.save();
    snapshot.rotate(f32::from(pad) * 90.0);
    snapshot.translate(&graphene::Point::new(0.0, -GAP));
    let top = polygon(&[
        (-c, -c),
        (-d, -d),
        (0.0, -OUTER),
        (d, -d),
        (c, -c),
        (0.0, -CORE),
    ]);
    if let Some(lit) = lit {
        // A glow, a little at a time.
        for (width, a) in [(16.0, 0.10), (10.0, 0.16), (5.0, 0.28)] {
            let stroke = gsk::Stroke::builder(width)
                .line_join(gsk::LineJoin::Round)
                .build();
            snapshot.append_stroke(&top, &stroke, &alpha(lit, a));
        }
    }
    // The colours stay easy to tell while it is the player's turn.
    let dimmed = match phase {
        Phase::Over | Phase::Paused { .. } => 0.72,
        Phase::Repeat | Phase::Turn => 0.42,
        _ => 0.55,
    };
    let fill = lit.unwrap_or_else(|| mix(color, FIELD, dimmed));
    snapshot.append_fill(&top, gsk::FillRule::Winding, &alpha(fill, 1.0));
    draw_mark(snapshot, pad, lit.is_some());
    snapshot.restore();
}

/// Each sector has a shape too, for whoever cannot tell the colours.
fn draw_mark(snapshot: &gtk::Snapshot, pad: Pad, lit: bool) {
    let y = -78.0;
    let r = 9.0;
    let shape = match pad {
        0 => polygon(&[(0.0, y - r), (r, y + r * 0.8), (-r, y + r * 0.8)]),
        1 => polygon(&[(0.0, y - r), (r, y), (0.0, y + r), (-r, y)]),
        2 => {
            let s = r * 0.8;
            polygon(&[(-s, y - s), (s, y - s), (s, y + s), (-s, y + s)])
        }
        _ => octagon((0.0, y), r, 22.5),
    };
    let a = if lit { 0.65 } else { 0.35 };
    snapshot.append_fill(&shape, gsk::FillRule::Winding, &alpha(0x0b1a2e, a));
}

fn draw_eyes(snapshot: &gtk::Snapshot, game: &Echo, y: f32) {
    let over = game.phase() == Phase::Over;
    let look = match game.gaze() {
        Some(0) => (0.0, -4.5),
        Some(1) => (4.5, 0.0),
        Some(2) => (0.0, 4.5),
        Some(_) => (-4.5, 0.0),
        None => (0.0, 0.0),
    };
    for x in [-EYE_X, EYE_X] {
        if game.asleep() {
            let lid = gsk::PathBuilder::new();
            lid.move_to(x - EYE_R, y);
            lid.quad_to(x, y + 8.0, x + EYE_R, y);
            let stroke = gsk::Stroke::builder(3.5)
                .line_cap(gsk::LineCap::Round)
                .build();
            snapshot.append_stroke(&lid.to_path(), &stroke, &alpha(EYE, 1.0));
            continue;
        }
        let circle = |x: f32, y: f32, r: f32| {
            let circle = gsk::PathBuilder::new();
            circle.add_circle(&graphene::Point::new(x, y), r);
            circle.to_path()
        };
        let fill = |path: &gsk::Path, color: u32| {
            snapshot.append_fill(path, gsk::FillRule::Winding, &alpha(color, 1.0));
        };
        // Shocked: wide, with a small middle.
        let (r, middle) = if over { (12.0, 3.0) } else { (EYE_R, 5.2) };
        fill(&circle(x, y, r), EYE);
        fill(&circle(x + look.0, y + look.1, middle), 0xffffff);
    }
}

fn draw_icon(snapshot: &gtk::Snapshot, modifier: Modifier, (x, y): (f32, f32), size: f32) {
    let Ok(path) = gsk::Path::parse(icon(modifier)) else {
        return;
    };
    snapshot.save();
    snapshot.translate(&graphene::Point::new(x - size / 2.0, y - size / 2.0));
    snapshot.scale(size / 24.0, size / 24.0);
    let stroke = gsk::Stroke::builder(2.8)
        .line_cap(gsk::LineCap::Round)
        .line_join(gsk::LineJoin::Round)
        .build();
    snapshot.append_stroke(&path, &stroke, &alpha(0xc9d1e0, 1.0));
    snapshot.restore();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_sector_under_the_pointer() {
        let at = |x, y| slot_at(x, y, 240, 240);
        assert_eq!(at(120.0, 30.0), Some(0));
        assert_eq!(at(210.0, 120.0), Some(1));
        assert_eq!(at(120.0, 210.0), Some(2));
        assert_eq!(at(30.0, 120.0), Some(3));
        assert_eq!(at(120.0, 120.0), None);
        assert_eq!(at(2.0, 2.0), None);
        // In a wide board it stays in the middle.
        assert_eq!(slot_at(300.0, 30.0, 600, 240), Some(0));
        assert_eq!(slot_at(30.0, 120.0, 600, 240), None);
    }

    #[test]
    fn every_icon_parses() {
        for modifier in Modifier::ALL {
            assert!(gsk::Path::parse(icon(modifier)).is_ok(), "{modifier:?}");
        }
    }
}
