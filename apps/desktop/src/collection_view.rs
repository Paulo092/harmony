//! The collection on screen ([`crate::collection`] keeps it): a row of the
//! home page with the last cards fanned out, and the collection's page,
//! with the cards held like a hand of cards around the one in front, what is known of
//! it, and every card below.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};
use harmony_protocol::ProfilePart;

use crate::card::{HoloCard, Look, MARGIN};
use crate::collection::{self, Collected};
use crate::widgets::{DEFAULT_ACCENT, label, mix, paragraph, rgba};

thread_local! {
    /// Pictures already decoded, by hash: the same picture is on several
    /// cards at once (fan, shelf, grid).
    static DECODED: RefCell<HashMap<String, gdk::Paintable>> = RefCell::default();
}

async fn decoded(
    sha: Option<String>,
    bytes: impl FnOnce() -> Option<glib::Bytes>,
    part: ProfilePart,
) -> Option<gdk::Paintable> {
    let sha = sha?;
    if let Some(done) = DECODED.with_borrow(|d| d.get(&sha).cloned()) {
        return Some(done);
    }
    let picture = crate::faces::picture(part, bytes()?).await?;
    DECODED.with_borrow_mut(|d| d.insert(sha, picture.clone()));
    Some(picture)
}

/// `card` as a card widget; its pictures come once decoded.
fn card_widget(card: &Collected, place: Option<(usize, usize)>, scale: f32) -> HoloCard {
    let look = Look {
        name: card.name.clone(),
        color: card.color,
        number: card.number,
        holo: card.holo,
        art: None,
        backdrop: None,
        place,
    };
    let widget = HoloCard::new(look.clone(), scale);
    let (avatar, banner) = card.pictures();
    let (avatar, banner) = (avatar.map(str::to_owned), banner.map(str::to_owned));
    if avatar.is_some() || banner.is_some() {
        let weak = widget.downgrade();
        let card = card.clone();
        glib::spawn_future_local(async move {
            let art = decoded(avatar, || card.avatar(), ProfilePart::Avatar).await;
            let backdrop = decoded(banner, || card.banner(), ProfilePart::Banner).await;
            if let Some(widget) = weak.upgrade() {
                widget.set_look(Look {
                    art,
                    backdrop,
                    ..look
                });
            }
        });
    }
    widget
}

/// "Novo", over a card not looked at yet.
fn new_badge() -> gtk::Label {
    let badge = label("Novo", &["harmony-new-badge"]);
    badge.set_halign(gtk::Align::End);
    badge.set_valign(gtk::Align::Start);
    badge
}

/// Empty places for cards, dashed, with a "?".
fn empty_slot(width: i32, height: i32) -> gtk::Box {
    let slot = gtk::Box::builder()
        .width_request(width)
        .height_request(height)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .css_classes(["harmony-card-slot"])
        .build();
    let mark = label("?", &[]);
    mark.set_hexpand(true);
    mark.set_vexpand(true);
    slot.append(&mark);
    slot
}

// -------------------------------------------------------------- the fan ----

mod fan_imp {
    use super::*;

