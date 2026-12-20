//! What the app remembers between runs, in
//! `$XDG_CONFIG_HOME/harmony/settings.ini` (a GLib key file), and the
//! settings menu (the gear): sounds, notifications, the app's look and what
//! others see.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;
use harmony_media::voice_fx::VoiceEffect;

use crate::notify::Level;
use crate::sounds::{self, Sound};
use crate::widgets::{DEFAULT_ACCENT, from_rgba, label, parse_color, rgba, section};

const GROUP: &str = "sound";
const LOOK: &str = "look";
const PRIVACY: &str = "privacy";
const VOICE: &str = "voice";
const NOTIFY: &str = "notifications";
/// Written this long after the last change: a slider changes many times a
/// second while dragged.
const SAVE_DELAY: Duration = Duration::from_millis(500);
/// The interface sample plays this long after the slider stops.
const SAMPLE_DELAY: Duration = Duration::from_millis(300);

/// Volumes from 0.0 to 1.0, as the sliders show them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SoundSettings {
    /// The home page's music plays.
    pub(crate) music_on: bool,
    pub(crate) music: f64,
    /// Someone joined, a message, mic on…
    pub(crate) interface: f64,
    /// The chat's videos.
    pub(crate) videos: f64,
    /// Animated avatars move only while their person speaks (not a sound,
    /// but it lives in the same menu).
    pub(crate) animate_when_speaking: bool,
    /// The app's accent colour (`None`: orange), only on this computer.
    pub(crate) accent: Option<u32>,
    /// The room sees the Steam game we play ([`crate::playing`]).
    pub(crate) show_game: bool,
    /// Links we send in the chat go with a preview, which means visiting
    /// their page ([`crate::link_preview`]).
    pub(crate) link_previews: bool,
    /// The room sees the song we listen to ([`crate::listening`]).
    pub(crate) show_music: bool,
    /// The last voice chosen in the voice changer, for its shortcut
    /// ([`crate::voice_changer`]).
    pub(crate) last_voice: Option<VoiceEffect>,
    /// What becomes a desktop notification ([`crate::notify`]).
    pub(crate) notify: Level,
    /// Notifications say who, not what: they may show up in a transmission.
    pub(crate) notify_hide_text: bool,
}

impl Default for SoundSettings {
    fn default() -> Self {
        Self {
            music_on: true,
            music: 1.0,
            interface: 1.0,
            videos: 1.0,
            animate_when_speaking: false,
            accent: None,
            show_game: true,
            link_previews: true,
            show_music: true,
            last_voice: None,
            notify: Level::All,
            notify_hide_text: false,
        }
    }
}

/// A slider position as a volume for GStreamer: cubic, like the desktop's
/// own volume controls, so half the slider sounds about half as loud
/// (linear, the lower half of the slider was almost all of the range).
pub(crate) fn gain(slider: f64) -> f64 {
    slider.clamp(0.0, 1.0).powi(3)
}

type Watcher = Box<dyn Fn(&SoundSettings) -> bool>;

thread_local! {
    static SOUND: RefCell<Option<SoundSettings>> = const { RefCell::new(None) };
    static WATCHERS: RefCell<Vec<Watcher>> = const { RefCell::new(Vec::new()) };
    static SAVE: RefCell<Option<glib::SourceId>> = const { RefCell::new(None) };
}

/// The sound settings (read from disk the first time).
pub(crate) fn sound() -> SoundSettings {
    SOUND.with_borrow_mut(|sound| *sound.get_or_insert_with(load))
}

/// Applies `new` everywhere it matters now, and keeps it.
pub(crate) fn set_sound(new: SoundSettings) {
    if sound() == new {
        return;
    }
    SOUND.with_borrow_mut(|sound| *sound = Some(new));
    // Taken out while they run: a watcher may watch again.
    let watchers = WATCHERS.with_borrow_mut(std::mem::take);
    let kept: Vec<Watcher> = watchers.into_iter().filter(|w| w(&new)).collect();
    WATCHERS.with_borrow_mut(|w| {
        let added = std::mem::take(w);
        *w = kept;
        w.extend(added);
    });
    schedule_save();
}

