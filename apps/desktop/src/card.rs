//! The collectible card (`harmony_protocol::Card`): a profile drawn as a
//! card that tilts under the mouse, with the holographic pattern its owner
//! picked. Used for the room's profile popover, the profile editor and the
//! collection ([`crate::collection`]).
//!
//! Our own design: nothing of existing card games (layout, names, symbols,
//! fonts), see "Cartão colecionável" in `docs/contexto.md`.

use std::cell::{Cell, RefCell};
use std::f32::consts::PI;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk, pango};
use harmony_protocol::Holo;

use crate::widgets::{DEFAULT_ACCENT, mix, text_on};

const CARD_W: f32 = 300.0;
pub(crate) const CARD_H: f32 = 420.0;
/// Room around the card for its tilt and shadow.
pub(crate) const MARGIN: f32 = 40.0;
/// How much finer than the screen the tilted card is drawn.
const OVERSAMPLE: f32 = 2.0;
/// The most pixels per point of the tilted card's picture (a big card on
/// a HiDPI screen would otherwise make a huge picture every frame).
const MAX_DENSITY: f32 = 4.0;
const RADIUS: f32 = 16.0;
/// Degrees at the card's edge.
const MAX_TILT: f32 = 16.0;
/// How far the eye is: smaller is a stronger 3D effect.
const DEPTH: f32 = 900.0;
const DARK: u32 = 0x17181c;

/// Names shown to the user, in [`Holo::ALL`]'s order.
pub(crate) fn holo_name(holo: Holo) -> &'static str {
    match holo {
        Holo::Rainbow => "Arco-íris",
        Holo::Sparkles => "Brilhos",
        Holo::Lines => "Linhas finas",
        Holo::Stars => "Estrelas",
        Holo::None => "Nenhum",
    }
}

