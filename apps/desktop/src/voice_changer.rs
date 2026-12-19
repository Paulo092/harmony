//! The voice changer: the button beside the microphone, the panel with the
//! voices and the test ("gravar 3 segundos e ouvir"). What each voice does
//! is in [`harmony_media::voice_fx`].
//!
//! A test records our own voice and plays it here as the chosen voice; with
//! a recording at hand, choosing another voice plays it again. Meanwhile
//! the room hears nothing from us. The recording stays in memory only and
//! goes when the panel closes.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use gtk::glib;
use harmony_media::mixer::Mixer;
use harmony_media::session::SessionControl;
use harmony_media::voice_fx::{RATE, RECORD_SECONDS, VoiceEffect, render};
use tokio::sync::mpsc::UnboundedSender;

use crate::settings;
use crate::widgets::{label, paragraph, section, text_button};
use crate::window::set_margins;

pub use icon::VoiceIcon;

/// How long a recording may take to come back before giving up (no
/// microphone plugged in, PipeWire gone).
const PATIENCE: Duration = Duration::from_secs(RECORD_SECONDS as u64 + 3);
const COLUMNS: i32 = 2;

pub fn name(voice: VoiceEffect) -> &'static str {
    match voice {
        VoiceEffect::Robot => "Robô",
        VoiceEffect::Radio => "Rádio",
        VoiceEffect::Ghost => "Fantasma",
        VoiceEffect::Squirrel => "Esquilo",
        VoiceEffect::Orc => "Orc",
        VoiceEffect::Demon => "Demônio",
        VoiceEffect::Alien => "Alien",
    }
}

fn about(voice: VoiceEffect) -> &'static str {
    match voice {
        VoiceEffect::Robot => "Uma nota só, metálica",
        VoiceEffect::Radio => "Abafada e distorcida",
        VoiceEffect::Ghost => "Distante, com eco",
        VoiceEffect::Squirrel => "Fina e miúda",
        VoiceEffect::Orc => "Grave e rouca",
        VoiceEffect::Demon => "Grave, vinda do fundo",
        VoiceEffect::Alien => "Trêmula e metálica",
    }
}

/// What the test is doing.
enum Test {
    Idle,
    Recording {
        since: Instant,
        tick: glib::SourceId,
    },
    /// `mixer` sounds while it lives; `end` is when it is over.
    Playing {
        _mixer: Mixer,
        end: glib::SourceId,
    },
}

struct Inner {
    controls: UnboundedSender<SessionControl>,
    has_mic: bool,
    button: gtk::Button,
    icon: VoiceIcon,
    dialog: adw::Dialog,
    voices: RefCell<Vec<(Option<VoiceEffect>, gtk::ToggleButton)>>,
    record: gtk::Button,
    progress: gtk::ProgressBar,
    status: gtk::Label,
    chosen: Cell<Option<VoiceEffect>>,
    in_room: Cell<bool>,
    test: RefCell<Test>,
    /// Counts the tests played, so a slow one never starts after a newer.
    turn: Cell<u32>,
    sample: RefCell<Option<Arc<[i16]>>>,
    changed: RefCell<Option<Box<dyn Fn()>>>,
}

#[derive(Clone)]
pub struct VoiceChanger {
    /// For our bar, beside the microphone's.
    pub button: gtk::Button,
    inner: Rc<Inner>,
}

