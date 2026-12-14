//! A video in the chat: its first frame with a bar (play/pause, position,
//! time, sound, bigger), and a bigger view in a dialog showing the same
//! frames. Playback is [`harmony_media::clip`]; the frames come through a
//! `gtk4paintablesink`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gdk, glib};
use harmony_media::clip::Clip;
use harmony_media::gst;

use crate::chat_panel::preview;
use crate::widgets::{icon_button, label};
use crate::window::{row, set_margins};

/// How often the bar shows the position.
const TICK: Duration = Duration::from_millis(250);

pub struct Player {
    clip: Clip,
    paintable: gdk::Paintable,
    playing: Cell<bool>,
    muted: Cell<bool>,
    /// Ends and errors; dropped with the player.
    bus_watch: RefCell<Option<gst::bus::BusWatchGuard>>,
}

impl Player {
    /// Gets `data` ready to play, paused on its first frame. `failed` gets a
    /// reason for the user (pt-BR) if it cannot be played, then or later.
    pub fn new(data: glib::Bytes, failed: impl Fn(String) + 'static) -> Result<Rc<Self>, String> {
        let sink = gst::ElementFactory::make("gtk4paintablesink")
            .build()
            .map_err(|_| "Falta o gtk4paintablesink para mostrar vídeos.".to_owned())?;
        let paintable = sink.property::<gdk::Paintable>("paintable");
        let clip = Clip::new(data, &sink).map_err(|err| {
            tracing::warn!("cannot play a video: {err}");
            "Não deu para tocar este vídeo.".to_owned()
        })?;
        let bus = clip.bus().ok_or("Não deu para tocar este vídeo.")?;
        // The volume set in "Sons", now and when it changes.
        clip.set_volume(crate::settings::gain(crate::settings::sound().videos));
        let player = Rc::new(Self {
            clip,
            paintable,
            playing: Cell::new(false),
            muted: Cell::new(false),
            bus_watch: RefCell::default(),
        });
        let weak = Rc::downgrade(&player);
        let watch = bus
            .add_watch_local(move |_, message| {
                if let Some(player) = weak.upgrade() {
                    player.on_message(message, &failed);
                }
                glib::ControlFlow::Continue
            })
            .map_err(|err| {
                tracing::warn!("video bus not watched: {err}");
                "Não deu para tocar este vídeo.".to_owned()
            })?;
        *player.bus_watch.borrow_mut() = Some(watch);
        let weak = Rc::downgrade(&player);
        crate::settings::watch_sound(move |sound| {
            let Some(player) = weak.upgrade() else {
                return false;
            };
            player.clip.set_volume(crate::settings::gain(sound.videos));
            true
        });
        Ok(player)
    }

    fn on_message(&self, message: &gst::Message, failed: &impl Fn(String)) {
        match message.view() {
            gst::MessageView::Eos(_) => {
                self.playing.set(false);
                self.clip.pause();
                self.clip.seek(Duration::ZERO);
            }
            gst::MessageView::Error(err) => {
                self.playing.set(false);
                tracing::warn!(debug = ?err.debug(), "video: {}", err.error());
                let missing = err.error().matches(gst::CoreError::MissingPlugin)
                    || err.error().matches(gst::StreamError::CodecNotFound)
                    || err.error().matches(gst::StreamError::TypeNotFound);
                failed(if missing {
                    "Este computador não tem o decodificador deste vídeo. Salve o arquivo para \
                     abrir em outro programa."
                        .into()
                } else {
                    "Não deu para tocar este vídeo.".into()
                });
            }
            _ => {}
        }
    }

    pub fn play(&self) {
        self.playing.set(true);
        self.clip.play();
    }

    fn toggle(&self) {
        if self.playing.replace(!self.playing.get()) {
            self.clip.pause();
        } else {
            self.clip.play();
        }
    }
}

/// The video as it shows in the conversation.
pub fn tile(player: &Rc<Player>, name: &str, expand: impl Fn() + 'static) -> gtk::Widget {
    let frame = preview(&player.paintable, name);
    let overlay = gtk::Overlay::builder()
        .child(&frame)
        .halign(gtk::Align::Start)
        .valign(gtk::Align::Start)
        .overflow(gtk::Overflow::Hidden)
        .css_classes(["harmony-clip"])
        .build();
    overlay.set_tooltip_text(Some(name));
    let bar = controls(player, Some(Box::new(expand)));
    bar.set_valign(gtk::Align::End);
    set_margins(&bar, 6, 6);
    overlay.add_overlay(&bar);
    toggle_on_click(&frame, player);
    overlay.upcast()
}