/// Calls `watcher` on every change while it returns `true`.
pub(crate) fn watch_sound(watcher: impl Fn(&SoundSettings) -> bool + 'static) {
    WATCHERS.with_borrow_mut(|w| w.push(Box::new(watcher)));
}

fn file() -> Option<PathBuf> {
    let dir = glib::user_config_dir();
    (!dir.as_os_str().is_empty()).then(|| dir.join("harmony"))
}

fn load() -> SoundSettings {
    let mut sound = SoundSettings::default();
    let Some(dir) = file() else {
        return sound;
    };
    let keys = glib::KeyFile::new();
    if keys
        .load_from_file(dir.join("settings.ini"), glib::KeyFileFlags::NONE)
        .is_ok()
    {
        let volume = |key: &str, default: f64| {
            keys.double(GROUP, key).map_or(default, |v| {
                if v.is_finite() {
                    v.clamp(0.0, 1.0)
                } else {
                    default
                }
            })
        };
        sound.music_on = keys.boolean(GROUP, "music-on").unwrap_or(true);
        sound.music = volume("music", sound.music);
        sound.interface = volume("interface", sound.interface);
        sound.videos = volume("videos", sound.videos);
        sound.animate_when_speaking = keys.boolean(LOOK, "animate-only-speaking").unwrap_or(false);
        sound.show_game = keys.boolean(PRIVACY, "show-game").unwrap_or(true);
        sound.link_previews = keys.boolean(PRIVACY, "link-previews").unwrap_or(true);
        sound.show_music = keys.boolean(PRIVACY, "show-music").unwrap_or(true);
        sound.last_voice = keys
            .string(VOICE, "last")
            .ok()
            .and_then(|id| VoiceEffect::from_id(&id));
        sound.notify = keys
            .string(NOTIFY, "show")
            .ok()
            .and_then(|id| Level::from_id(&id))
            .unwrap_or_default();
        sound.notify_hide_text = keys.boolean(NOTIFY, "hide-text").unwrap_or(false);
        sound.accent = keys
            .string(LOOK, "accent")
            .ok()
            .and_then(|c| parse_color(&c));
    }
    // Up to 0.6.2 the music's on/off was a file of its own.
    let old = dir.join("home-music-off");
    if old.exists() {
        sound.music_on = false;
        if save(&sound).is_ok() {
            let _ = std::fs::remove_file(old);
        }
    }
    sound
}

fn schedule_save() {
    SAVE.with_borrow_mut(|pending| {
        if let Some(id) = pending.take() {
            id.remove();
        }
        *pending = Some(glib::timeout_add_local_once(SAVE_DELAY, || {
            SAVE.with_borrow_mut(|pending| pending.take());
            if let Err(err) = save(&sound()) {
                tracing::warn!("cannot keep the sound settings: {err}");
            }
        }));
    });
}

