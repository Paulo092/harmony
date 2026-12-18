//! How people look: the round avatar (their picture, or the name's
//! initial), the profile card with banner, picture and text, and animated
//! pictures (GIF), which move only while a Harmony window is in front.
//!
//! Every avatar on screen registers here, so a picture that arrives (or a
//! name that changes) shows everywhere at once.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant, SystemTime};

use adw::prelude::*;
use gtk::glib::subclass::prelude::ObjectSubclassIsExt;
use gtk::{gdk, gdk_pixbuf, gio, glib};
use harmony_media::game::Playing;
use harmony_media::profile::Profile;
use harmony_media::session::VoiceEvent;
use harmony_media::voice::Speaker;
use harmony_protocol::{Card, PeerId, ProfilePart, Track, check_game_cover, check_profile_image};

use crate::card::Look;

use crate::widgets::{initial, label, paragraph, person_color, readable, text_on};

/// Widest text line on a profile card, in average characters: the card is
/// 300 pixels wide.
const MAX_CARD_TEXT_CHARS: i32 = 24;
/// Shortest pause between frames: some GIFs say 0.
const MIN_FRAME_DELAY: Duration = Duration::from_millis(20);
/// How often a paused animation checks whether to move again.
const PAUSED_CHECK: Duration = Duration::from_millis(500);

/// Whose face.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Who {
    Me,
    Peer(PeerId),
}

impl From<Option<PeerId>> for Who {
    fn from(peer: Option<PeerId>) -> Self {
        peer.map_or(Self::Me, Self::Peer)
    }
}

#[derive(Default)]
struct Face {
    name: String,
    bio: String,
    color: Option<u32>,
    /// Their collectible card (from 1.3).
    card: Option<Card>,
    avatar: Option<gdk::Paintable>,
    /// The same picture for the room's sidebar, where an animation may
    /// move only while the person speaks; its own copy, so the card and
    /// the chat keep moving.
    voice_avatar: Option<gdk::Paintable>,
    banner: Option<gdk::Paintable>,
    /// The bytes the pictures came from, so the same picture is not
    /// decoded again.
    avatar_bytes: Option<glib::Bytes>,
    banner_bytes: Option<glib::Bytes>,
    /// Counts changes to what shows: profiles and decoded pictures.
    generation: u64,
    /// Speaking now (the sidebar's avatar may move only then).
    speaking: bool,
    /// Avatars on screen; `true`: one of the sidebar's.
    avatars: Vec<(glib::WeakRef<gtk::Box>, bool)>,
    /// Names in the chat, shown in the profile's colour.
    names: Vec<glib::WeakRef<gtk::Widget>>,
    /// The game they play now, since when, and its cover.
    game: Option<String>,
    game_started: Option<Instant>,
    game_cover: Option<gdk::Paintable>,
    game_cover_bytes: Option<glib::Bytes>,
    /// The song they listen to now.
    music: Option<Track>,
}

impl Face {
    fn image(&self, follows_voice: bool) -> Option<gdk::Paintable> {
        if follows_voice {
            self.voice_avatar.clone()
        } else {
            self.avatar.clone()
        }
    }
}

thread_local! {
    static FACES: RefCell<HashMap<Who, Face>> = RefCell::default();
    static COLORS: RefCell<(Option<gtk::CssProvider>, HashSet<u32>)> = RefCell::default();
}

fn with_face<R>(who: Who, f: impl FnOnce(&mut Face) -> R) -> R {
    FACES.with_borrow_mut(|faces| f(faces.entry(who).or_default()))
}

// -------------------------------------------------------------- avatar ----

/// A round avatar: the picture of `who`'s profile, or the initial of
/// `name` in their colour. Follows later changes of either.
pub(crate) fn avatar(who: Who, name: &str, size: i32) -> gtk::Box {
    make_avatar(who, name, size, false)
}

/// An avatar for the room's sidebar (the list and our own bar): with
/// "Fotos animadas só se mexem quando a pessoa fala" on, an animated
/// picture moves only while `who` speaks.
pub(crate) fn voice_avatar(who: Who, name: &str, size: i32) -> gtk::Box {
    make_avatar(who, name, size, true)
}

