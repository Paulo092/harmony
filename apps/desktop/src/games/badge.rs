//! The games' badges, drawn as stickers: an octagon with a smooth edge for
//! the first game, four points for the mark, eight and gold for the legend.
//! Not earned yet: only a dashed outline. From the design "Insígnias dos
//! jogos rápidos" (a 252 × 256 box, its octagons centred on 120, 120).

use std::cell::Cell;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk, pango};

use super::draw::{self, COCKPIT, HULL, alpha, octagon, polygon, star};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Badge {
    FirstEcho,
    EmberMemory,
    EternalEcho,
    FirstFlight,
    CleanBelt,
    Supernova,
}

/// Every game has one of each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Level {
    Debut,
    Mark,
    Legend,
}

impl Badge {
    /// Its key on disk.
    pub fn id(self) -> &'static str {
        match self {
            Self::FirstEcho => "primeiro-eco",
            Self::EmberMemory => "memoria-em-brasa",
            Self::EternalEcho => "eco-eterno",
            Self::FirstFlight => "primeiro-voo",
            Self::CleanBelt => "cinturao-limpo",
            Self::Supernova => "supernova",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::FirstEcho => "Primeiro Eco",
            Self::EmberMemory => "Memória em Brasa",
            Self::EternalEcho => "Eco Eterno",
            Self::FirstFlight => "Primeiro Voo",
            Self::CleanBelt => "Cinturão Limpo",
            Self::Supernova => "Supernova",
        }
    }

    pub fn how(self) -> &'static str {
        match self {
            Self::FirstEcho | Self::FirstFlight => "Jogue a primeira partida",
            Self::EmberMemory => "Repita uma sequência de 30 notas",
            Self::EternalEcho => "Repita uma sequência de 50 notas",
            Self::CleanBelt => "Chegue à onda 10",
            Self::Supernova => "Chegue à onda 20",
        }
    }

    fn level(self) -> Level {
        match self {
            Self::FirstEcho | Self::FirstFlight => Level::Debut,
            Self::EmberMemory | Self::CleanBelt => Level::Mark,
            Self::EternalEcho | Self::Supernova => Level::Legend,
        }
    }

    fn tag(self) -> Option<&'static str> {
        match self {
            Self::FirstEcho | Self::FirstFlight => None,
            Self::EmberMemory => Some("30"),
            Self::EternalEcho => Some("50"),
            Self::CleanBelt => Some("10"),
            Self::Supernova => Some("20"),
        }
    }

    /// Ring and field.
    fn colors(self) -> (u32, u32) {
        match self.level() {
            Level::Debut => (0xff7a1a, 0x14213d),
            Level::Mark => (0x60a5fa, 0x0b1a2e),
            Level::Legend => (0xffd23f, 0x2b0f0f),
        }
    }
}

const BOX_W: f32 = 252.0;
const BOX_H: f32 = 256.0;
const CENTER: f32 = 120.0;
/// Around the piece's centre, with the gap between sectors.
const SECTORS: [&str; 4] = [
    "M120 117L156.8 80.2L120 65L83.2 80.2Z",
    "M123 120L159.8 156.8L175 120L159.8 83.2Z",
    "M120 123L83.2 159.8L120 175L156.8 159.8Z",
    "M117 120L80.2 83.2L65 120L80.2 156.8Z",
];
pub const SECTOR_COLORS: [u32; 4] = [0xff7a1a, 0x3b82f6, 0x3dd68c, 0xffd23f];
const SPARK: &str =
    "M120 107L122.6 117.4L133 120L122.6 122.6L120 133L117.4 122.6L107 120L117.4 117.4Z";
const TAG: &str = "M96 212H144L152 224L144 236H96L88 224Z";

fn path(svg: &str) -> gsk::Path {
    gsk::Path::parse(svg).unwrap_or_else(|_| gsk::PathBuilder::new().to_path())
}

/// The points around the octagon: `(x, y)` in from the tip and beside it,
/// every `step` degrees from `first`.
fn spikes(first: f32, step: f32, tip: f32, (x, y): (f32, f32), closed: bool) -> gsk::Path {
    let builder = gsk::PathBuilder::new();
    let mut angle = first;
    while angle < 360.0 {
        let (sin, cos) = angle.to_radians().sin_cos();
        let at = |x: f32, y: f32| (CENTER + x * cos - y * sin, CENTER - (x * sin + y * cos));
        let (a, b, c) = (at(x, y), at(tip, 0.0), at(x, -y));
        builder.move_to(a.0, a.1);
        builder.line_to(b.0, b.1);
        builder.line_to(c.0, c.1);
        if closed {
            builder.close();
        }
        angle += step;
    }
    builder.to_path()
}