fn save(sound: &SoundSettings) -> Result<(), glib::Error> {
    let Some(dir) = file() else {
        return Ok(());
    };
    if let Err(err) = std::fs::create_dir_all(&dir) {
        return Err(glib::Error::new(glib::FileError::Failed, &err.to_string()));
    }
    let keys = glib::KeyFile::new();
    let path = dir.join("settings.ini");
    // Keep whatever else is in the file.
    let _ = keys.load_from_file(&path, glib::KeyFileFlags::KEEP_COMMENTS);
    keys.set_boolean(GROUP, "music-on", sound.music_on);
    keys.set_double(GROUP, "music", sound.music);
    keys.set_double(GROUP, "interface", sound.interface);
    keys.set_double(GROUP, "videos", sound.videos);
    keys.set_boolean(LOOK, "animate-only-speaking", sound.animate_when_speaking);
    keys.set_boolean(PRIVACY, "show-game", sound.show_game);
    keys.set_boolean(PRIVACY, "link-previews", sound.link_previews);
    keys.set_boolean(PRIVACY, "show-music", sound.show_music);
    keys.set_string(NOTIFY, "show", sound.notify.id());
    keys.set_boolean(NOTIFY, "hide-text", sound.notify_hide_text);
    if let Some(voice) = sound.last_voice {
        keys.set_string(VOICE, "last", voice.id());
    }
    match sound.accent {
        Some(accent) => keys.set_string(LOOK, "accent", &format!("#{accent:06x}")),
        // Not there is fine.
        None => {
            let _ = keys.remove_key(LOOK, "accent");
        }
    }
    keys.save_to_file(&path)
}

// --------------------------------------------------------------- menu ----