fn make_avatar(who: Who, name: &str, size: i32, follows_voice: bool) -> gtk::Box {
    let initial = gtk::Label::builder()
        .label(initial(name))
        .hexpand(true)
        .vexpand(true)
        .build();
    let picture = Cover::new(size, size);
    picture.set_visible(false);
    // The initial expands to fill the circle; set here so that does not
    // spread to the rows around it (without a picture, a row of the
    // sidebar took all the height).
    let root = gtk::Box::builder()
        .width_request(size)
        .height_request(size)
        .hexpand(false)
        .vexpand(false)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .overflow(gtk::Overflow::Hidden)
        .css_classes(["harmony-avatar"])
        .build();
    if let Who::Peer(peer) = who {
        root.add_css_class(&person_color(peer));
    }
    root.append(&initial);
    root.append(&picture);
    let image = with_face(who, |face| {
        if face.name.is_empty() {
            face.name = name.to_owned();
        }
        face.avatars.retain(|(w, _)| w.upgrade().is_some());
        face.avatars.push((root.downgrade(), follows_voice));
        (face.image(follows_voice), face.color)
    });
    let (image, color) = image;
    show_avatar(&root, None, image.as_ref());
    tint(&root, color);
    root
}

/// Puts the initial of `name` (when given) and the picture in `root`.
fn show_avatar(root: &gtk::Box, name: Option<&str>, image: Option<&gdk::Paintable>) {
    let Some(initial) = root.first_child().and_downcast::<gtk::Label>() else {
        return;
    };
    let Some(picture) = root.last_child().and_downcast::<Cover>() else {
        return;
    };
    if let Some(name) = name {
        initial.set_label(&self::initial(name));
    }
    picture.set_paintable(image.cloned());
    picture.set_visible(image.is_some());
    initial.set_visible(image.is_none());
}

fn refresh(who: Who) {
    let (name, color, avatars, names) = with_face(who, |face| {
        face.avatars.retain(|(w, _)| w.upgrade().is_some());
        face.names.retain(|w| w.upgrade().is_some());
        (
            face.name.clone(),
            face.color,
            face.avatars
                .iter()
                .filter_map(|(w, voice)| Some((w.upgrade()?, face.image(*voice))))
                .collect::<Vec<_>>(),
            face.names
                .iter()
                .filter_map(|w| w.upgrade())
                .collect::<Vec<_>>(),
        )
    });
    for (root, image) in avatars {
        show_avatar(&root, Some(&name), image.as_ref());
        tint(&root, color);
    }
    for name in names {
        tint(&name, color);
    }
}

/// Shows `who`'s name in `label` in their profile's colour, now and when
/// it changes.
pub(crate) fn tint_name(who: Who, label: &impl IsA<gtk::Widget>) {
    let color = with_face(who, |face| {
        face.names.retain(|w| w.upgrade().is_some());
        face.names
            .push(label.upcast_ref::<gtk::Widget>().downgrade());
        face.color
    });
    tint(label, color);
}

/// Gives `widget` the class of `color`, or none (back to the room's
/// palette, or the accent for us).
fn tint(widget: &impl IsA<gtk::Widget>, color: Option<u32>) {
    let wanted = color.map(color_class);
    for class in widget.css_classes() {
        if class.starts_with(TINT) && Some(class.as_str()) != wanted.as_deref() {
            widget.remove_css_class(&class);
        }
    }
    if let Some(class) = wanted {
        widget.add_css_class(&class);
    }
}

/// What `who` is called, as far as known (empty before they joined).
pub(crate) fn name(who: Who) -> String {
    with_face(who, |face| face.name.clone())
}

/// `who` is now called `name`.
pub(crate) fn set_name(who: Who, name: &str) {
    let changed = with_face(who, |face| {
        let changed = face.name != name;
        face.name = name.to_owned();
        changed
    });
    if changed {
        refresh(who);
    }
}