/// What a card shows.
#[derive(Debug, Clone, Default)]
pub struct Look {
    pub(crate) name: String,
    /// `0xRRGGBB`; the app's accent when the person has none.
    pub(crate) color: Option<u32>,
    pub(crate) number: Option<u16>,
    pub(crate) holo: Holo,
    /// The profile's picture, framed in the middle.
    pub(crate) art: Option<gdk::Paintable>,
    /// The profile's banner, behind everything.
    pub(crate) backdrop: Option<gdk::Paintable>,
    /// In the collection: the order you met them, of how many ("3/12").
    pub(crate) place: Option<(usize, usize)>,
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct HoloCard {
        pub look: RefCell<Look>,
        /// The size, 1 for 300 × 420.
        pub scale: Cell<f32>,
        /// Redraws when an animated picture moves.
        pub watches: RefCell<Vec<(gdk::Paintable, glib::SignalHandlerId)>>,
        /// Where the tilt is now and where it goes, -1 to 1 on each axis.
        pub tilt: Cell<(f32, f32)>,
        pub target: Cell<(f32, f32)>,
        pub easing: Cell<bool>,
        /// Moves a little by itself, so the shine passes over it.
        pub sway: Cell<bool>,
        pub sway_tick: RefCell<Option<gtk::TickCallbackId>>,
        pub sway_start: Cell<Option<i64>>,
        /// The mouse is over it: the mouse tilts it, not the sway.
        pub hover: Cell<bool>,
        /// 0 to 1: how much darker (the shelf's cards beside the front
        /// one). Painted on the card: making it see-through under a 3D
        /// tilt draws it torn in GTK 4.24.
        pub dim: Cell<f32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for HoloCard {
        const NAME: &'static str = "HarmonyHoloCard";
        type Type = super::HoloCard;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for HoloCard {
        fn dispose(&self) {
            for (paintable, id) in self.watches.take() {
                paintable.disconnect(id);
            }
        }
    }

    impl WidgetImpl for HoloCard {
        fn map(&self) {
            self.parent_map();
            self.obj().follow_sway();
        }

        fn unmap(&self) {
            if let Some(id) = self.sway_tick.take() {
                id.remove();
            }
            self.parent_unmap();
        }

        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let side = match orientation {
                gtk::Orientation::Horizontal => CARD_W,
                _ => CARD_H,
            };
            let size = ((side + 2.0 * MARGIN) * self.scale.get()).round() as i32;
            (size, size, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            self.obj().draw(snapshot);
        }
    }
}

glib::wrapper! {
    pub struct HoloCard(ObjectSubclass<imp::HoloCard>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl HoloCard {
    /// A card `scale` times 300 × 420 (plus room for the tilt).
    pub(crate) fn new(look: Look, scale: f32) -> Self {
        let card: Self = glib::Object::builder()
            .property("accessible-role", gtk::AccessibleRole::Img)
            .build();
        card.imp().scale.set(scale);
        card.set_look(look);
        let motion = gtk::EventControllerMotion::new();
        motion.connect_motion({
            let card = card.downgrade();
            move |_, x, y| {
                if let Some(card) = card.upgrade() {
                    card.imp().hover.set(true);
                    let w = f64::from(card.width().max(1));
                    let h = f64::from(card.height().max(1));
                    let to = |v: f64, size: f64| ((v / size) * 2.0 - 1.0).clamp(-1.0, 1.0) as f32;
                    card.aim((to(x, w), to(y, h)));
                }
            }
        });
        motion.connect_leave({
            let card = card.downgrade();
            move |_| {
                if let Some(card) = card.upgrade() {
                    card.imp().hover.set(false);
                    card.aim((0.0, 0.0));
                }
            }
        });
        card.add_controller(motion);
        card
    }

    /// Makes the card darker, 0 (not at all) to 1 (black).
    pub(crate) fn set_dim(&self, dim: f32) {
        if self.imp().dim.replace(dim) != dim {
            self.queue_draw();
        }
    }

    /// Lets the card move a little by itself while on screen.
    pub(crate) fn set_sway(&self, sway: bool) {
        self.imp().sway.set(sway);
        if !sway && let Some(id) = self.imp().sway_tick.take() {
            id.remove();
        }
        self.follow_sway();
    }

    fn follow_sway(&self) {
        let imp = self.imp();
        if !imp.sway.get() || !self.is_mapped() || imp.sway_tick.borrow().is_some() {
            return;
        }
        let id = self.add_tick_callback(|card, clock| {
            let imp = card.imp();
            if imp.hover.get() || imp.easing.get() {
                return glib::ControlFlow::Continue;
            }
            let now = clock.frame_time();
            let start = imp.sway_start.get().unwrap_or(now);
            imp.sway_start.set(Some(start));
            let t = (now - start) as f32 / 1_000_000.0;
            let tilt = ((t * 0.8).sin() * 0.55, (t * 0.6).cos() * 0.35);
            imp.tilt.set(tilt);
            imp.target.set(tilt);
            card.queue_draw();
            glib::ControlFlow::Continue
        });
        imp.sway_tick.replace(Some(id));
    }

    pub(crate) fn set_look(&self, look: Look) {
        let imp = self.imp();
        for (paintable, id) in imp.watches.take() {
            paintable.disconnect(id);
        }
        let mut watches = Vec::new();
        for paintable in [&look.art, &look.backdrop].into_iter().flatten() {
            if paintable
                .flags()
                .contains(gdk::PaintableFlags::STATIC_CONTENTS)
            {
                continue;
            }
            let card = self.downgrade();
            let id = paintable.connect_invalidate_contents(move |_| {
                if let Some(card) = card.upgrade() {
                    card.queue_draw();
                }
            });
            watches.push((paintable.clone(), id));
        }
        imp.watches.replace(watches);
        let mut label = format!("Cartão de {}", look.name);
        if let Some(number) = look.number {
            label.push_str(&format!(", número {number}"));
        }
        self.update_property(&[gtk::accessible::Property::Label(&label)]);
        imp.look.replace(look);
        self.queue_draw();
    }

    /// Draws the card tilted by `tilt` into `snapshot`, at once (pictures
    /// of it without a screen).
    #[allow(dead_code)] // Used by `examples/holo_card.rs`.
    pub(crate) fn draw_tilted(&self, snapshot: &gtk::Snapshot, tilt: (f32, f32)) {
        self.imp().tilt.set(tilt);
        self.imp().target.set(tilt);
        self.draw(snapshot);
    }

    /// The look, to change a part of it.
    #[allow(dead_code)] // Used by `examples/holo_card.rs`.
    pub(crate) fn look(&self) -> Look {
        self.imp().look.borrow().clone()
    }

    /// Eases the tilt towards `target`, a frame at a time.
    fn aim(&self, target: (f32, f32)) {
        let imp = self.imp();
        imp.target.set(target);
        if imp.easing.replace(true) {
            return;
        }
        self.add_tick_callback(|card, _| {
            let imp = card.imp();
            let ((x, y), (tx, ty)) = (imp.tilt.get(), imp.target.get());
            let (nx, ny) = (x + (tx - x) * 0.2, y + (ty - y) * 0.2);
            let done = (tx - nx).abs() < 0.002 && (ty - ny).abs() < 0.002;
            imp.tilt.set(if done { (tx, ty) } else { (nx, ny) });
            card.queue_draw();
            if done {
                imp.easing.set(false);
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
    }

    fn draw(&self, snapshot: &gtk::Snapshot) {
        let imp = self.imp();
        let (px, py) = imp.tilt.get();
        let card = graphene::Rect::new(0.0, 0.0, CARD_W, CARD_H);
        let rounded = gsk::RoundedRect::from_rect(card, RADIUS);

        snapshot.save();
        snapshot.translate(&graphene::Point::new(
            self.width() as f32 / 2.0,
            self.height() as f32 / 2.0,
        ));
        let scale = imp.scale.get();
        snapshot.scale(scale, scale);
        // Drawn without a graphics card (GSK_RENDERER=cairo, or no GL),
        // GTK cannot draw 3D and paints the card pink: it stays flat there,
        // and only the shine follows the mouse.
        let renderer = self.native().and_then(|n| n.renderer());
        let flat = renderer
            .as_ref()
            .is_none_or(|r| r.is::<gsk::CairoRenderer>());
        if !flat {
            snapshot.perspective(DEPTH);
            snapshot.rotate_3d(py * MAX_TILT, &graphene::Vec3::x_axis());
            snapshot.rotate_3d(-px * MAX_TILT, &graphene::Vec3::y_axis());
        }
        snapshot.translate(&graphene::Point::new(-CARD_W / 2.0, -CARD_H / 2.0));
        snapshot.append_outset_shadow(&rounded, &alpha(0x000000, 0.55), 0.0, 14.0, 0.0, 28.0);
        // Tilted in 3D, the card goes as one picture: GTK cuts pieces of
        // what has clips inside (corners, frame, blends) under a
        // perspective in a window (seen with Vulkan and GL, GTK 4.24).
        match renderer.filter(|_| !flat) {
            Some(renderer) => {
                // Drawn finer than the screen and shrunk smoothly, so the
                // tilt (which stretches one side) keeps text and photo sharp.
                let density = (scale * self.scale_factor() as f32 * OVERSAMPLE).min(MAX_DENSITY);
                let picture = gtk::Snapshot::new();
                picture.scale(density, density);
                self.draw_flat(&picture);
                if let Some(node) = picture.to_node() {
                    let viewport =
                        graphene::Rect::new(0.0, 0.0, CARD_W * density, CARD_H * density);
                    snapshot.append_scaled_texture(
                        &renderer.render_texture(&node, Some(&viewport)),
                        gsk::ScalingFilter::Trilinear,
                        &card,
                    );
                }
            }
            None => self.draw_flat(snapshot),
        }
        snapshot.restore();
    }

    /// The card without its tilt or shadow, at 300 × 420; the shine as for
    /// the tilt.
    fn draw_flat(&self, snapshot: &gtk::Snapshot) {
        let look = self.imp().look.borrow();
        let (px, py) = self.imp().tilt.get();
        let color = look.color.unwrap_or(DEFAULT_ACCENT);
        let card = graphene::Rect::new(0.0, 0.0, CARD_W, CARD_H);
        let rounded = gsk::RoundedRect::from_rect(card, RADIUS);
        snapshot.push_rounded_clip(&rounded);
        // How much the shine shows: some at rest, all when tilted.
        let lean = (px * px + py * py).sqrt().min(1.0);
        let strength = 0.2 + 0.8 * lean;
        if look.holo == Holo::None {
            self.draw_face(snapshot, &look, color);
        } else {
            snapshot.push_blend(match look.holo {
                Holo::Rainbow | Holo::Lines => gsk::BlendMode::ColorDodge,
                _ => gsk::BlendMode::Screen,
            });
            self.draw_face(snapshot, &look, color);
            snapshot.pop();
            snapshot.push_opacity(f64::from(strength));
            draw_holo(snapshot, look.holo, (px, py), (CARD_W, CARD_H));
            snapshot.pop();
            snapshot.pop();
        }
        // The light on the glossy surface, where the card faces the eye.
        let glare = graphene::Point::new(CARD_W * (0.5 + px * 0.6), CARD_H * (0.5 + py * 0.6));
        snapshot.append_radial_gradient(
            &card,
            &glare,
            CARD_W * 0.9,
            CARD_W * 0.9,
            0.0,
            1.0,
            &[
                gsk::ColorStop::new(0.0, alpha(0xffffff, 0.10 + 0.22 * lean)),
                gsk::ColorStop::new(1.0, alpha(0xffffff, 0.0)),
            ],
        );
        snapshot.pop();
        let frame = alpha(color, 1.0);
        snapshot.append_border(&rounded, &[5.0; 4], &[frame, frame, frame, frame]);
        let dim = self.imp().dim.get();
        if dim > 0.0 {
            snapshot.push_rounded_clip(&rounded);
            snapshot.append_color(&alpha(0x000000, dim.min(1.0)), &card);
            snapshot.pop();
        }
    }

    /// Background, picture, band, number, name and place.
    fn draw_face(&self, snapshot: &gtk::Snapshot, look: &Look, color: u32) {
        let card = graphene::Rect::new(0.0, 0.0, CARD_W, CARD_H);
        match &look.backdrop {
            Some(backdrop) => cover(snapshot, backdrop, &card),
            None => {
                // Stripes in the person's colour.
                snapshot.append_color(&alpha(mix(color, DARK, 0.35), 1.0), &card);
                snapshot.append_repeating_linear_gradient(
                    &card,
                    &graphene::Point::new(0.0, 0.0),
                    &graphene::Point::new(36.0, 24.0),
                    &[
                        gsk::ColorStop::new(0.0, alpha(0xffffff, 0.0)),
                        gsk::ColorStop::new(0.55, alpha(0xffffff, 0.0)),
                        gsk::ColorStop::new(0.56, alpha(0xffffff, 0.10)),
                        gsk::ColorStop::new(1.0, alpha(0xffffff, 0.10)),
                    ],
                );
            }
        }
        // Darker towards the bottom, for the text.
        snapshot.append_linear_gradient(
            &card,
            &graphene::Point::new(0.0, CARD_H * 0.45),
            &graphene::Point::new(0.0, CARD_H),
            &[
                gsk::ColorStop::new(0.0, alpha(0x000000, 0.0)),
                gsk::ColorStop::new(1.0, alpha(0x000000, 0.55)),
            ],
        );

        // The picture, framed.
        let side = 220.0;
        let art = graphene::Rect::new((CARD_W - side) / 2.0, 44.0, side, side);
        let art_round = gsk::RoundedRect::from_rect(art, 18.0);
        snapshot.append_outset_shadow(&art_round, &alpha(0x000000, 0.45), 0.0, 6.0, 0.0, 16.0);
        snapshot.push_rounded_clip(&art_round);
        match &look.art {
            Some(picture) => cover(snapshot, picture, &art),
            None => {
                snapshot.append_color(&alpha(color, 1.0), &art);
                let initial: String = look
                    .name
                    .chars()
                    .take(1)
                    .flat_map(char::to_uppercase)
                    .collect();
                self.text(
                    snapshot,
                    &initial,
                    "Sans Bold 96",
                    (art.x() + side / 2.0, art.y() + side / 2.0),
                    Anchor::Center,
                    text_on(color),
                );
            }
        }
        snapshot.pop();
        let white = alpha(0xffffff, 0.9);
        snapshot.append_border(&art_round, &[4.0; 4], &[white, white, white, white]);

        // The band across the bottom, a little slanted.
        snapshot.save();
        snapshot.translate(&graphene::Point::new(0.0, CARD_H - 62.0));
        snapshot.rotate(-7.0);
        let band = graphene::Rect::new(-40.0, 0.0, CARD_W + 80.0, 120.0);
        snapshot.append_linear_gradient(
            &band,
            &graphene::Point::new(-40.0, 0.0),
            &graphene::Point::new(CARD_W + 40.0, 0.0),
            &[
                gsk::ColorStop::new(0.0, alpha(DARK, 0.95)),
                gsk::ColorStop::new(0.45, alpha(mix(color, DARK, 0.4), 0.95)),
                gsk::ColorStop::new(1.0, alpha(color, 0.95)),
            ],
        );
        snapshot.restore();

        if let Some(number) = look.number {
            self.text(
                snapshot,
                &number.to_string(),
                "Sans Heavy Italic 58",
                (16.0, CARD_H - 8.0),
                Anchor::BottomLeft,
                0xffffff,
            );
        }
        self.text(
            snapshot,
            &look.name,
            "Sans Bold 20",
            (CARD_W - 18.0, CARD_H - 16.0),
            Anchor::BottomRight,
            0xffffff,
        );
        self.text(
            snapshot,
            "HARMONY",
            "Sans Bold 9",
            (16.0, 18.0),
            Anchor::TopLeft,
            0xffffff,
        );
        if let Some((place, total)) = look.place {
            self.text(
                snapshot,
                &format!("{place}/{total}"),
                "Sans Bold 9",
                (CARD_W - 16.0, 18.0),
                Anchor::TopRight,
                0xffffff,
            );
        }
    }

    /// `text` in `font`, with a soft shadow, placed by `anchor` at `at`;
    /// a long name is cut with an ellipsis.
    fn text(
        &self,
        snapshot: &gtk::Snapshot,
        text: &str,
        font: &str,
        at: (f32, f32),
        anchor: Anchor,
        color: u32,
    ) {
        let layout = self.create_pango_layout(Some(text));
        layout.set_font_description(Some(&pango::FontDescription::from_string(font)));
        layout.set_width(((CARD_W - 120.0) * pango::SCALE as f32) as i32);
        layout.set_ellipsize(pango::EllipsizeMode::End);
        let (w, h) = layout.pixel_size();
        let (w, h) = (w as f32, h as f32);
        let (x, y) = at;
        let (left, top) = match anchor {
            Anchor::TopLeft => (x, y),
            Anchor::TopRight => (x - w, y),
            Anchor::BottomLeft => (x, y - h),
            Anchor::BottomRight => (x - w, y - h),
            Anchor::Center => (x - w / 2.0, y - h / 2.0),
        };
        for (dy, c, a) in [(2.0, 0x000000, 0.45), (0.0, color, 1.0)] {
            snapshot.save();
            snapshot.translate(&graphene::Point::new(left, top + dy));
            snapshot.append_layout(&layout, &alpha(c, a));
            snapshot.restore();
        }
    }
}

#[derive(Clone, Copy)]
enum Anchor {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Center,
}

/// The shine over a `w` × `h` area (the card's, or a button's); moves
/// with the tilt.
fn draw_holo(snapshot: &gtk::Snapshot, holo: Holo, (px, py): (f32, f32), (w, h): (f32, f32)) {
    let card = graphene::Rect::new(0.0, 0.0, w, h);
    let shift = (px + py) * 140.0;
    match holo {
        Holo::Rainbow => rainbow(snapshot, &card, shift, 0.55),
        Holo::Lines => {
            // The rainbow seen through fine diagonal lines, a third of the
            // space.
            snapshot.push_mask(gsk::MaskMode::Alpha);
            snapshot.append_repeating_linear_gradient(
                &card,
                &graphene::Point::new(0.0, 0.0),
                &graphene::Point::new(4.0, -4.0),
                &[
                    gsk::ColorStop::new(0.0, alpha(0xffffff, 0.0)),
                    gsk::ColorStop::new(0.66, alpha(0xffffff, 0.0)),
                    gsk::ColorStop::new(0.66, alpha(0xffffff, 1.0)),
                    gsk::ColorStop::new(1.0, alpha(0xffffff, 1.0)),
                ],
            );
            snapshot.pop();
            rainbow(snapshot, &card, shift, 0.6);
            snapshot.pop();
        }
        // As many as on a card, for the same area.
        Holo::Sparkles => points(
            snapshot,
            density(320, w, h),
            (1.8, 4.5),
            (px, py),
            (w, h),
            false,
        ),
        Holo::Stars => points(
            snapshot,
            density(45, w, h),
            (9.0, 20.0),
            (px, py),
            (w, h),
            true,
        ),
        Holo::None => {}
    }
}

/// `count` per card's area, for a `w` × `h` one (at least one).
fn density(count: u32, w: f32, h: f32) -> u32 {
    ((count as f32 * w * h / (CARD_W * CARD_H)).round() as u32).max(1)
}

fn rainbow(snapshot: &gtk::Snapshot, card: &graphene::Rect, shift: f32, strength: f32) {
    let hues = [
        0xff4d6d, 0xffd23f, 0x3dd68c, 0x3ec8ff, 0x7a6dff, 0xff5cd6, 0xff4d6d,
    ];
    let last = (hues.len() - 1) as f32;
    let stops: Vec<gsk::ColorStop> = hues
        .iter()
        .enumerate()
        .map(|(i, &c)| gsk::ColorStop::new(i as f32 / last, alpha(c, strength)))
        .collect();
    snapshot.append_repeating_linear_gradient(
        card,
        &graphene::Point::new(shift, 0.0),
        &graphene::Point::new(shift + 220.0, 260.0),
        &stops,
    );
}

/// Glints that light up at some angles and fade at others; the same
/// places on every card.
fn points(
    snapshot: &gtk::Snapshot,
    count: u32,
    (min, max): (f32, f32),
    (px, py): (f32, f32),
    (w, h): (f32, f32),
    stars: bool,
) {
    let mut seed = 0x9e37_79b9_u32;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as f32 / u32::MAX as f32
    };
    for _ in 0..count {
        let (x, y) = (next() * w, next() * h);
        let size = min + next() * (max - min);
        let phase = next() * 2.0 * PI;
        let (kx, ky) = (2.0 + next() * 4.0, 2.0 + next() * 4.0);
        let light = ((phase + px * kx + py * ky).sin() * 1.5 - 0.2).clamp(0.0, 1.0);
        if light <= 0.0 {
            continue;
        }
        let hue = [0xffffff, 0xfff1a8, 0xa8f0ff, 0xffb8f0][(phase * 10.0) as usize % 4];
        let center = graphene::Point::new(x, y);
        let glow = |hr: f32, vr: f32| {
            snapshot.append_radial_gradient(
                &graphene::Rect::new(x - hr, y - vr, 2.0 * hr, 2.0 * vr),
                &center,
                hr,
                vr,
                0.0,
                1.0,
                &[
                    gsk::ColorStop::new(0.0, alpha(hue, light)),
                    gsk::ColorStop::new(1.0, alpha(hue, 0.0)),
                ],
            );
        };
        if stars {
            glow(size, size * 0.16);
            glow(size * 0.16, size);
            glow(size * 0.4, size * 0.4);
        } else {
            glow(size, size);
        }
    }
}

/// `paintable` cut to fill `rect`.
fn cover(snapshot: &gtk::Snapshot, paintable: &gdk::Paintable, rect: &graphene::Rect) {
    let (pw, ph) = (
        paintable.intrinsic_width().max(1) as f32,
        paintable.intrinsic_height().max(1) as f32,
    );
    let scale = (rect.width() / pw).max(rect.height() / ph);
    let (w, h) = (pw * scale, ph * scale);
    snapshot.push_clip(rect);
    snapshot.save();
    snapshot.translate(&graphene::Point::new(
        rect.x() + (rect.width() - w) / 2.0,
        rect.y() + (rect.height() - h) / 2.0,
    ));
    paintable.snapshot(snapshot, f64::from(w), f64::from(h));
    snapshot.restore();
    snapshot.pop();
}

fn alpha(color: u32, alpha: f32) -> gdk::RGBA {
    let mut rgba = crate::widgets::rgba(color);
    rgba.set_alpha(alpha);
    rgba
}

// ------------------------------------------------------- the button ----

mod shine_imp {
    use super::*;

    #[derive(Default)]
    pub struct Shine {
        pub holo: Cell<Holo>,
        pub color: Cell<u32>,
        pub tick: RefCell<Option<gtk::TickCallbackId>>,
        /// Seconds since it started moving.
        pub time: Cell<f32>,
        pub start: Cell<Option<i64>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Shine {
        const NAME: &'static str = "HarmonyCardShine";
        type Type = super::Shine;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Shine {}

    impl WidgetImpl for Shine {
        fn map(&self) {
            self.parent_map();
            let id = self.obj().add_tick_callback(|shine, clock| {
                let imp = shine.imp();
                let now = clock.frame_time();
                let start = imp.start.get().unwrap_or(now);
                imp.start.set(Some(start));
                imp.time.set((now - start) as f32 / 1_000_000.0);
                shine.queue_draw();
                glib::ControlFlow::Continue
            });
            self.tick.replace(Some(id));
        }

        fn unmap(&self) {
            if let Some(id) = self.tick.take() {
                id.remove();
            }
            self.parent_unmap();
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            let (w, h) = (obj.width() as f32, obj.height() as f32);
            let bounds = graphene::Rect::new(0.0, 0.0, w, h);
            let color = self.color.get();
            // A slow circle, as if the card were turned in the hand.
            let t = self.time.get();
            let (px, py) = ((t * 0.9).sin() * 0.8, (t * 0.7).cos() * 0.8);
            snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(bounds, h / 2.0));
            // As on the card: the pattern lights up the colour under it.
            let holo = self.holo.get();
            snapshot.push_blend(match holo {
                Holo::Rainbow | Holo::Lines => gsk::BlendMode::ColorDodge,
                _ => gsk::BlendMode::Screen,
            });
            snapshot.append_linear_gradient(
                &bounds,
                &graphene::Point::new(0.0, 0.0),
                &graphene::Point::new(w, 0.0),
                &[
                    gsk::ColorStop::new(0.0, alpha(mix(color, DARK, 0.45), 1.0)),
                    gsk::ColorStop::new(1.0, alpha(color, 1.0)),
                ],
            );
            snapshot.pop();
            // The pattern smaller than on the card, so more of it shows.
            snapshot.save();
            let scale = h / 110.0;
            snapshot.scale(scale, scale);
            draw_holo(snapshot, holo, (px, py), (w / scale, h / scale));
            snapshot.restore();
            snapshot.pop();
            // A glare that sweeps across.
            let x = w * (0.5 + px * 0.7);
            snapshot.append_radial_gradient(
                &bounds,
                &graphene::Point::new(x, h / 2.0),
                h * 1.6,
                h * 1.6,
                0.0,
                1.0,
                &[
                    gsk::ColorStop::new(0.0, alpha(0xffffff, 0.35)),
                    gsk::ColorStop::new(1.0, alpha(0xffffff, 0.0)),
                ],
            );
            snapshot.pop();
        }
    }
}

glib::wrapper! {
    pub struct Shine(ObjectSubclass<shine_imp::Shine>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

/// "Ver cartão", shining with the owner's pattern (the rainbow when they
/// chose none). `look` gives the card when clicked: it may have changed.
pub(crate) fn view_button(
    holo: Holo,
    color: Option<u32>,
    look: impl Fn() -> Option<Look> + 'static,
) -> gtk::Button {
    let shine: Shine = glib::Object::new();
    shine.imp().holo.set(if holo == Holo::None {
        Holo::Rainbow
    } else {
        holo
    });
    shine.imp().color.set(color.unwrap_or(DEFAULT_ACCENT));
    let content = gtk::Box::builder()
        .spacing(8)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .build();
    content.append(&gtk::Image::from_icon_name("starred-symbolic"));
    content.append(&gtk::Label::new(Some("Ver cartão")));
    let overlay = gtk::Overlay::builder().child(&shine).build();
    overlay.add_overlay(&content);
    let button = gtk::Button::builder()
        .child(&overlay)
        .height_request(38)
        .css_classes(["harmony-card-button"])
        .build();
    button.connect_clicked(move |button| {
        if let Some(look) = look() {
            // Out of the popover first, if in one.
            if let Some(popover) = button
                .ancestor(gtk::Popover::static_type())
                .and_downcast::<gtk::Popover>()
            {
                popover.popdown();
            }
            spotlight(look);
        }
    });
    button
}

// ---------------------------------------------------- the spotlight ----

thread_local! {
    /// Where the spotlight shows: the window's overlay and what it blurs.
    static STAGE: RefCell<Option<(glib::WeakRef<gtk::Overlay>, glib::WeakRef<gtk::Widget>)>> =
        const { RefCell::new(None) };
}

/// The window's `overlay`, over `content` (what shows blurred behind a
/// card). Once, when the window is made.
pub(crate) fn set_stage(overlay: &gtk::Overlay, content: &impl IsA<gtk::Widget>) {
    STAGE.with_borrow_mut(|stage| {
        *stage = Some((overlay.downgrade(), content.upcast_ref().downgrade()));
    });
}

/// How long the card takes to come up.
const APPEAR_SECS: f32 = 0.22;

mod spot_imp {
    use super::*;

    #[derive(Default)]
    pub struct Spotlight {
        pub backdrop: RefCell<Option<gtk::WidgetPaintable>>,
        pub card: RefCell<Option<HoloCard>>,
        /// 0 to 1 as it appears.
        pub shown: Cell<f32>,
        /// Frame time it started appearing.
        pub start: Cell<Option<i64>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Spotlight {
        const NAME: &'static str = "HarmonyCardSpotlight";
        type Type = super::Spotlight;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Spotlight {
        fn dispose(&self) {
            if let Some(card) = self.card.take() {
                card.unparent();
            }
        }
    }

    impl WidgetImpl for Spotlight {
        fn measure(&self, _: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            (0, 0, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            if let Some(card) = self.card.borrow().as_ref() {
                let (_, w, _, _) = card.measure(gtk::Orientation::Horizontal, -1);
                let (_, h, _, _) = card.measure(gtk::Orientation::Vertical, -1);
                card.size_allocate(
                    &gtk::Allocation::new((width - w) / 2, (height - h) / 2, w, h),
                    -1,
                );
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            let (w, h) = (obj.width() as f32, obj.height() as f32);
            let shown = self.shown.get();
            let ease = 1.0 - (1.0 - shown).powi(3);
            if let Some(backdrop) = self.backdrop.borrow().as_ref() {
                snapshot.push_blur(f64::from(14.0 * ease));
                backdrop.snapshot(snapshot, f64::from(w), f64::from(h));
                snapshot.pop();
            }
            snapshot.append_color(
                &alpha(0x000000, 0.5 * ease),
                &graphene::Rect::new(0.0, 0.0, w, h),
            );
            if let Some(card) = self.card.borrow().as_ref() {
                // Comes up a little from below, growing.
                let grow = 0.85 + 0.15 * ease;
                snapshot.push_opacity(f64::from(ease));
                snapshot.save();
                snapshot.translate(&graphene::Point::new(
                    w / 2.0,
                    h / 2.0 + 30.0 * (1.0 - ease),
                ));
                snapshot.scale(grow, grow);
                snapshot.translate(&graphene::Point::new(-w / 2.0, -h / 2.0));
                obj.snapshot_child(card, snapshot);
                snapshot.restore();
                snapshot.pop();
            }
        }
    }
}

glib::wrapper! {
    pub struct Spotlight(ObjectSubclass<spot_imp::Spotlight>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

/// Shows `look` large in the middle of the window, the rest blurred; a
/// click anywhere or Esc closes it. Returns the card shown.
pub(crate) fn spotlight(look: Look) -> Option<HoloCard> {
    let (overlay, content) = STAGE.with_borrow(|stage| {
        stage
            .as_ref()
            .and_then(|(o, c)| Some((o.upgrade()?, c.upgrade()?)))
    })?;
    let spot: Spotlight = glib::Object::builder()
        .property("focusable", true)
        .property("can-target", true)
        .build();
    let imp = spot.imp();
    imp.backdrop
        .replace(Some(gtk::WidgetPaintable::new(Some(&content))));
    // The window's height decides the size, between 0.8 and 1.3 times.
    let scale = (overlay.height() as f32 * 0.8 / (CARD_H + 2.0 * MARGIN)).clamp(0.8, 1.3);
    let card = HoloCard::new(look, scale);
    card.set_parent(&spot);
    imp.card.replace(Some(card.clone()));

    let close = {
        let spot = spot.downgrade();
        let overlay = overlay.downgrade();
        move || {
            if let (Some(spot), Some(overlay)) = (spot.upgrade(), overlay.upgrade())
                && spot.parent().is_some()
            {
                overlay.remove_overlay(&spot);
            }
        }
    };
    let click = gtk::GestureClick::new();
    click.connect_released({
        let close = close.clone();
        move |_, _, _, _| close()
    });
    spot.add_controller(click);
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(move |_, key, _, _| {
        if key == gdk::Key::Escape {
            close();
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    spot.add_controller(keys);
    spot.set_cursor_from_name(Some("pointer"));

    overlay.add_overlay(&spot);
    spot.grab_focus();
    spot.add_tick_callback(|spot, clock| {
        let imp = spot.imp();
        let now = clock.frame_time();
        let start = imp.start.get().unwrap_or(now);
        imp.start.set(Some(start));
        let shown = ((now - start) as f32 / 1_000_000.0 / APPEAR_SECS).min(1.0);
        imp.shown.set(shown);
        spot.queue_draw();
        if shown >= 1.0 {
            glib::ControlFlow::Break
        } else {
            glib::ControlFlow::Continue
        }
    });
    Some(card)
}