/// The gear, for the header bars: the home page's music (on/off and
/// volume), the interface sounds, the chat's videos, the accent colour and
/// animated pictures. Changes apply at once.
pub(crate) fn sound_button() -> gtk::MenuButton {
    let current = sound();
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .width_request(300)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();

    let music_on = gtk::Switch::builder()
        .active(current.music_on)
        .valign(gtk::Align::Center)
        .tooltip_text("Tocar a música na tela inicial")
        .build();
    let music = slider(current.music);
    music.set_sensitive(current.music_on);
    let music_title = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let music_label = label("Música da tela inicial", &[]);
    music_label.set_hexpand(true);
    music_title.append(&music_label);
    music_title.append(&music_on);

    let interface = slider(current.interface);
    let videos = slider(current.videos);

    content.append(&section("Sons"));
    // Only when the app was built with music (`sounds::has_home_music`).
    if sounds::has_home_music() {
        content.append(&music_title);
        content.append(&music);
    }
    content.append(&label("Sons da interface", &[]));
    content.append(&interface);
    content.append(&label("Vídeos do chat", &[]));
    content.append(&videos);

    let when_speaking = gtk::Switch::builder()
        .active(current.animate_when_speaking)
        .valign(gtk::Align::Center)
        .build();
    let when_speaking_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let when_speaking_label =
        crate::widgets::paragraph("Fotos animadas só se mexem quando a pessoa fala", &[]);
    when_speaking_label.set_hexpand(true);
    when_speaking_row.append(&when_speaking_label);
    when_speaking_row.append(&when_speaking);
    let accent = gtk::ColorDialogButton::builder()
        .dialog(&gtk::ColorDialog::builder().with_alpha(false).build())
        .rgba(&rgba(current.accent.unwrap_or(DEFAULT_ACCENT)))
        .valign(gtk::Align::Center)
        .tooltip_text("Escolher a cor de destaque")
        .build();
    let default_accent = gtk::Button::builder()
        .icon_name("edit-undo-symbolic")
        .tooltip_text("Voltar ao laranja")
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .sensitive(current.accent.is_some())
        .build();
    let accent_row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    let accent_label = label("Cor de destaque", &[]);
    accent_label.set_hexpand(true);
    accent_label.set_xalign(0.0);
    accent_row.append(&accent_label);
    accent_row.append(&default_accent);
    accent_row.append(&accent);
    accent.connect_rgba_notify(|button| {
        let chosen = from_rgba(&button.rgba());
        set_sound(SoundSettings {
            // The orange itself is no choice: the stylesheet has it.
            accent: (chosen != DEFAULT_ACCENT).then_some(chosen),
            ..sound()
        });
    });
    default_accent.connect_clicked(|_| {
        set_sound(SoundSettings {
            accent: None,
            ..sound()
        });
    });

    let notifications = section("Notificações");
    notifications.set_margin_top(10);
    content.append(&notifications);
    let notify = gtk::DropDown::from_strings(&Level::ALL.map(Level::title));
    notify.set_valign(gtk::Align::Center);
    notify.set_selected(level_position(current.notify));
    let notify_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let notify_label = label("Avisar", &[]);
    notify_label.set_hexpand(true);
    notify_row.append(&notify_label);
    notify_row.append(&notify);
    notify_row.set_tooltip_text(Some(
        "Notificações do sistema, só quando a janela do Harmony não está em uso.",
    ));
    content.append(&notify_row);
    let (hide_text_row, hide_text) =
        switch_row("Esconder o texto das mensagens", current.notify_hide_text);
    hide_text_row.set_tooltip_text(Some(
        "Útil ao transmitir a tela inteira: quem assiste também vê as notificações.",
    ));
    hide_text_row.set_sensitive(current.notify != Level::Off);
    content.append(&hide_text_row);
    notify.connect_selected_notify(|choice| {
        let level = usize::try_from(choice.selected())
            .ok()
            .and_then(|at| Level::ALL.get(at).copied());
        if let Some(notify) = level {
            set_sound(SoundSettings { notify, ..sound() });
        }
    });
    hide_text.connect_active_notify(|switch| {
        set_sound(SoundSettings {
            notify_hide_text: switch.is_active(),
            ..sound()
        });
    });
    // Also from another window's menu.
    let weak = (
        notify.downgrade(),
        hide_text_row.downgrade(),
        hide_text.downgrade(),
    );
    watch_sound(move |s| {
        let (Some(notify), Some(row), Some(hide_text)) =
            (weak.0.upgrade(), weak.1.upgrade(), weak.2.upgrade())
        else {
            return false;
        };
        notify.set_selected(level_position(s.notify));
        row.set_sensitive(s.notify != Level::Off);
        hide_text.set_active(s.notify_hide_text);
        true
    });

    let look = section("Aparência");
    look.set_margin_top(10);
    content.append(&look);
    content.append(&accent_row);
    content.append(&when_speaking_row);
    when_speaking.connect_active_notify(|switch| {
        set_sound(SoundSettings {
            animate_when_speaking: switch.is_active(),
            ..sound()
        });
    });

    let privacy = section("Privacidade");
    privacy.set_margin_top(10);
    content.append(&privacy);
    let (show_game_row, show_game) = switch_row(
        "Mostrar na sala o jogo da Steam que estou jogando",
        current.show_game,
    );
    content.append(&show_game_row);
    show_game.connect_active_notify(|switch| {
        set_sound(SoundSettings {
            show_game: switch.is_active(),
            ..sound()
        });
    });
    let (show_music_row, show_music) = switch_row(
        "Mostrar na sala a música que estou ouvindo",
        current.show_music,
    );
    show_music_row.set_tooltip_text(Some(
        "Vale para qualquer player que aparece nos controles de mídia do sistema (Spotify, \
         navegador…). Só vão o nome da música e o artista.",
    ));
    content.append(&show_music_row);
    show_music.connect_active_notify(|switch| {
        set_sound(SoundSettings {
            show_music: switch.is_active(),
            ..sound()
        });
    });
    let (link_previews_row, link_previews) =
        switch_row("Mostrar prévia dos links que envio", current.link_previews);
    link_previews_row.set_tooltip_text(Some(
        "Para montar a prévia, o app abre a página do link. Quem recebe só vê a prévia, sem abrir nada.",
    ));
    content.append(&link_previews_row);
    link_previews.connect_active_notify(|switch| {
        set_sound(SoundSettings {
            link_previews: switch.is_active(),
            ..sound()
        });
    });

    music_on.connect_active_notify({
        let music = music.clone();
        move |switch| {
            let on = switch.is_active();
            music.set_sensitive(on);
            set_sound(SoundSettings {
                music_on: on,
                ..sound()
            });
        }
    });
    music.connect_value_changed(|scale| {
        set_sound(SoundSettings {
            music: scale.value(),
            ..sound()
        });
    });
    let sample: std::rc::Rc<Cell<Option<glib::SourceId>>> = std::rc::Rc::default();
    interface.connect_value_changed(move |scale| {
        set_sound(SoundSettings {
            interface: scale.value(),
            ..sound()
        });
        // A sample of the new volume, once the slider rests.
        if let Some(id) = sample.take() {
            id.remove();
        }
        let done = sample.clone();
        sample.set(Some(glib::timeout_add_local_once(
            SAMPLE_DELAY,
            move || {
                done.set(None);
                sounds::play(Sound::Message);
            },
        )));
    });
    videos.connect_value_changed(|scale| {
        set_sound(SoundSettings {
            videos: scale.value(),
            ..sound()
        });
    });

    // The same settings may change in another window's menu.
    let weak = (
        music_on.downgrade(),
        music.downgrade(),
        interface.downgrade(),
        videos.downgrade(),
        when_speaking.downgrade(),
        accent.downgrade(),
        default_accent.downgrade(),
        show_game.downgrade(),
        link_previews.downgrade(),
        show_music.downgrade(),
    );
    watch_sound(move |s| {
        let (
            Some(on),
            Some(music),
            Some(interface),
            Some(videos),
            Some(when_speaking),
            Some(accent),
            Some(default_accent),
            Some(show_game),
            Some(link_previews),
            Some(show_music),
        ) = (
            weak.0.upgrade(),
            weak.1.upgrade(),
            weak.2.upgrade(),
            weak.3.upgrade(),
            weak.4.upgrade(),
            weak.5.upgrade(),
            weak.6.upgrade(),
            weak.7.upgrade(),
            weak.8.upgrade(),
            weak.9.upgrade(),
        )
        else {
            return false;
        };
        on.set_active(s.music_on);
        when_speaking.set_active(s.animate_when_speaking);
        show_game.set_active(s.show_game);
        link_previews.set_active(s.link_previews);
        show_music.set_active(s.show_music);
        let shown = s.accent.unwrap_or(DEFAULT_ACCENT);
        if from_rgba(&accent.rgba()) != shown {
            accent.set_rgba(&rgba(shown));
        }
        default_accent.set_sensitive(s.accent.is_some());
        for (scale, value) in [
            (music, s.music),
            (interface, s.interface),
            (videos, s.videos),
        ] {
            if (scale.value() - value).abs() > f64::EPSILON {
                scale.set_value(value);
            }
        }
        true
    });

    let popover = gtk::Popover::builder().child(&content).build();
    gtk::MenuButton::builder()
        .icon_name("preferences-system-symbolic")
        .tooltip_text("Configurações: sons, notificações, aparência e privacidade")
        .css_classes(["flat"])
        .popover(&popover)
        .build()
}

fn level_position(level: Level) -> u32 {
    let at = Level::ALL.iter().position(|l| *l == level);
    at.and_then(|at| u32::try_from(at).ok()).unwrap_or(0)
}

/// 0 to 100 %, without a number (the position says enough).
fn slider(value: f64) -> gtk::Scale {
    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 0.05);
    scale.set_value(value);
    scale.set_draw_value(false);
    scale.set_hexpand(true);
    scale
}

/// A line of text with a switch at its end.
fn switch_row(text: &str, active: bool) -> (gtk::Box, gtk::Switch) {
    let switch = gtk::Switch::builder()
        .active(active)
        .valign(gtk::Align::Center)
        .build();
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let text = crate::widgets::paragraph(text, &[]);
    text.set_hexpand(true);
    row.append(&text);
    row.append(&switch);
    (row, switch)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_slider_is_cubic() {
        assert_eq!(gain(0.0), 0.0);
        assert_eq!(gain(1.0), 1.0);
        assert!((gain(0.5) - 0.125).abs() < 1e-9);
        assert_eq!(gain(2.0), 1.0);
        assert_eq!(gain(-1.0), 0.0);
    }
}