/// `who`'s profile: text now, pictures once decoded.
pub(crate) fn set_profile(who: Who, profile: &Profile) {
    let (decode_avatar, decode_banner) = with_face(who, |face| {
        face.generation += 1;
        face.bio = profile.bio.clone();
        face.color = profile.color;
        face.card = profile.card.clone();
        let decode_avatar = face.avatar_bytes != profile.avatar;
        let decode_banner = face.banner_bytes != profile.banner;
        if decode_avatar {
            face.avatar_bytes = profile.avatar.clone();
            if profile.avatar.is_none() {
                face.avatar = None;
                face.voice_avatar = None;
            }
        }
        if decode_banner {
            face.banner_bytes = profile.banner.clone();
            if profile.banner.is_none() {
                face.banner = None;
            }
        }
        (decode_avatar, decode_banner)
    });
    refresh(who);
    let parts = [
        (ProfilePart::Avatar, decode_avatar, profile.avatar.clone()),
        (ProfilePart::Banner, decode_banner, profile.banner.clone()),
    ];
    for (part, decode, bytes) in parts {
        let Some(bytes) = bytes.filter(|_| decode) else {
            continue;
        };
        glib::spawn_future_local(async move {
            let image = picture(part, bytes.clone()).await;
            let current = with_face(who, |face| {
                // Dropped if the profile changed that picture meanwhile.
                let wanted = match part {
                    ProfilePart::Avatar => &face.avatar_bytes,
                    ProfilePart::Banner => &face.banner_bytes,
                };
                if wanted.as_ref() != Some(&bytes) {
                    return false;
                }
                match part {
                    ProfilePart::Avatar => {
                        face.voice_avatar =
                            match image.as_ref().and_then(|i| i.downcast_ref::<Animated>()) {
                                Some(animated) => Some(animated.twin().upcast()),
                                None => image.clone(),
                            };
                        face.avatar = image;
                    }
                    ProfilePart::Banner => face.banner = image,
                }
                face.generation += 1;
                play_or_hold(face);
                // Seen once: the sidebar kept the initial while the card had
                // the picture. This tells, next time, where it stopped.
                tracing::info!(
                    ?who,
                    ?part,
                    shown = face.avatar.is_some(),
                    sidebar = face.voice_avatar.is_some(),
                    places = face
                        .avatars
                        .iter()
                        .filter(|(w, _)| w.upgrade().is_some())
                        .count(),
                    "profile picture decoded"
                );
                true
            });
            if current && part == ProfilePart::Avatar {
                refresh(who);
            }
        });
    }
}

/// Whether the sidebar's animated avatar of `face` moves now.
fn play_or_hold(face: &Face) {
    if let Some(animated) = face
        .voice_avatar
        .as_ref()
        .and_then(|a| a.downcast_ref::<Animated>())
    {
        let only_speaking = crate::settings::sound().animate_when_speaking;
        animated.set_playing(!only_speaking || face.speaking);
    }
}

/// Someone started or stopped speaking.
pub(crate) fn voice(event: &VoiceEvent) {
    if let VoiceEvent::Speaking { who, speaking } = *event {
        let who = match who {
            Speaker::Me => Who::Me,
            Speaker::Peer(peer) => Who::Peer(peer),
        };
        with_face(who, |face| {
            face.speaking = speaking;
            play_or_hold(face);
        });
    }
}

/// Applies the "only while speaking" setting to everyone, now and when it
/// changes. Once, at start.
pub(crate) fn follow_settings() {
    crate::settings::watch_sound(|_| {
        FACES.with_borrow(|faces| faces.values().for_each(play_or_hold));
        true
    });
}

/// Changes whenever what `who`'s card shows changes.
pub(crate) fn generation(who: Who) -> u64 {
    with_face(who, |face| face.generation)
}

/// What `who` plays now (`None`: nothing); shown on their profile card.
pub(crate) fn set_playing(who: Who, playing: Option<&Playing>) {
    with_face(who, |face| {
        face.generation += 1;
        face.game = playing.map(|p| p.name.clone());
        face.game_started = playing.and_then(|p| p.started);
        let bytes = playing.and_then(|p| p.cover.clone());
        if face.game_cover_bytes != bytes {
            face.game_cover = bytes.as_ref().and_then(|data| {
                check_game_cover(data).ok()?;
                gdk::Texture::from_bytes(data)
                    .inspect_err(|err| tracing::debug!("game cover: {err}"))
                    .ok()
                    .map(|t| t.upcast())
            });
            face.game_cover_bytes = bytes;
        }
    });
}