impl VoiceChanger {
    pub fn new(has_mic: bool, controls: UnboundedSender<SessionControl>) -> Self {
        let icon = VoiceIcon::new(None, 20, 16);
        let button = gtk::Button::builder()
            .child(&icon)
            .tooltip_text("Modificar a voz (Ctrl+E liga e desliga a última)")
            .visible(has_mic)
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        button.update_property(&[gtk::accessible::Property::Label("Modificar a voz")]);

        let record = text_button(&format!("Gravar {RECORD_SECONDS} segundos"), false);
        record.set_sensitive(false);
        record.set_halign(gtk::Align::Start);
        let progress = gtk::ProgressBar::builder().visible(false).build();
        let status = paragraph("", &["harmony-muted", "harmony-small"]);
        let grid = gtk::Grid::builder()
            .row_spacing(8)
            .column_spacing(8)
            .column_homogeneous(true)
            .build();
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .build();
        content.append(&grid);
        let title = section("Ouvir como fica");
        title.set_margin_top(8);
        content.append(&title);
        content.append(&record);
        content.append(&progress);
        content.append(&status);
        set_margins(&content, 16, 20);
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .child(&content)
            .build();
        let dialog = crate::room_page::panel_dialog("Modificador de voz", &scroller);

        let inner = Rc::new(Inner {
            controls,
            has_mic,
            button: button.clone(),
            icon,
            dialog,
            voices: RefCell::default(),
            record,
            progress,
            status,
            chosen: Cell::new(None),
            in_room: Cell::new(false),
            test: RefCell::new(Test::Idle),
            turn: Cell::new(0),
            sample: RefCell::default(),
            changed: RefCell::default(),
        });
        inner.fill(&grid);
        inner.show();

        button.connect_clicked({
            let inner = Rc::downgrade(&inner);
            move |button| {
                if let Some(inner) = inner.upgrade() {
                    inner.dialog.present(Some(button));
                }
            }
        });
        inner.record.connect_clicked({
            let inner = Rc::downgrade(&inner);
            move |_| {
                if let Some(inner) = inner.upgrade() {
                    inner.start_recording();
                }
            }
        });
        inner.dialog.connect_closed({
            let inner = Rc::downgrade(&inner);
            move |_| {
                if let Some(inner) = inner.upgrade() {
                    inner.stop();
                    inner.sample.take();
                    inner.show();
                }
            }
        });
        Self { button, inner }
    }

    /// Calls `changed` when the voice does.
    pub fn on_change(&self, changed: impl Fn() + 'static) {
        *self.inner.changed.borrow_mut() = Some(Box::new(changed));
    }

    /// The voice we speak with; `None` is our own.
    pub fn chosen(&self) -> Option<VoiceEffect> {
        self.inner.chosen.get()
    }

    /// The microphone only runs in the room, and so does the test.
    pub fn set_in_room(&self, in_room: bool) {
        self.inner.in_room.set(in_room);
        if !in_room {
            self.inner.stop();
        }
        self.inner.show();
    }

    /// Off, or on with the last voice (the panel, if none was ever chosen);
    /// returns what to tell the user.
    pub fn toggle(&self) -> Option<String> {
        if !self.inner.has_mic {
            return None;
        }
        if self.chosen().is_some() {
            self.inner.choose(None);
            return Some("Sua voz voltou ao normal".into());
        }
        let Some(last) = settings::sound().last_voice else {
            self.inner.dialog.present(Some(&self.button));
            return None;
        };
        self.inner.choose(Some(last));
        Some(format!("Voz modificada: {}", name(last)))
    }

    /// The test recording is in.
    pub fn recorded(&self, sample: Arc<[i16]>) {
        if !matches!(*self.inner.test.borrow(), Test::Recording { .. }) {
            // Given up meanwhile.
            return;
        }
        *self.inner.sample.borrow_mut() = Some(sample);
        self.inner.play();
    }
}

impl Inner {
    fn fill(self: &Rc<Self>, grid: &gtk::Grid) {
        let voices = std::iter::once(None).chain(VoiceEffect::ALL.into_iter().map(Some));
        let mut first: Option<gtk::ToggleButton> = None;
        for (n, voice) in (0..).zip(voices) {
            let texts = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .valign(gtk::Align::Center)
                .hexpand(true)
                .build();
            texts.append(&label(voice.map_or("Normal", name), &["heading"]));
            texts.append(&label(
                voice.map_or("A sua voz, como ela é", about),
                &["harmony-muted", "harmony-small"],
            ));
            let wave = VoiceIcon::new(voice, 34, 28);
            wave.add_css_class("harmony-voice-wave");
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            content.append(&wave);
            content.append(&texts);
            let button = gtk::ToggleButton::builder()
                .child(&content)
                .active(voice.is_none())
                .css_classes(["flat", "harmony-voice"])
                .build();
            button.set_group(first.as_ref());
            first.get_or_insert_with(|| button.clone());
            // `clicked`, not `toggled`: the same voice again plays the
            // recording again.
            button.connect_clicked({
                let inner = Rc::downgrade(self);
                move |_| {
                    if let Some(inner) = inner.upgrade() {
                        inner.choose(voice);
                        if inner.sample.borrow().is_some() {
                            inner.play();
                        }
                    }
                }
            });
            grid.attach(&button, n % COLUMNS, n / COLUMNS, 1, 1);
            self.voices.borrow_mut().push((voice, button));
        }
    }

    fn send(&self, control: SessionControl) {
        let _ = self.controls.send(control);
    }