/// The video big, with its bar; `save` adds "Salvar".
pub fn present(
    player: &Rc<Player>,
    name: &str,
    save: Option<Box<dyn Fn()>>,
    parent: &impl IsA<gtk::Widget>,
) {
    let picture = gtk::Picture::builder()
        .paintable(&player.paintable)
        .content_fit(gtk::ContentFit::Contain)
        .can_shrink(true)
        .alternative_text(name)
        .vexpand(true)
        .build();
    toggle_on_click(&picture, player);
    let bar = controls(player, None);
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .build();
    set_margins(&content, 0, 12);
    content.set_margin_bottom(12);
    content.append(&picture);
    content.append(&bar);
    let header = adw::HeaderBar::new();
    let title = label(name, &["heading"]);
    title.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    header.set_title_widget(Some(&title));
    if let Some(save) = save {
        let button = crate::widgets::text_button("Salvar", true);
        button.connect_clicked(move |_| save());
        header.pack_end(&button);
    }
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&content));
    let width = player.paintable.intrinsic_width();
    let height = player.paintable.intrinsic_height();
    let dialog = adw::Dialog::builder()
        .child(&toolbar)
        .content_width(width.clamp(480, 1200))
        .content_height((height + 120).clamp(320, 900))
        .build();
    dialog.present(Some(parent));
}

fn toggle_on_click(widget: &impl IsA<gtk::Widget>, player: &Rc<Player>) {
    let click = gtk::GestureClick::new();
    let weak = Rc::downgrade(player);
    click.connect_released(move |_, _, _, _| {
        if let Some(player) = weak.upgrade() {
            player.toggle();
        }
    });
    widget.add_controller(click);
}

/// Play/pause, position, time, sound and (with `expand`) a bigger view.
fn controls(player: &Rc<Player>, expand: Option<Box<dyn Fn()>>) -> gtk::Box {
    let bar = row(2);
    bar.add_css_class("harmony-overlay-bar");
    let play = icon_button("media-playback-start-symbolic", "Reproduzir");
    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 1.0);
    scale.set_hexpand(true);
    scale.set_draw_value(false);
    scale.update_property(&[gtk::accessible::Property::Label("Posição do vídeo")]);
    let time = label("0:00", &["harmony-small"]);
    time.set_margin_start(2);
    time.set_margin_end(4);
    let mute = icon_button("audio-volume-high-symbolic", "Sem som");
    bar.append(&play);
    bar.append(&scale);
    bar.append(&time);
    bar.append(&mute);
    if let Some(expand) = expand {
        let bigger = icon_button("view-fullscreen-symbolic", "Ver maior");
        bigger.connect_clicked(move |_| expand());
        bar.append(&bigger);
    }

    let weak = Rc::downgrade(player);
    play.connect_clicked(move |_| {
        if let Some(player) = weak.upgrade() {
            player.toggle();
        }
    });
    let weak = Rc::downgrade(player);
    scale.connect_change_value(move |_, _, value| {
        if let Some(player) = weak.upgrade() {
            player.clip.seek(Duration::from_secs_f64(value.max(0.0)));
        }
        glib::Propagation::Proceed
    });
    let weak = Rc::downgrade(player);
    mute.connect_clicked(move |button| {
        if let Some(player) = weak.upgrade() {
            let muted = !player.muted.get();
            player.muted.set(muted);
            player.clip.set_muted(muted);
            button.set_icon_name(if muted {
                "audio-volume-muted-symbolic"
            } else {
                "audio-volume-high-symbolic"
            });
            button.set_tooltip_text(Some(if muted { "Com som" } else { "Sem som" }));
        }
    });

    // The bar follows the video until either is gone.
    let weak_player = Rc::downgrade(player);
    let weak_bar = bar.downgrade();
    glib::timeout_add_local(TICK, move || {
        let (Some(player), Some(bar)) = (weak_player.upgrade(), weak_bar.upgrade()) else {
            return glib::ControlFlow::Break;
        };
        if !bar.is_mapped() {
            return glib::ControlFlow::Continue;
        }
        let playing = player.playing.get();
        play.set_icon_name(if playing {
            "media-playback-pause-symbolic"
        } else {
            "media-playback-start-symbolic"
        });
        play.set_tooltip_text(Some(if playing { "Pausar" } else { "Reproduzir" }));
        let position = player.clip.position().unwrap_or_default();
        let duration = player.clip.duration().unwrap_or_default();
        if !duration.is_zero() {
            scale.set_range(0.0, duration.as_secs_f64());
        }
        scale.set_value(position.as_secs_f64());
        time.set_text(&format!("{} / {}", clock(position), clock(duration)));
        glib::ControlFlow::Continue
    });
    bar
}

/// "1:05", "1:02:03".
fn clock(time: Duration) -> String {
    let secs = time.as_secs();
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_times() {
        assert_eq!(clock(Duration::from_secs(5)), "0:05");
        assert_eq!(clock(Duration::from_secs(65)), "1:05");
        assert_eq!(clock(Duration::from_secs(3723)), "1:02:03");
    }
}