/// The song `who` listens to (`None`: none); shown on their profile card.
pub(crate) fn set_listening(who: Who, track: Option<&Track>) {
    with_face(who, |face| {
        if face.music.as_ref() != track {
            face.generation += 1;
            face.music = track.cloned();
        }
    });
}

/// `peer` left the room.
pub(crate) fn forget(peer: PeerId) {
    FACES.with_borrow_mut(|faces| faces.remove(&Who::Peer(peer)));
}

/// Out of the room: only our own face stays.
pub(crate) fn forget_everyone() {
    FACES.with_borrow_mut(|faces| faces.retain(|who, _| *who == Who::Me));
    set_playing(Who::Me, None);
    set_listening(Who::Me, None);
    with_face(Who::Me, |face| {
        face.speaking = false;
        play_or_hold(face);
    });
}

// ------------------------------------------------------------- picture ----

/// Decodes a picture of a profile; `None` if it cannot be shown.
pub(crate) async fn picture(part: ProfilePart, bytes: glib::Bytes) -> Option<gdk::Paintable> {
    let animated = match check_profile_image(part, &bytes) {
        Ok(info) => info.animated,
        Err(err) => {
            tracing::info!(?part, "profile picture not shown: {err}");
            return None;
        }
    };
    if animated {
        let stream = gio::MemoryInputStream::from_bytes(&bytes);
        match gdk_pixbuf::PixbufAnimation::from_stream_future(&stream).await {
            Ok(animation) => Some(Animated::new(&animation).upcast()),
            Err(err) => {
                tracing::info!(?part, "animation not shown: {err}");
                None
            }
        }
    } else {
        match gio::spawn_blocking(move || gdk::Texture::from_bytes(&bytes)).await {
            Ok(Ok(texture)) => Some(texture.upcast()),
            Ok(Err(err)) => {
                tracing::info!(?part, "picture not shown: {err}");
                None
            }
            Err(_) => None,
        }
    }
}

mod imp {
    use std::cell::{Cell, RefCell};

    use gtk::gdk::prelude::*;
    use gtk::gdk::subclass::prelude::*;
    use gtk::{gdk, gdk_pixbuf, glib};

    #[derive(Default)]
    pub struct Animated {
        pub(super) animation: RefCell<Option<gdk_pixbuf::PixbufAnimation>>,
        pub(super) iter: RefCell<Option<gdk_pixbuf::PixbufAnimationIter>>,
        pub(super) frame: RefCell<Option<gdk::Texture>>,
        pub(super) size: Cell<(i32, i32)>,
        /// Moving (else held on its frame).
        pub(super) playing: Cell<bool>,
        /// The next frame's timer, while one is waiting.
        pub(super) timer: RefCell<Option<glib::SourceId>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Animated {
        const NAME: &'static str = "HarmonyAnimated";
        type Type = super::Animated;
        type Interfaces = (gdk::Paintable,);
    }

    impl ObjectImpl for Animated {}

    impl PaintableImpl for Animated {
        fn snapshot(&self, snapshot: &gdk::Snapshot, width: f64, height: f64) {
            if let Some(frame) = self.frame.borrow().as_ref() {
                frame.snapshot(snapshot, width, height);
            }
        }

        fn intrinsic_width(&self) -> i32 {
            self.size.get().0
        }

        fn intrinsic_height(&self) -> i32 {
            self.size.get().1
        }

        fn flags(&self) -> gdk::PaintableFlags {
            gdk::PaintableFlags::STATIC_SIZE
        }
    }
}

glib::wrapper! {
    /// A GIF that moves: one paintable shared by every place it shows, each
    /// frame made when its time comes (never all of them in memory).
    pub struct Animated(ObjectSubclass<imp::Animated>) @implements gdk::Paintable;
}

impl Animated {
    fn new(animation: &gdk_pixbuf::PixbufAnimation) -> Self {
        let this: Self = glib::Object::new();
        let imp = this.imp();
        let iter = animation.iter(Some(SystemTime::now()));
        imp.size.set((animation.width(), animation.height()));
        imp.playing.set(true);
        imp.frame.replace(Some(texture(&iter.pixbuf())));
        let delay = iter.delay_time();
        imp.iter.replace(Some(iter));
        imp.animation.replace(Some(animation.clone()));
        if let Some(delay) = delay {
            this.tick_after(delay);
        }
        this
    }