    fn choose(&self, voice: Option<VoiceEffect>) {
        if self.chosen.replace(voice) != voice {
            self.send(SessionControl::SetVoiceEffect(voice));
            if voice.is_some() {
                settings::set_sound(settings::SoundSettings {
                    last_voice: voice,
                    ..settings::sound()
                });
            }
            for (of, button) in &*self.voices.borrow() {
                if *of == voice {
                    button.set_active(true);
                }
            }
            if let Some(changed) = &*self.changed.borrow() {
                changed();
            }
        }
        self.show();
    }

    fn start_recording(self: &Rc<Self>) {
        self.stop();
        self.sample.take();
        // The button goes insensitive and would lose the focus to nothing:
        // Esc would not close the panel.
        let chosen = self.chosen.get();
        for (voice, button) in &*self.voices.borrow() {
            if *voice == chosen {
                button.grab_focus();
            }
        }
        self.send(SessionControl::RecordVoice);
        let tick = glib::timeout_add_local(Duration::from_millis(50), {
            let inner = Rc::downgrade(self);
            move || {
                inner
                    .upgrade()
                    .map_or(glib::ControlFlow::Break, Inner::tick)
            }
        });
        *self.test.borrow_mut() = Test::Recording {
            since: Instant::now(),
            tick,
        };
        self.show();
    }

    /// While recording.
    fn tick(self: Rc<Self>) -> glib::ControlFlow {
        let spent = match &*self.test.borrow() {
            Test::Recording { since, .. } => since.elapsed(),
            _ => return glib::ControlFlow::Break,
        };
        if spent < PATIENCE {
            let part = spent.as_secs_f64() / f64::from(RECORD_SECONDS);
            self.progress.set_fraction(part.min(1.0));
            return glib::ControlFlow::Continue;
        }
        // This source ends by itself: not by `stop`.
        *self.test.borrow_mut() = Test::Idle;
        self.send(SessionControl::HoldVoice(false));
        self.show();
        self.status
            .set_label("Nenhum som chegou do microfone. Confira se ele está conectado.");
        glib::ControlFlow::Break
    }

    /// Plays the recording with the chosen voice.
    fn play(self: &Rc<Self>) {
        let Some(sample) = self.sample.borrow().clone() else {
            return;
        };
        self.quiet();
        self.send(SessionControl::HoldVoice(true));
        self.show();
        let turn = self.turn.get();
        let voice = self.chosen.get();
        let inner: Weak<Self> = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let made = crate::runtime()
                .spawn_blocking(move || render(voice, &sample))
                .await;
            let (Some(inner), Ok(made)) = (inner.upgrade(), made) else {
                return;
            };
            if inner.turn.get() == turn {
                inner.sound(made);
            }
        });
    }

    fn sound(self: &Rc<Self>, made: Vec<f32>) {
        let mixer = match Mixer::new() {
            Ok(mixer) => mixer,
            Err(err) => {
                tracing::warn!("cannot play the voice test: {err}");
                self.stop();
                self.show();
                return;
            }
        };
        let length = Duration::from_secs_f64(made.len() as f64 / f64::from(RATE));
        mixer.play(made.into(), 1.0);
        // A little longer: what the speakers still have to play must not
        // go into the open microphone.
        let end = glib::timeout_add_local_once(length + Duration::from_millis(300), {
            let inner = Rc::downgrade(self);
            move || {
                if let Some(inner) = inner.upgrade() {
                    // This source is over: not to be removed by `quiet`.
                    *inner.test.borrow_mut() = Test::Idle;
                    inner.send(SessionControl::HoldVoice(false));
                    inner.show();
                }
            }
        });
        *self.test.borrow_mut() = Test::Playing { _mixer: mixer, end };
        self.show();
    }

    /// Ends what records or plays, the room still held.
    fn quiet(&self) {
        self.turn.set(self.turn.get().wrapping_add(1));
        match self.test.replace(Test::Idle) {
            Test::Idle => {}
            Test::Recording { tick, .. } => tick.remove(),
            Test::Playing { end, .. } => end.remove(),
        }
    }

    /// Ends the test: the room hears us again.
    fn stop(&self) {
        self.quiet();
        self.send(SessionControl::HoldVoice(false));
    }

    fn show(&self) {
        let chosen = self.chosen.get();
        self.icon.set_voice(chosen);
        if chosen.is_some() {
            self.button.add_css_class("harmony-voice-on");
        } else {
            self.button.remove_css_class("harmony-voice-on");
        }
        let test = self.test.borrow();
        let recording = matches!(*test, Test::Recording { .. });
        self.record.set_sensitive(self.in_room.get() && !recording);
        self.progress.set_visible(recording);
        if recording {
            self.progress.set_fraction(0.0);
        }
        self.status.set_label(match *test {
            Test::Recording { .. } => "Fale agora… A sala não ouve você enquanto grava.",
            Test::Playing { .. } => "Tocando só para você. A sala não ouve você agora.",
            Test::Idle if self.sample.borrow().is_some() => {
                "Escolha outra voz para ouvir a mesma gravação com ela."
            }
            Test::Idle if self.in_room.get() => {
                "Grave e ouça aqui, antes de falar com a sala. A gravação some ao fechar. \
                 Quem está na sala vê que sua voz está modificada."
            }
            Test::Idle => "O teste fica disponível quando você estiver na sala.",
        });
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.quiet();
    }
}