    #[derive(Default)]
    pub struct Fan {
        /// Newest first.
        pub cards: RefCell<Vec<gtk::Widget>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Fan {
        const NAME: &'static str = "HarmonyCardFan";
        type Type = super::Fan;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Fan {
        fn dispose(&self) {
            for card in self.cards.take() {
                card.unparent();
            }
        }
    }

    impl WidgetImpl for Fan {
        fn measure(&self, orientation: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            let size = match orientation {
                gtk::Orientation::Horizontal => 134,
                _ => 84,
            };
            (size, size, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _: i32) {
            // The newest in front, straight; the others behind, leaning
            // out to each side, turning around their bottom.
            const SLOTS: [(f32, f32); 3] = [(0.0, 0.0), (-14.0, -24.0), (14.0, 24.0)];
            // Where the bottoms meet: the fan as a whole (from the front
            // card's top to the lowest corner of those behind) in the
            // middle of the height.
            let card_h = crate::card::CARD_H * FAN_SCALE;
            let below = (SLOTS[1].1.abs() / 2.0) * SLOTS[1].0.abs().to_radians().sin();
            let pivot = (height as f32 + card_h - below) / 2.0;
            for (card, (angle, x)) in self.cards.borrow().iter().zip(SLOTS) {
                let (_, w, _, _) = card.measure(gtk::Orientation::Horizontal, -1);
                let (_, h, _, _) = card.measure(gtk::Orientation::Vertical, -1);
                // The room around the card for its tilt, scaled with it.
                let margin = MARGIN * (h as f32 / (crate::card::CARD_H + 2.0 * MARGIN));
                let transform = gsk::Transform::new()
                    .translate(&graphene::Point::new(
                        width as f32 / 2.0 + x,
                        pivot + margin,
                    ))
                    .rotate(angle)
                    .translate(&graphene::Point::new(-w as f32 / 2.0, -h as f32));
                card.allocate(w, h, -1, Some(transform));
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            for card in self.cards.borrow().iter().rev() {
                obj.snapshot_child(card, snapshot);
            }
        }
    }
}

glib::wrapper! {
    pub struct Fan(ObjectSubclass<fan_imp::Fan>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Fan {
    /// The last three of `cards` (in the order met), or an empty place.
    fn new(cards: &[Collected]) -> Self {
        let fan: Self = glib::Object::new();
        let mut shown: Vec<gtk::Widget> = cards
            .iter()
            .rev()
            .take(3)
            .map(|c| {
                let card = card_widget(c, None, FAN_SCALE);
                card.set_can_target(false);
                card.set_sway(true);
                card.upcast()
            })
            .collect();
        if shown.is_empty() {
            shown.push(empty_slot(51, 71).upcast());
        }
        for card in &shown {
            card.set_parent(&fan);
        }
        fan.imp().cards.replace(shown);
        fan
    }
}

/// The home page's way into the collection: the last cards fanned out,
/// how many there are, and "Novo" when some were not looked at yet. Up to
/// date whenever it shows.
pub(crate) fn home_entry(nav: &adw::NavigationView) -> gtk::ListBox {
    let content = gtk::Box::builder()
        .spacing(16)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(16)
        .margin_end(12)
        .build();
    // Behind it, the colors of the cards in the fan.
    let tint = Tint::default();
    let back = gtk::Overlay::builder().child(&tint).build();
    back.add_overlay(&content);
    back.set_measure_overlay(&content, true);
    let row = gtk::ListBoxRow::builder()
        .child(&back)
        .activatable(true)
        .css_classes(["harmony-collection-entry"])
        .build();
    row.update_property(&[gtk::accessible::Property::Label("Coleção de cartões")]);
    let fill = {
        let content = content.clone();
        move || {
            while let Some(child) = content.first_child() {
                content.remove(&child);
            }
            let cards = collection::all();
            tint.set_colors(
                cards
                    .iter()
                    .rev()
                    .take(3)
                    .map(|c| c.color.unwrap_or(DEFAULT_ACCENT))
                    .collect(),
            );
            content.append(&Fan::new(&cards));
            let texts = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .valign(gtk::Align::Center)
                .hexpand(true)
                .spacing(2)
                .build();
            texts.append(&label("Coleção", &["title-4"]));
            texts.append(&label(
                &match cards.len() {
                    0 => "Os cartões de quem você encontra nas salas".to_owned(),
                    1 => "1 cartão".to_owned(),
                    n => format!("{n} cartões"),
                },
                &["harmony-muted"],
            ));
            content.append(&texts);
            let fresh = cards.iter().filter(|c| !c.seen).count();
            if fresh > 0 {
                let badge = label(
                    &if fresh == 1 {
                        "1 novo".to_owned()
                    } else {
                        format!("{fresh} novos")
                    },
                    &["harmony-new-badge"],
                );
                badge.set_valign(gtk::Align::Center);
                content.append(&badge);
            }
            let next = gtk::Image::from_icon_name("go-next-symbolic");
            next.add_css_class("harmony-muted");
            content.append(&next);
        }
    };
    fill();
    row.connect_map(move |_| fill());
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .overflow(gtk::Overflow::Hidden)
        .build();
    list.append(&row);
    list.connect_row_activated({
        let nav = nav.clone();
        move |_, _| nav.push(&page())
    });
    list
}

mod tint_imp {
    use super::*;

    #[derive(Default)]
    pub struct Tint {
        /// Newest first; none: no color.
        pub colors: RefCell<Vec<u32>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Tint {
        const NAME: &'static str = "HarmonyCollectionTint";
        type Type = super::Tint;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Tint {}

    impl WidgetImpl for Tint {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let colors = self.colors.borrow();
            if colors.is_empty() {
                return;
            }
            let obj = self.obj();
            let (w, h) = (obj.width() as f32, obj.height() as f32);
            let color = |i: usize, a: f32| {
                let mut c = rgba(colors[i.min(colors.len() - 1)]);
                c.set_alpha(a);
                c
            };
            // Strong under the fan, fading out under the text.
            snapshot.append_linear_gradient(
                &graphene::Rect::new(0.0, 0.0, w, h),
                &graphene::Point::new(0.0, 0.0),
                &graphene::Point::new(w, h * 0.3),
                &[
                    gsk::ColorStop::new(0.0, color(1, 0.42)),
                    gsk::ColorStop::new(0.18, color(0, 0.34)),
                    gsk::ColorStop::new(0.4, color(2, 0.16)),
                    gsk::ColorStop::new(0.85, color(2, 0.0)),
                ],
            );
        }
    }
}

glib::wrapper! {
    pub struct Tint(ObjectSubclass<tint_imp::Tint>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for Tint {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl Tint {
    /// The colors to show, newest first.
    fn set_colors(&self, colors: Vec<u32>) {
        self.imp().colors.replace(colors);
        self.queue_draw();
    }
}

// ------------------------------------------------------------- the glow ----

mod glow_imp {
    use super::*;

    #[derive(Default)]
    pub struct Glow {
        pub from: Cell<u32>,
        pub to: Cell<u32>,
        /// 0 to 1, from `from` to `to`.
        pub shown: Cell<f32>,
        pub tick: RefCell<Option<gtk::TickCallbackId>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Glow {
        const NAME: &'static str = "HarmonyCollectionGlow";
        type Type = super::Glow;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Glow {}

    impl WidgetImpl for Glow {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            let (w, h) = (obj.width() as f32, obj.height() as f32);
            let all = graphene::Rect::new(0.0, 0.0, w, h);
            let color = mix(self.from.get(), self.to.get(), f64::from(self.shown.get()));
            snapshot.append_color(&rgba(0x131418), &all);
            let light = |a: f32| {
                let mut c = rgba(color);
                c.set_alpha(a);
                c
            };
            let radius = w.max(h) * 0.55;
            snapshot.append_radial_gradient(
                &all,
                &graphene::Point::new(w / 2.0, h * 0.28),
                radius,
                radius * 0.8,
                0.0,
                1.0,
                &[
                    gsk::ColorStop::new(0.0, light(0.42)),
                    gsk::ColorStop::new(0.55, light(0.12)),
                    gsk::ColorStop::new(1.0, light(0.0)),
                ],
            );
        }
    }
}

glib::wrapper! {
    pub struct Glow(ObjectSubclass<glow_imp::Glow>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Glow {
    fn new() -> Self {
        let glow: Self = glib::Object::new();
        glow.imp().from.set(DEFAULT_ACCENT);
        glow.imp().to.set(DEFAULT_ACCENT);
        glow.imp().shown.set(1.0);
        glow
    }

    /// Moves to `color` in a moment.
    fn set_color(&self, color: u32) {
        let imp = self.imp();
        let now = mix(imp.from.get(), imp.to.get(), f64::from(imp.shown.get()));
        imp.from.set(now);
        imp.to.set(color);
        imp.shown.set(0.0);
        if imp.tick.borrow().is_some() {
            return;
        }
        let id = self.add_tick_callback(|glow, _| {
            let imp = glow.imp();
            let shown = (imp.shown.get() + 0.06).min(1.0);
            imp.shown.set(shown);
            glow.queue_draw();
            if shown >= 1.0 {
                imp.tick.replace(None);
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
        imp.tick.replace(Some(id));
    }
}

// ------------------------------------------------------------ the shelf ----

/// Told the index of the card in front.
type FrontWatcher = Box<dyn Fn(usize)>;

/// Size of the card in front.
const FRONT_SCALE: f32 = 0.92;
/// The size of the cards in the home page's fan.
const FAN_SCALE: f32 = 0.17;

/// Degrees between two cards of the hand.
const HAND_ANGLE: f32 = 11.0;
/// Room under the front card for the hand's lower ends.
const HAND_DROP: i32 = 70;
/// How many cards show on each side of the front one.
const SIDE_CARDS: f32 = 2.0;

mod shelf_imp {
    use super::*;

    #[derive(Default)]
    pub struct Shelf {
        pub cards: RefCell<Vec<HoloCard>>,
        /// Where the shelf is now (a card's index, between two while
        /// turning) and where it goes.
        pub position: Cell<f32>,
        pub target: Cell<usize>,
        pub turning: Cell<bool>,
        /// Told the index of the card in front when it changes.
        pub on_front: RefCell<Vec<FrontWatcher>>,
        /// Horizontal scrolling not yet turned into a step.
        pub scrolled: Cell<f64>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Shelf {
        const NAME: &'static str = "HarmonyCardShelf";
        type Type = super::Shelf;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Shelf {
        fn dispose(&self) {
            for card in self.cards.take() {
                card.unparent();
            }
        }
    }

    impl WidgetImpl for Shelf {
        fn measure(&self, orientation: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            let front = self.cards.borrow().first().map_or((0, 0), |card| {
                (
                    card.measure(gtk::Orientation::Horizontal, -1).1,
                    card.measure(gtk::Orientation::Vertical, -1).1,
                )
            });
            match orientation {
                gtk::Orientation::Horizontal => (front.0, front.0 * 3, -1, -1),
                _ => (front.1 + HAND_DROP, front.1 + HAND_DROP, -1, -1),
            }
        }

        fn size_allocate(&self, width: i32, _height: i32, _: i32) {
            let position = self.position.get();
            // A hand of cards: the front one in the middle, the others
            // fanned out along an arc under it, leaning out and lower.
            for (i, card) in self.cards.borrow().iter().enumerate() {
                let d = i as f32 - position;
                let far = d.abs();
                if far > SIDE_CARDS + 0.5 {
                    card.set_child_visible(false);
                    continue;
                }
                card.set_child_visible(true);
                let near = far.min(1.0);
                let beyond = (far - 1.0).max(0.0);
                let (_, w, _, _) = card.measure(gtk::Orientation::Horizontal, -1);
                let (_, h, _, _) = card.measure(gtk::Orientation::Vertical, -1);
                let angle = d.clamp(-2.5, 2.5) * HAND_ANGLE;
                let radius = h as f32 * 1.7;
                let rad = angle.to_radians();
                let (x, y) = (radius * rad.sin(), radius * (1.0 - rad.cos()) + 10.0 * near);
                let scale = 1.0 - 0.14 * near - 0.06 * beyond;
                // Darker, not see-through (see `HoloCard::set_dim`).
                let dim = 0.22 * near + 0.2 * beyond;
                card.set_dim(dim.min(0.85));
                let transform = gsk::Transform::new()
                    .translate(&graphene::Point::new(
                        width as f32 / 2.0 + x,
                        h as f32 / 2.0 + y,
                    ))
                    .rotate(angle)
                    .scale(scale, scale)
                    .translate(&graphene::Point::new(-w as f32 / 2.0, -h as f32 / 2.0));
                card.allocate(w, h, -1, Some(transform));
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            // The far ones first: the front card on top.
            let position = self.position.get();
            let cards = self.cards.borrow();
            let mut order: Vec<(f32, &HoloCard)> = cards
                .iter()
                .enumerate()
                .map(|(i, c)| ((i as f32 - position).abs(), c))
                .filter(|(far, _)| *far <= SIDE_CARDS + 0.5)
                .collect();
            order.sort_by(|a, b| b.0.total_cmp(&a.0));
            let obj = self.obj();
            for (_, card) in order {
                obj.snapshot_child(card, snapshot);
            }
        }
    }
}

glib::wrapper! {
    pub struct Shelf(ObjectSubclass<shelf_imp::Shelf>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Shelf {
    fn new(cards: &[Collected], front: usize, on_front: impl Fn(usize) + 'static) -> Self {
        let shelf: Self = glib::Object::builder()
            .property("overflow", gtk::Overflow::Visible)
            .build();
        let total = cards.len();
        let widgets: Vec<HoloCard> = cards
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let card = card_widget(c, Some((i + 1, total)), FRONT_SCALE);
                card.set_parent(&shelf);
                // A card beside the front one comes to the front.
                let click = gtk::GestureClick::new();
                click.connect_released({
                    let shelf = shelf.downgrade();
                    move |_, _, _, _| {
                        if let Some(shelf) = shelf.upgrade() {
                            shelf.go(i);
                        }
                    }
                });
                card.add_controller(click);
                card
            })
            .collect();
        let imp = shelf.imp();
        imp.cards.replace(widgets);
        imp.on_front.replace(vec![Box::new(on_front)]);
        let front = front.min(total.saturating_sub(1));
        imp.position.set(front as f32);
        imp.target.set(front);

        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::HORIZONTAL);
        scroll.connect_scroll({
            let shelf = shelf.downgrade();
            move |_, dx, _| {
                let Some(shelf) = shelf.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                let imp = shelf.imp();
                let scrolled = imp.scrolled.get() + dx;
                if scrolled.abs() >= 1.0 {
                    imp.scrolled.set(0.0);
                    shelf.step(if scrolled > 0.0 { 1 } else { -1 });
                } else {
                    imp.scrolled.set(scrolled);
                }
                glib::Propagation::Stop
            }
        });
        shelf.add_controller(scroll);
        shelf.show_front();
        shelf
    }

    fn len(&self) -> usize {
        self.imp().cards.borrow().len()
    }

    /// One card to the right (`1`) or to the left (`-1`).
    fn step(&self, by: isize) {
        let target = self.imp().target.get().saturating_add_signed(by);
        if target < self.len() {
            self.go(target);
        }
    }

    /// Turns until card `index` is in front.
    fn go(&self, index: usize) {
        let imp = self.imp();
        if index >= self.len() || index == imp.target.get() {
            return;
        }
        imp.target.set(index);
        self.show_front();
        if imp.turning.replace(true) {
            return;
        }
        self.add_tick_callback(|shelf, _| {
            let imp = shelf.imp();
            let (now, to) = (imp.position.get(), imp.target.get() as f32);
            let next = now + (to - now) * 0.16;
            let done = (to - next).abs() < 0.002;
            imp.position.set(if done { to } else { next });
            shelf.queue_allocate();
            shelf.queue_draw();
            if done {
                imp.turning.set(false);
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
    }

    /// The front card: the only one that moves by itself and takes the
    /// mouse first; told to whoever follows.
    fn show_front(&self) {
        let imp = self.imp();
        let front = imp.target.get();
        for (i, card) in imp.cards.borrow().iter().enumerate() {
            card.set_sway(i == front);
            card.set_cursor_from_name((i != front).then_some("pointer"));
        }
        // Last among its siblings: picked first under the mouse.
        if let Some(card) = imp.cards.borrow().get(front) {
            card.insert_before(self, None::<&gtk::Widget>);
        }
        for on_front in imp.on_front.borrow().iter() {
            on_front(front);
        }
    }

    /// Calls `f` with the card in front, now and whenever it changes.
    fn connect_front(&self, f: impl Fn(usize) + 'static) {
        f(self.imp().target.get());
        self.imp().on_front.borrow_mut().push(Box::new(f));
    }
}

// ------------------------------------------------------------- the page ----

/// "3º", "12º".
fn ordinal(n: usize) -> String {
    format!("{n}º")
}

/// The collection's page.
pub(crate) fn page() -> adw::NavigationPage {
    let glow = Glow::new();
    let body = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .build();
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&body)
        .build();
    let header = adw::HeaderBar::new();
    let view = adw::ToolbarView::builder()
        .top_bar_style(adw::ToolbarStyle::Flat)
        .content(&scroller)
        .build();
    view.add_top_bar(&header);
    let stage = gtk::Overlay::builder().child(&glow).build();
    stage.add_overlay(&view);
    let page = adw::NavigationPage::builder()
        .title("Coleção")
        .tag("collection")
        .child(&stage)
        .css_classes(["harmony-collection"])
        .build();
    let shelf: Rc<RefCell<Option<Shelf>>> = Rc::default();
    fill(&body, &glow, &scroller, &shelf, 0);

    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed(move |_, key, _, _| {
        let by = match key {
            gdk::Key::Left => -1,
            gdk::Key::Right => 1,
            _ => return glib::Propagation::Proceed,
        };
        if let Some(shelf) = shelf.borrow().as_ref() {
            shelf.step(by);
        }
        glib::Propagation::Stop
    });
    page.add_controller(keys);
    page
}

/// Fills the page with the collection as it is now, `front` in front.
fn fill(
    body: &gtk::Box,
    glow: &Glow,
    scroller: &gtk::ScrolledWindow,
    shelf_slot: &Rc<RefCell<Option<Shelf>>>,
    front: usize,
) {
    while let Some(child) = body.first_child() {
        body.remove(&child);
    }
    let cards = collection::all();
    if cards.is_empty() {
        shelf_slot.replace(None);
        glow.set_color(DEFAULT_ACCENT);
        let slots = gtk::Box::builder()
            .spacing(18)
            .halign(gtk::Align::Center)
            .margin_top(48)
            .build();
        for _ in 0..3 {
            slots.append(&empty_slot(150, 210));
        }
        body.append(&slots);
        let title = label("Nenhum cartão ainda", &["title-1"]);
        title.set_halign(gtk::Align::Center);
        title.set_margin_top(28);
        body.append(&title);
        let text = paragraph(
            "Entre numa sala com alguém para ganhar o primeiro cartão. O seu você monta \
             em “Editar perfil”, na aba Cartão.",
            &["harmony-muted"],
        );
        text.set_justify(gtk::Justification::Center);
        text.set_halign(gtk::Align::Center);
        text.set_max_width_chars(48);
        text.set_margin_top(8);
        body.append(&text);
        return;
    }
    let total = cards.len();

    // What is known of the front card.
    let name = label("", &["title-1"]);
    let meta = label("", &["harmony-muted"]);
    let bio = paragraph("", &["harmony-profile-bio"]);
    bio.set_justify(gtk::Justification::Center);
    bio.set_max_width_chars(48);
    let remove = gtk::Button::builder()
        .label("Tirar da coleção")
        .halign(gtk::Align::Center)
        .margin_top(6)
        .css_classes(["flat", "harmony-danger-flat"])
        .build();
    let info = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .halign(gtk::Align::Center)
        .margin_bottom(28)
        .build();
    for widget in [
        name.upcast_ref::<gtk::Widget>(),
        meta.upcast_ref(),
        bio.upcast_ref(),
    ] {
        widget.set_halign(gtk::Align::Center);
        info.append(widget);
    }
    info.append(&remove);

    // Every card, small; "Novo" on the ones not looked at.
    let grid = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(true)
        .max_children_per_line(8)
        .column_spacing(2)
        .row_spacing(2)
        .halign(gtk::Align::Center)
        .margin_start(16)
        .margin_end(16)
        .margin_bottom(24)
        .build();
    let mut badges = Vec::with_capacity(total);
    let shelf_cell: Rc<RefCell<Option<Shelf>>> = shelf_slot.clone();
    for (i, card) in cards.iter().enumerate() {
        let thumb = card_widget(card, Some((i + 1, total)), 0.34);
        thumb.set_cursor_from_name(Some("pointer"));
        thumb.set_tooltip_text(Some(&card.name));
        let overlay = gtk::Overlay::builder().child(&thumb).build();
        let badge = new_badge();
        badge.set_margin_top(14);
        badge.set_margin_end(10);
        badge.set_visible(!card.seen);
        overlay.add_overlay(&badge);
        badges.push(badge);
        let click = gtk::GestureClick::new();
        click.connect_released({
            let (shelf, scroller) = (shelf_cell.clone(), scroller.clone());
            move |_, _, _, _| {
                if let Some(shelf) = shelf.borrow().as_ref() {
                    shelf.go(i);
                }
                // After GTK is done showing the clicked card.
                let scroller = scroller.clone();
                glib::idle_add_local_once(move || scroller.vadjustment().set_value(0.0));
            }
        });
        thumb.add_controller(click);
        grid.append(&overlay);
        if let Some(child) = overlay.parent() {
            child.set_focusable(false);
        }
    }

    let on_front = {
        let cards = cards.clone();
        let (name, meta, bio, glow) = (name.clone(), meta.clone(), bio.clone(), glow.clone());
        let remove = remove.clone();
        let removing: Rc<Cell<usize>> = Rc::default();
        let handler: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::default();
        let (body, scroller, shelf_slot) = (body.clone(), scroller.clone(), shelf_slot.clone());
        move |i: usize| {
            let Some(card) = cards.get(i) else {
                return;
            };
            name.set_label(&card.name);
            let mut parts = Vec::new();
            if let Some(number) = card.number {
                parts.push(format!("#{number}"));
            }
            parts.push(format!("{} da coleção", ordinal(i + 1)));
            if let Some(date) =
                glib::DateTime::from_unix_local(i64::try_from(card.met).unwrap_or(0))
                    .ok()
                    .filter(|_| card.met > 0)
                    .and_then(|d| d.format("%d/%m/%Y").ok())
            {
                parts.push(format!("desde {date}"));
            }
            meta.set_label(&parts.join("  ·  "));
            bio.set_label(&card.bio);
            bio.set_visible(!card.bio.is_empty());
            glow.set_color(card.color.unwrap_or(DEFAULT_ACCENT));
            if !card.seen {
                collection::see(&card.id);
                if let Some(badge) = badges.get(i) {
                    badge.set_visible(false);
                }
            }
            removing.set(i);
            // One handler, for the card in front now.
            if handler.borrow().is_none() {
                let id = remove.connect_clicked({
                    let (cards, removing) = (cards.clone(), removing.clone());
                    let (body, glow, scroller, shelf_slot) = (
                        body.clone(),
                        glow.clone(),
                        scroller.clone(),
                        shelf_slot.clone(),
                    );
                    move |_| {
                        let i = removing.get();
                        if let Some(card) = cards.get(i) {
                            collection::forget(&card.id);
                            // Rebuilt after this click is over.
                            let (body, glow, scroller, shelf_slot) = (
                                body.clone(),
                                glow.clone(),
                                scroller.clone(),
                                shelf_slot.clone(),
                            );
                            glib::idle_add_local_once(move || {
                                fill(&body, &glow, &scroller, &shelf_slot, i.saturating_sub(1));
                            });
                        }
                    }
                });
                handler.replace(Some(id));
            }
        }
    };
    let shelf = Shelf::new(&cards, front, on_front);
    shelf.set_margin_top(4);
    shelf_slot.replace(Some(shelf.clone()));

    // Arrows each side of the shelf.
    let arrows = gtk::Overlay::builder().child(&shelf).build();
    for (icon, by, side, tip) in [
        (
            "go-previous-symbolic",
            -1,
            gtk::Align::Start,
            "Cartão anterior",
        ),
        ("go-next-symbolic", 1, gtk::Align::End, "Próximo cartão"),
    ] {
        let button = gtk::Button::builder()
            .icon_name(icon)
            .tooltip_text(tip)
            .halign(side)
            .valign(gtk::Align::Center)
            .margin_start(16)
            .margin_end(16)
            .css_classes(["circular", "osd", "harmony-shelf-arrow"])
            .build();
        button.connect_clicked({
            let shelf = shelf.downgrade();
            move |_| {
                if let Some(shelf) = shelf.upgrade() {
                    shelf.step(by);
                }
            }
        });
        // None past the ends.
        shelf.connect_front({
            let button = button.downgrade();
            move |front| {
                if let Some(button) = button.upgrade() {
                    button.set_visible(if by < 0 { front > 0 } else { front + 1 < total });
                }
            }
        });
        arrows.add_overlay(&button);
    }
    body.append(&arrows);
    body.append(&info);
    let heading = label(
        &if total == 1 {
            "1 cartão".to_owned()
        } else {
            format!("Todos os {total} cartões")
        },
        &["heading", "harmony-muted"],
    );
    heading.set_halign(gtk::Align::Center);
    heading.set_margin_bottom(4);
    body.append(&heading);
    body.append(&grid);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinals() {
        assert_eq!(ordinal(3), "3º");
    }
}