    fn tick_after(&self, delay: Duration) {
        let weak = self.downgrade();
        let timer = glib::timeout_add_local_once(delay.max(MIN_FRAME_DELAY), move || {
            if let Some(this) = weak.upgrade() {
                this.imp().timer.take();
                this.tick();
            }
        });
        self.imp().timer.replace(Some(timer));
    }

    /// Moves (`true`) or holds on the frame it is on.
    /// Another copy of the same animation, moving on its own.
    fn twin(&self) -> Self {
        match self.imp().animation.borrow().as_ref() {
            Some(animation) => Self::new(animation),
            None => glib::Object::new(),
        }
    }

    /// Held, it goes back to its first frame; moving again, it starts
    /// from there.
    fn set_playing(&self, playing: bool) {
        let imp = self.imp();
        if imp.playing.replace(playing) != playing {
            self.rewind();
        }
        if playing && imp.timer.borrow().is_none() {
            self.tick_after(Duration::ZERO);
        }
    }

    fn rewind(&self) {
        let imp = self.imp();
        let Some(animation) = imp.animation.borrow().clone() else {
            return;
        };
        let iter = animation.iter(Some(SystemTime::now()));
        imp.frame.replace(Some(texture(&iter.pixbuf())));
        imp.iter.replace(Some(iter));
        self.invalidate_contents();
    }

    fn tick(&self) {
        // Held: `set_playing` starts it again.
        if !self.imp().playing.get() {
            return;
        }
        if !any_window_active() {
            self.tick_after(PAUSED_CHECK);
            return;
        }
        let imp = self.imp();
        let next = {
            let iter = imp.iter.borrow();
            let Some(iter) = iter.as_ref() else { return };
            if iter.advance(SystemTime::now()) {
                imp.frame.replace(Some(texture(&iter.pixbuf())));
                self.invalidate_contents();
            }
            iter.delay_time()
        };
        // No delay: the animation ended on its last frame.
        if let Some(delay) = next {
            self.tick_after(delay);
        }
    }
}

fn any_window_active() -> bool {
    gtk::Window::list_toplevels()
        .iter()
        .filter_map(|w| w.downcast_ref::<gtk::Window>())
        .any(|w| w.is_active())
}

fn texture(pixbuf: &gdk_pixbuf::Pixbuf) -> gdk::Texture {
    let format = if pixbuf.has_alpha() {
        gdk::MemoryFormat::R8g8b8a8
    } else {
        gdk::MemoryFormat::R8g8b8
    };
    gdk::MemoryTexture::new(
        pixbuf.width(),
        pixbuf.height(),
        format,
        &pixbuf.read_pixel_bytes(),
        usize::try_from(pixbuf.rowstride()).unwrap_or_default(),
    )
    .upcast()
}

// --------------------------------------------------------------- cover ----

mod cover_imp {
    use std::cell::{Cell, RefCell};

    use gtk::prelude::*;
    use gtk::subclass::prelude::*;
    use gtk::{gdk, glib, graphene};