mod imp {
    use super::*;

    pub struct BadgeView {
        pub badge: Cell<Badge>,
        pub earned: Cell<bool>,
        pub size: Cell<i32>,
    }

    impl Default for BadgeView {
        fn default() -> Self {
            Self {
                badge: Cell::new(Badge::FirstEcho),
                earned: Cell::new(false),
                size: Cell::new(40),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for BadgeView {
        const NAME: &'static str = "HarmonyBadge";
        type Type = super::BadgeView;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for BadgeView {}

    impl WidgetImpl for BadgeView {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let size = self.size.get();
            let side = match orientation {
                gtk::Orientation::Horizontal => size,
                _ => (size as f32 * BOX_H / BOX_W).ceil() as i32,
            };
            (side, side, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            let scale = (obj.width() as f32 / BOX_W).min(obj.height() as f32 / BOX_H);
            snapshot.save();
            snapshot.scale(scale, scale);
            snapshot.translate(&graphene::Point::new(6.0, 6.0));
            let badge = self.badge.get();
            if self.earned.get() {
                draw_earned(snapshot, badge);
            } else {
                draw_outline(snapshot, badge);
            }
            if let Some(tag) = badge.tag() {
                let color = if self.earned.get() {
                    alpha(badge.colors().1, 1.0)
                } else {
                    alpha(0xffffff, 0.75)
                };
                obj.draw_tag(snapshot, tag, &color);
            }
            snapshot.restore();
        }
    }
}

glib::wrapper! {
    pub struct BadgeView(ObjectSubclass<imp::BadgeView>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl BadgeView {
    pub fn new(badge: Badge, earned: bool, size: i32) -> Self {
        let view: Self = glib::Object::builder()
            .property("accessible-role", gtk::AccessibleRole::Img)
            .build();
        view.imp().badge.set(badge);
        view.imp().earned.set(earned);
        view.imp().size.set(size);
        view.set_halign(gtk::Align::Center);
        view.set_valign(gtk::Align::Center);
        let (name, how) = (badge.name(), badge.how());
        view.set_tooltip_text(Some(&if earned {
            name.to_owned()
        } else {
            format!("{name}: {}", how.to_lowercase())
        }));
        view.update_property(&[gtk::accessible::Property::Label(&if earned {
            format!("Insígnia {name}")
        } else {
            format!("Insígnia {name}, ainda não conquistada")
        })]);
        view
    }

    fn draw_tag(&self, snapshot: &gtk::Snapshot, tag: &str, color: &gdk::RGBA) {
        let layout = self.create_pango_layout(Some(tag));
        let mut font = pango::FontDescription::new();
        font.set_weight(pango::Weight::Bold);
        font.set_absolute_size(18.0 * f64::from(pango::SCALE));
        layout.set_font_description(Some(&font));
        let (w, h) = layout.pixel_size();
        snapshot.save();
        snapshot.translate(&graphene::Point::new(
            CENTER - w as f32 / 2.0,
            224.0 - h as f32 / 2.0,
        ));
        snapshot.append_layout(&layout, color);
        snapshot.restore();
    }
}

fn draw_earned(snapshot: &gtk::Snapshot, badge: Badge) {
    let (ring, field) = badge.colors();
    let fill = |path: &gsk::Path, color: u32| draw::fill(snapshot, path, color, 1.0);
    let center = (CENTER, CENTER);
    match badge.level() {
        Level::Debut => {}
        Level::Mark => fill(&spikes(45.0, 90.0, 122.0, (95.1, 30.9), true), 0xffffff),
        Level::Legend => fill(&spikes(0.0, 45.0, 124.0, (96.6, 25.9), true), 0xffffff),
    }
    fill(&octagon(center, 112.0, 22.5), 0xffffff);
    fill(&octagon(center, 100.0, 22.5), ring);
    fill(&octagon(center, 88.0, 22.5), field);
    match badge {
        Badge::FirstEcho | Badge::EmberMemory | Badge::EternalEcho => echo_art(snapshot, badge),
        Badge::FirstFlight => first_flight(snapshot),
        Badge::CleanBelt => clean_belt(snapshot),
        Badge::Supernova => supernova(snapshot),
    }
    if badge.tag().is_some() {
        fill(&path(TAG), ring);
        snapshot.append_stroke(&path(TAG), &gsk::Stroke::new(4.0), &alpha(0xffffff, 1.0));
    }
}

/// The four sectors around a spark, all lit but in the first badge.
pub fn sectors(snapshot: &gtk::Snapshot, lit: u8, field: u32, spark: u32) {
    for (i, (sector, color)) in (0..).zip(SECTORS.iter().zip(SECTOR_COLORS)) {
        if i < lit {
            draw::fill(snapshot, &path(sector), color, 1.0);
        } else {
            draw::fill(snapshot, &path(sector), 0xffffff, 0.14);
        }
    }
    let middle = octagon((CENTER, CENTER), 17.0, 22.5);
    draw::fill(snapshot, &middle, field, 1.0);
    draw::fill(snapshot, &path(SPARK), spark, 1.0);
}

fn echo_art(snapshot: &gtk::Snapshot, badge: Badge) {
    let field = badge.colors().1;
    match badge.level() {
        Level::Debut => {
            sectors(snapshot, 1, field, 0xffe066);
            let arc = path("M72.2 72.2L120 52.4L167.8 72.2");
            snapshot.append_stroke(&arc, &gsk::Stroke::new(6.0), &alpha(0xff7a1a, 1.0));
            let arc = path("M64.8 64.8L120 42L175.2 64.8");
            snapshot.append_stroke(&arc, &gsk::Stroke::new(4.0), &alpha(0xff7a1a, 0.5));
        }
        Level::Mark => {
            sectors(snapshot, 4, field, 0xffe066);
            // A trail of embers, brighter as it goes round.
            for i in 0..12u8 {
                let angle = (90.0 - 30.0 * f32::from(i)).to_radians();
                let at = (CENTER + 74.0 * angle.cos(), CENTER - 74.0 * angle.sin());
                let color = SECTOR_COLORS[usize::from(i % 4)];
                let a = 0.25 + 0.75 * f32::from(i) / 11.0;
                draw::fill(snapshot, &diamond(at, 6.0, 6.0), color, a);
            }
        }
        Level::Legend => {
            sectors(snapshot, 4, field, 0xffd23f);
            for (radius, width, a) in [(60.0, 3.0, 0.9), (69.0, 2.5, 0.6), (78.0, 2.0, 0.35)] {
                let wave = octagon((CENTER, CENTER), radius, 0.0);
                snapshot.append_stroke(&wave, &gsk::Stroke::new(width), &alpha(0xffd23f, a));
            }
        }
    }
}

fn diamond((x, y): (f32, f32), w: f32, h: f32) -> gsk::Path {
    polygon(&[(x, y - h), (x + w, y), (x, y + h), (x - w, y)])
}

/// Draws with the ship's own (0, 0) at `(x, y)`.
fn placed(
    snapshot: &gtk::Snapshot,
    (x, y): (f32, f32),
    angle: f32,
    scale: f32,
    draw: impl Fn(&gtk::Snapshot),
) {
    snapshot.save();
    snapshot.translate(&graphene::Point::new(x, y));
    snapshot.rotate(angle);
    snapshot.scale(scale, scale);
    draw(snapshot);
    snapshot.restore();
}

/// Without Vex: badges never show the mascot.
pub fn plain_ship(snapshot: &gtk::Snapshot, trim: u32) {
    draw::ship(snapshot, trim, 1.0);
    draw::fill(snapshot, &polygon(&COCKPIT), 0x1e2a44, 1.0);
}

fn pebbles(snapshot: &gtk::Snapshot, places: &[((f32, f32), f32, f32)]) {
    let pebble = polygon(&[(-7.0, -4.0), (4.0, -7.0), (8.0, 2.0), (-1.0, 7.0)]);
    for (at, angle, scale) in places {
        placed(snapshot, *at, *angle, *scale, |snapshot| {
            draw::fill(snapshot, &pebble, 0x8a93a8, 1.0);
        });
    }
}

/// The ship takes off, among stars.
fn first_flight(snapshot: &gtk::Snapshot) {
    for (at, size, color) in [
        ((78.0, 76.0), 1.0, 0xffe066),
        ((174.0, 156.0), 0.8, 0xffe066),
        ((168.0, 62.0), 0.6, 0xffffff),
    ] {
        let twinkle = star(at, 7.0 * size, 2.5 * size, 4, 90.0);
        draw::fill(snapshot, &twinkle, color, 1.0);
    }
    snapshot.append_stroke(
        &path("M80 175L75 182"),
        &gsk::Stroke::new(4.0),
        &alpha(0xff7a1a, 1.0),
    );
    placed(snapshot, (120.0, 116.0), 35.0, 1.4, |snapshot| {
        plain_ship(snapshot, 0xff7a1a);
    });
}

/// The ship in the middle of a belt in pieces.
fn clean_belt(snapshot: &gtk::Snapshot) {
    let belt = octagon((CENTER, CENTER), 66.0, 0.0);
    let dashes = gsk::Stroke::builder(3.0).dash(&[7.0, 6.0]).build();
    snapshot.append_stroke(&belt, &dashes, &alpha(0x60a5fa, 0.6));
    pebbles(
        snapshot,
        &[
            ((182.0, 97.4), 10.0, 1.0),
            ((147.9, 60.2), 60.0, 0.8),
            ((97.4, 58.0), 110.0, 0.9),
            ((60.2, 92.1), 160.0, 0.7),
            ((58.0, 142.6), 210.0, 1.0),
            ((92.1, 179.8), 260.0, 0.8),
            ((142.6, 182.0), 310.0, 0.9),
            ((179.8, 147.9), 30.0, 0.7),
        ],
    );
    draw::fill(snapshot, &diamond((120.0, 80.0), 4.0, 6.0), 0xff7a1a, 1.0);
    draw::fill(snapshot, &diamond((120.0, 67.0), 2.8, 4.2), 0xffd23f, 1.0);
    placed(snapshot, (120.0, 128.0), 0.0, 1.0, |snapshot| {
        plain_ship(snapshot, 0x60a5fa);
    });
}

/// The ship dark against a star that bursts.
fn supernova(snapshot: &gtk::Snapshot) {
    let center = (CENTER, CENTER);
    for (outer, inner, first, color) in [
        (72.0, 30.0, 90.0, 0xff4d2e),
        (56.0, 24.0, 112.5, 0xff7a1a),
        (38.0, 16.0, 90.0, 0xffd23f),
    ] {
        draw::fill(snapshot, &star(center, outer, inner, 8, first), color, 1.0);
    }
    draw::fill(snapshot, &octagon(center, 14.0, 22.5), 0xffe066, 1.0);
    pebbles(
        snapshot,
        &[
            ((183.0, 94.0), 20.0, 1.0),
            ((94.0, 57.0), 115.0, 0.8),
            ((57.0, 146.0), 200.0, 0.9),
            ((146.0, 183.0), 290.0, 0.75),
        ],
    );
    placed(snapshot, (120.0, 122.0), 0.0, 0.8, |snapshot| {
        draw::fill(snapshot, &polygon(&HULL), 0x2b0f0f, 1.0);
    });
}

fn draw_outline(snapshot: &gtk::Snapshot, badge: Badge) {
    let stroke = gsk::Stroke::builder(5.0).dash(&[10.0, 8.0]).build();
    let color = alpha(0xffffff, 0.6);
    match badge.level() {
        Level::Debut => {}
        Level::Mark => {
            let points = spikes(45.0, 90.0, 122.0, (103.5, 21.3), false);
            snapshot.append_stroke(&points, &stroke, &color);
        }
        Level::Legend => {
            let points = spikes(0.0, 45.0, 124.0, (103.5, 19.4), false);
            snapshot.append_stroke(&points, &stroke, &color);
        }
    }
    let edge = octagon((CENTER, CENTER), 112.0, 22.5);
    snapshot.append_stroke(&edge, &stroke, &color);
    if badge.tag().is_some() {
        let tag = path(TAG);
        draw::fill(snapshot, &tag, 0x1c1d22, 1.0);
        snapshot.append_stroke(&tag, &gsk::Stroke::new(5.0), &color);
    }
}