/// A voice drawn as the wave it makes.
mod icon {
    use std::cell::Cell;

    use gtk::prelude::*;
    use gtk::subclass::prelude::*;
    use gtk::{glib, graphene, gsk};
    use harmony_media::voice_fx::VoiceEffect;

    /// The height of each bar, 0 to 1.
    fn bars(voice: Option<VoiceEffect>) -> &'static [f32] {
        match voice {
            None => &[0.35, 0.75, 1.0, 0.6, 0.3],
            Some(VoiceEffect::Robot) => &[0.7, 0.7, 0.25, 0.7, 0.7],
            Some(VoiceEffect::Radio) => &[0.5, 0.35, 0.5, 0.35, 0.5, 0.35, 0.5],
            Some(VoiceEffect::Ghost) => &[1.0, 0.75, 0.55, 0.38, 0.25, 0.15],
            Some(VoiceEffect::Squirrel) => &[0.3, 0.55, 0.3, 0.65, 0.35, 0.6, 0.3, 0.5],
            Some(VoiceEffect::Orc) => &[0.6, 1.0, 0.85],
            Some(VoiceEffect::Demon) => &[0.4, 1.0, 0.45, 1.0],
            Some(VoiceEffect::Alien) => &[0.2, 0.6, 1.0, 0.6, 0.2, 0.6, 1.0],
        }
    }

    mod imp {
        use super::*;

        #[derive(Default)]
        pub struct VoiceIcon {
            pub voice: Cell<Option<VoiceEffect>>,
            pub size: Cell<(i32, i32)>,
        }

        #[glib::object_subclass]
        impl ObjectSubclass for VoiceIcon {
            const NAME: &'static str = "HarmonyVoiceIcon";
            type Type = super::VoiceIcon;
            type ParentType = gtk::Widget;
        }

        impl ObjectImpl for VoiceIcon {}

        impl WidgetImpl for VoiceIcon {
            fn measure(&self, way: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
                let (width, height) = self.size.get();
                let size = match way {
                    gtk::Orientation::Horizontal => width,
                    _ => height,
                };
                (size, size, -1, -1)
            }

            fn snapshot(&self, snapshot: &gtk::Snapshot) {
                let widget = self.obj();
                let (width, height) = (widget.width() as f32, widget.height() as f32);
                let bars = bars(self.voice.get());
                let step = width / bars.len() as f32;
                let thick = (step * 0.6).min(height * 0.3);
                let path = gsk::PathBuilder::new();
                for (n, bar) in bars.iter().enumerate() {
                    let tall = (height * bar).max(thick);
                    let rect = graphene::Rect::new(
                        step * (n as f32 + 0.5) - thick / 2.0,
                        (height - tall) / 2.0,
                        thick,
                        tall,
                    );
                    path.add_rounded_rect(&gsk::RoundedRect::from_rect(rect, thick / 2.0));
                }
                snapshot.append_fill(&path.to_path(), gsk::FillRule::Winding, &widget.color());
            }
        }
    }

    glib::wrapper! {
        pub struct VoiceIcon(ObjectSubclass<imp::VoiceIcon>)
            @extends gtk::Widget,
            @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
    }

    impl VoiceIcon {
        pub fn new(voice: Option<VoiceEffect>, width: i32, height: i32) -> Self {
            // Only for the eye: a text or a tooltip says the same.
            let icon: Self = glib::Object::builder()
                .property("accessible-role", gtk::AccessibleRole::Presentation)
                .build();
            icon.imp().voice.set(voice);
            icon.imp().size.set((width, height));
            icon.set_halign(gtk::Align::Center);
            icon.set_valign(gtk::Align::Center);
            icon
        }

        pub fn set_voice(&self, voice: Option<VoiceEffect>) {
            if self.imp().voice.replace(voice) != voice {
                self.queue_draw();
            }
        }
    }
}