    #[derive(Default)]
    pub struct Cover {
        pub(super) paintable: RefCell<Option<gdk::Paintable>>,
        pub(super) changed: RefCell<Option<glib::SignalHandlerId>>,
        pub(super) size: Cell<(i32, i32)>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Cover {
        const NAME: &'static str = "HarmonyCover";
        type Type = super::Cover;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Cover {
        fn dispose(&self) {
            self.obj().set_paintable(None);
        }
    }

    impl WidgetImpl for Cover {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let (w, h) = self.size.get();
            let size = match orientation {
                gtk::Orientation::Horizontal => w,
                _ => h,
            };
            (size, size, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let Some(paintable) = self.paintable.borrow().clone() else {
                return;
            };
            let widget = self.obj();
            let (w, h) = (f64::from(widget.width()), f64::from(widget.height()));
            let iw = f64::from(paintable.intrinsic_width().max(1));
            let ih = f64::from(paintable.intrinsic_height().max(1));
            // Fills the whole area; what sticks out is cut.
            let scale = (w / iw).max(h / ih);
            let (dw, dh) = (iw * scale, ih * scale);
            snapshot.push_clip(&graphene::Rect::new(0.0, 0.0, w as f32, h as f32));
            snapshot.save();
            snapshot.translate(&graphene::Point::new(
                ((w - dw) / 2.0) as f32,
                ((h - dh) / 2.0) as f32,
            ));
            paintable.snapshot(snapshot, dw, dh);
            snapshot.restore();
            snapshot.pop();
        }
    }
}

glib::wrapper! {
    /// A picture of a fixed size, filled edge to edge (the middle of the
    /// picture shows); follows a paintable that moves.
    pub struct Cover(ObjectSubclass<cover_imp::Cover>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Cover {
    fn new(width: i32, height: i32) -> Self {
        let this: Self = glib::Object::new();
        this.imp().size.set((width, height));
        this
    }

    fn set_paintable(&self, paintable: Option<gdk::Paintable>) {
        let imp = self.imp();
        if let (Some(old), Some(handler)) = (imp.paintable.take(), imp.changed.take()) {
            old.disconnect(handler);
        }
        if let Some(paintable) = &paintable {
            let weak = self.downgrade();
            let handler = paintable.connect_invalidate_contents(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.queue_draw();
                }
            });
            imp.changed.replace(Some(handler));
        }
        imp.paintable.replace(paintable);
        self.queue_draw();
    }
}

// ---------------------------------------------------------------- card ----

/// Prefix of the classes `color_class` makes.
const TINT: &str = "harmony-tint-";

/// The CSS class that shows `color` on a card, an avatar (its background
/// and the ring while speaking) and a name in the chat, made the first
/// time. Above the stylesheet's priority: it wins over the room's palette.
fn color_class(color: u32) -> String {
    let class = format!("{TINT}{color:06x}");
    COLORS.with_borrow_mut(|(provider, known)| {
        if !known.insert(color) {
            return;
        }
        let rules: String = known
            .iter()
            .map(|c| {
                format!(
                    ".harmony-tint-{c:06x}.harmony-profile-card {{ \
                       background-image: linear-gradient(to bottom, alpha(#{c:06x}, 0.38), alpha(#{c:06x}, 0.10)); \
                       border-color: alpha(#{c:06x}, 0.6); }}\n\
                     .harmony-tint-{c:06x} .harmony-profile-banner {{ background-color: #{c:06x}; }}\n\
                     .harmony-avatar.harmony-tint-{c:06x} {{ background-color: #{c:06x}; color: #{fg:06x}; }}\n\
                     .harmony-avatar.speaking.harmony-tint-{c:06x} {{ \
                       box-shadow: 0 0 0 2px #16171b, 0 0 0 4px #{light:06x}; }}\n\
                     label.harmony-author.harmony-tint-{c:06x} {{ color: #{light:06x}; }}\n",
                    fg = text_on(*c),
                    light = readable(*c),
                )
            })
            .collect();
        let provider = provider.get_or_insert_with(|| {
            let provider = gtk::CssProvider::new();
            if let Some(display) = gdk::Display::default() {
                gtk::style_context_add_provider_for_display(
                    &display,
                    &provider,
                    gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
                );
            }
            provider
        });
        provider.load_from_string(&rules);
    });
    class
}

/// `who`'s collectible card as it shows now, if their profile has one
/// (from 1.3).
pub(crate) fn look(who: Who) -> Option<Look> {
    with_face(who, |face| {
        let card = face.card.as_ref()?;
        Some(Look {
            name: face.name.clone(),
            color: face.color,
            number: card.number,
            holo: card.holo,
            art: face.avatar.clone(),
            backdrop: face.banner.clone(),
            place: None,
        })
    })
}

/// The profile card of `who`: banner, picture, name and text, as known
/// now. With `card_button`, and a collectible card in their profile, a
/// shining "Ver cartão" that shows it large.
pub(crate) fn card(who: Who, card_button: bool) -> gtk::Box {
    let (name, bio, color, banner, collectible, game, music) = with_face(who, |face| {
        (
            face.name.clone(),
            face.bio.clone(),
            face.color,
            face.banner.clone(),
            face.card.clone(),
            face.game
                .clone()
                .map(|name| (name, face.game_cover.clone(), face.game_started)),
            face.music.clone(),
        )
    });
    let card = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .width_request(300)
        .overflow(gtk::Overflow::Hidden)
        .css_classes(["harmony-profile-card"])
        .build();
    if let Some(color) = color {
        card.add_css_class(&color_class(color));
    }
    let banner_view = Cover::new(300, 110);
    banner_view.set_paintable(banner);
    banner_view.add_css_class("harmony-profile-banner");
    let spacer = gtk::Box::builder().height_request(44).build();
    let top = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .build();
    top.append(&banner_view);
    top.append(&spacer);
    let overlay = gtk::Overlay::builder().child(&top).build();
    let picture = avatar(who, &name, 84);
    picture.add_css_class("harmony-profile-avatar");
    picture.set_halign(gtk::Align::Start);
    picture.set_valign(gtk::Align::End);
    picture.set_margin_start(16);
    overlay.add_overlay(&picture);
    card.append(&overlay);

    let texts = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .margin_start(16)
        .margin_end(16)
        .margin_top(10)
        .margin_bottom(16)
        .build();
    let title = gtk::Box::builder().spacing(8).build();
    title.append(&label(&name, &["title-3"]));
    if let Some(number) = collectible.as_ref().and_then(|c| c.number) {
        let number = label(&format!("#{number}"), &["harmony-card-number"]);
        number.set_valign(gtk::Align::Baseline);
        number.set_tooltip_text(Some("O número do cartão"));
        title.append(&number);
    }
    texts.append(&title);
    if who == Who::Me {
        texts.append(&label("Você", &["harmony-muted", "harmony-small"]));
    }
    if !bio.is_empty() {
        texts.append(&fits_card(paragraph(&bio, &["harmony-profile-bio"])));
    }
    if let Some((game, cover, started)) = game {
        texts.append(&game_row(&game, cover, started));
    }
    if let Some(track) = music {
        texts.append(&music_row(&track));
    }
    if let Some(collectible) = collectible.filter(|_| card_button) {
        let button = crate::card::view_button(collectible.holo, color, move || look(who));
        button.set_margin_top(4);
        texts.append(&button);
    }
    card.append(&texts);
    card
}

/// "Jogando" with the game's name, cover and time played (kept up to
/// date while shown), for the profile card.
fn game_row(game: &str, cover: Option<gdk::Paintable>, started: Option<Instant>) -> gtk::Box {
    let row = gtk::Box::builder()
        .spacing(10)
        .css_classes(["harmony-game"])
        .build();
    match cover {
        Some(cover) => {
            let picture = Cover::new(92, 43);
            picture.set_paintable(Some(cover));
            picture.set_overflow(gtk::Overflow::Hidden);
            picture.add_css_class("harmony-game-cover");
            picture.set_valign(gtk::Align::Center);
            row.append(&picture);
        }
        None => {
            let icon = gtk::Image::from_icon_name("input-gaming-symbolic");
            icon.set_pixel_size(24);
            icon.add_css_class("harmony-game-icon");
            row.append(&icon);
        }
    }
    let texts = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .valign(gtk::Align::Center)
        .build();
    texts.append(&label("JOGANDO", &["harmony-section"]));
    let name = fits_card(paragraph(game, &["harmony-game-name"]));
    name.set_tooltip_text(Some(game));
    name.set_lines(2);
    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
    texts.append(&name);
    if let Some(started) = started {
        let time = label(
            &played_for(started.elapsed()),
            &["harmony-muted", "harmony-small"],
        );
        let shown = time.downgrade();
        glib::timeout_add_seconds_local(20, move || {
            let Some(time) = shown.upgrade() else {
                return glib::ControlFlow::Break;
            };
            time.set_text(&played_for(started.elapsed()));
            glib::ControlFlow::Continue
        });
        texts.append(&time);
    }
    row.append(&texts);
    row
}

/// "Ouvindo" with the song and its artist, for the profile card.
fn music_row(track: &Track) -> gtk::Box {
    let row = gtk::Box::builder()
        .spacing(10)
        .css_classes(["harmony-game"])
        .build();
    let icon = gtk::Image::from_icon_name("audio-x-generic-symbolic");
    icon.set_pixel_size(24);
    icon.add_css_class("harmony-music-icon");
    icon.set_valign(gtk::Align::Center);
    row.append(&icon);
    let texts = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .valign(gtk::Align::Center)
        .build();
    texts.append(&label("OUVINDO", &["harmony-section"]));
    let title = fits_card(paragraph(&track.title, &["harmony-game-name"]));
    title.set_tooltip_text(Some(&track.title));
    title.set_lines(2);
    title.set_ellipsize(gtk::pango::EllipsizeMode::End);
    texts.append(&title);
    if !track.artist.is_empty() {
        let artist = fits_card(paragraph(
            &track.artist,
            &["harmony-muted", "harmony-small"],
        ));
        artist.set_lines(1);
        artist.set_ellipsize(gtk::pango::EllipsizeMode::End);
        texts.append(&artist);
    }
    row.append(&texts);
    row
}

/// `label` wraps within the card's width instead of widening the card: a
/// wrapping label asks for its whole text on one line unless told
/// otherwise (seen with a long song title).
fn fits_card(label: gtk::Label) -> gtk::Label {
    label.set_max_width_chars(MAX_CARD_TEXT_CHARS);
    label.set_hexpand(true);
    label
}

/// "há 25 min", "há 2 h 5 min": how long a game has been played.
fn played_for(time: Duration) -> String {
    let minutes = time.as_secs() / 60;
    let (hours, minutes) = (minutes / 60, minutes % 60);
    match (hours, minutes) {
        (0, 0) => "começou agora".to_owned(),
        (0, m) => format!("há {m} min"),
        (h, 0) => format!("há {h} h"),
        (h, m) => format!("há {h} h {m} min"),
    }
}

/// A click on `widget` opens `who`'s card beside it (and is not passed on:
/// the row around it may have a click of its own). Our own card has a
/// button that opens the profile editor.
pub(crate) fn opens_card(widget: &impl IsA<gtk::Widget>, who: Who) {
    widget.set_cursor_from_name(Some("pointer"));
    widget.set_tooltip_text(Some("Ver o perfil"));
    let click = gtk::GestureClick::new();
    click.connect_pressed(|gesture, _, _, _| {
        gesture.set_state(gtk::EventSequenceState::Claimed);
    });
    click.connect_released(move |gesture, _, _, _| {
        let Some(anchor) = gesture.widget() else {
            return;
        };
        let content = card(who, true);
        let popover = gtk::Popover::builder()
            .child(&content)
            .css_classes(["harmony-profile-popover"])
            .build();
        popover.set_parent(&anchor);
        // Our own card edits the profile, in the room too.
        if who == Who::Me {
            let edit = gtk::Button::builder()
                .label("Editar perfil")
                .margin_start(16)
                .margin_end(16)
                .margin_bottom(16)
                .build();
            edit.connect_clicked({
                let popover = popover.downgrade();
                let anchor = anchor.clone();
                move |_| {
                    if let Some(popover) = popover.upgrade() {
                        popover.popdown();
                    }
                    crate::profile::editor(&anchor);
                }
            });
            content.append(&edit);
        }
        popover.connect_closed(|popover| {
            let popover = popover.clone();
            // Unparented after the closing is done.
            glib::idle_add_local_once(move || popover.unparent());
        });
        popover.popup();
    });
    widget.add_controller(click);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_how_long_a_game_is_played() {
        let at = |secs| played_for(Duration::from_secs(secs));
        assert_eq!(at(59), "começou agora");
        assert_eq!(at(25 * 60 + 30), "há 25 min");
        assert_eq!(at(2 * 3600), "há 2 h");
        assert_eq!(at(2 * 3600 + 5 * 60), "há 2 h 5 min");
    }
}
