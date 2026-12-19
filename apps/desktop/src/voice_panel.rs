//! Who is in the room, for the sidebar: one row per person (who speaks, who
//! is muted, who is sharing; a click opens their volume), and our own bar
//! with the microphone button.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use adw::prelude::*;
use harmony_media::session::{SessionControl, VoiceEvent};
use harmony_media::voice::Speaker;
use harmony_protocol::{PeerId, Track};
use tokio::sync::mpsc::UnboundedSender;

use crate::faces::{self, Who};
use crate::sounds::{self, Sound};
use crate::voice_changer::{self, VoiceChanger, VoiceIcon};
use crate::widgets::{label, live_badge, section};
use crate::window::{row, set_margins};

const MIC_ICON: &str = "audio-input-microphone-symbolic";
const MUTED_ICON: &str = "microphone-sensitivity-muted-symbolic";
const SPEAKING: &str = "speaking";
/// Size of the avatars in the list of people.
const AVATAR: i32 = 28;
/// The left padding of a person's row (`.harmony-person` in the CSS).
const PERSON_PADDING: i32 = 8;

/// The direct connection with someone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    Connecting,
    Connected,
    Unstable,
}

/// The line of one person: avatar, name, and what is going on with them.
#[derive(Clone)]
struct Line {
    content: gtk::Box,
    avatar: gtk::Box,
    name: gtk::Label,
    status: gtk::Label,
    /// "Jogando X".
    game: gtk::Label,
    /// "Ouvindo X".
    music: gtk::Label,
    live: gtk::Label,
    /// Speaking through the voice changer.
    changed: VoiceIcon,
    muted: gtk::Image,
}

impl Line {
    fn new(name: &str, peer: Option<PeerId>) -> Self {
        let who = Who::from(peer);
        faces::set_name(who, name);
        let avatar = faces::voice_avatar(who, name, AVATAR);
        faces::opens_card(&avatar, who);
        let name = label(name, &[]);
        let status = label("", &["harmony-muted", "harmony-small"]);
        status.set_visible(false);
        let game = label("", &["harmony-small", "harmony-game-line"]);
        game.set_visible(false);
        let music = label("", &["harmony-small", "harmony-music-line"]);
        music.set_visible(false);
        music.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let texts = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .build();
        texts.append(&name);
        texts.append(&status);
        texts.append(&game);
        texts.append(&music);
        let live = live_badge();
        live.set_tooltip_text(Some("Transmitindo a tela"));
        live.set_visible(false);
        let muted = gtk::Image::from_icon_name(MUTED_ICON);
        muted.add_css_class("harmony-bad");
        muted.set_tooltip_text(Some("Microfone desligado"));
        muted.set_visible(false);
        let content = row(10);
        content.append(&avatar);
        content.append(&texts);
        let changed = VoiceIcon::new(None, 16, 14);
        changed.set_tooltip_text(Some("Voz modificada"));
        changed.add_css_class("harmony-voice-on");
        changed.set_visible(false);
        content.append(&live);
        content.append(&changed);
        content.append(&muted);
        Self {
            content,
            avatar,
            name,
            status,
            game,
            music,
            live,
            changed,
            muted,
        }
    }

    fn set_music(&self, track: Option<&Track>) {
        match track {
            Some(track) => {
                self.music.set_label(&format!("Ouvindo {}", track.title));
                let full = match track.artist.as_str() {
                    "" => format!("Ouvindo {}", track.title),
                    artist => format!("Ouvindo {}, de {artist}", track.title),
                };
                self.music.set_tooltip_text(Some(&full));
                self.music.set_visible(true);
            }
            None => self.music.set_visible(false),
        }
    }

    fn set_game(&self, game: Option<&str>) {
        match game {
            Some(game) => {
                self.game.set_label(&format!("Jogando {game}"));
                self.game.set_tooltip_text(Some(&format!("Jogando {game}")));
                self.game.set_visible(true);
            }
            None => self.game.set_visible(false),
        }
    }

    fn set_status(&self, status: &str) {
        self.status.set_label(status);
        self.status.set_visible(!status.is_empty());
    }

    fn set_speaking(&self, speaking: bool) {
        if speaking {
            self.avatar.add_css_class(SPEAKING);
        } else {
            self.avatar.remove_css_class(SPEAKING);
        }
    }
}

struct Person {
    line: Line,
    root: gtk::Box,
    volume: gtk::Scale,
    link: Cell<Link>,
}

/// Where our own microphone shows: our line in the list and the bar.
#[derive(Clone)]
struct OwnView {
    line: Line,
    avatar: gtk::Box,
    status: gtk::Label,
    voice: VoiceChanger,
    has_mic: bool,
}

impl OwnView {
    fn show(&self, mic: &gtk::ToggleButton, speaking: bool) {
        let on = mic.is_active();
        mic.set_icon_name(if on { MIC_ICON } else { MUTED_ICON });
        if on {
            mic.remove_css_class("harmony-bad");
        } else {
            mic.add_css_class("harmony-bad");
        }
        self.line.muted.set_visible(!on);
        let speaking = speaking && on;
        self.line.set_speaking(speaking);
        if speaking {
            self.avatar.add_css_class(SPEAKING);
        } else {
            self.avatar.remove_css_class(SPEAKING);
        }
        let voice = self.voice.chosen();
        self.line.changed.set_visible(voice.is_some());
        self.status.set_label(&match (self.has_mic, on, voice) {
            (false, _, _) => "Sem microfone: só ouvindo".into(),
            (true, false, _) => "Mudo".into(),
            (true, true, None) => "Microfone ligado".into(),
            (true, true, Some(voice)) => format!("Voz: {}", voice_changer::name(voice)),
        });
    }
}

#[derive(Clone)]
pub struct VoicePanel {
    /// "Na sala", ourselves included.
    pub people: gtk::Box,
    /// Our name and microphone, for the bottom of the sidebar.
    pub own_bar: gtk::Box,
    title: gtk::Label,
    own: OwnView,
    mic: gtk::ToggleButton,
    rows: Rc<RefCell<BTreeMap<PeerId, Person>>>,
    controls: UnboundedSender<SessionControl>,
}

impl VoicePanel {
    pub fn new(own_name: &str, has_mic: bool, controls: UnboundedSender<SessionControl>) -> Self {
        let title = section("Na sala");
        title.set_margin_start(8);
        title.set_margin_bottom(6);
        let me = Line::new(own_name, None);
        me.content.add_css_class("harmony-person");
        me.set_status("Você");
        let people = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .build();
        people.append(&title);
        people.append(&me.content);

        let own_avatar = faces::voice_avatar(Who::Me, own_name, 32);
        faces::opens_card(&own_avatar, Who::Me);
        let own_status = label("", &["harmony-muted", "harmony-small"]);
        let texts = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .build();
        texts.append(&label(own_name, &["heading"]));
        texts.append(&own_status);
        let mic = gtk::ToggleButton::builder()
            .icon_name(if has_mic { MIC_ICON } else { MUTED_ICON })
            .tooltip_text("Ligar ou desligar seu microfone")
            .active(has_mic)
            .sensitive(has_mic)
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        let own_bar = row(6);
        own_bar.append(&own_avatar);
        own_bar.append(&texts);
        let voice = VoiceChanger::new(has_mic, controls.clone());
        own_bar.append(&voice.button);
        own_bar.append(&mic);
        set_margins(&own_bar, 8, 12);

        let panel = Self {
            people,
            own_bar,
            title,
            own: OwnView {
                line: me,
                avatar: own_avatar,
                status: own_status,
                voice,
                has_mic,
            },
            mic,
            rows: Rc::default(),
            controls,
        };
        panel.mic.connect_active_notify({
            let controls = panel.controls.clone();
            let own = panel.own.clone();
            move |button| {
                let on = button.is_active();
                let _ = controls.send(SessionControl::SetMuted(!on));
                sounds::play(if on { Sound::MicOn } else { Sound::MicOff });
                own.show(button, false);
            }
        });
        panel.own.voice.on_change({
            let own = panel.own.clone();
            let mic = panel.mic.downgrade();
            move || {
                if let Some(mic) = mic.upgrade() {
                    own.show(&mic, false);
                }
            }
        });
        panel.own.show(&panel.mic, false);
        panel.show_count();
        panel
    }

    /// Our own voice changer.
    pub fn changer(&self) -> &VoiceChanger {
        &self.own.voice
    }

    fn show_count(&self) {
        self.title.set_label(&format!("NA SALA — {}", self.count()));
    }

    /// People in the room, ourselves included.
    pub fn count(&self) -> usize {
        self.rows.borrow().len() + 1
    }

    /// Adds someone; if they are already listed (back after a reconnect),
    /// only the name is updated, so their volume stays where it was.
    pub fn add(&self, peer: PeerId, name: &str) {
        if let Some(person) = self.rows.borrow().get(&peer) {
            person.line.name.set_label(name);
            faces::set_name(Who::Peer(peer), name);
            person
                .volume
                .set_tooltip_text(Some(&format!("Volume da voz de {name}")));
            return;
        }
        let line = Line::new(name, Some(peer));
        // The avatar opens the profile card, so it lies on top of the
        // button instead of inside it: inside, GTK 4.14 (the AppImage's)
        // also toggled the volume, whatever the avatar's click claimed.
        line.content.remove(&line.avatar);
        line.content.prepend(
            &gtk::Box::builder()
                .width_request(AVATAR)
                .height_request(AVATAR)
                .build(),
        );
        line.avatar.set_halign(gtk::Align::Start);
        line.avatar.set_margin_start(PERSON_PADDING);
        // Opens right under the row, not in a popover (see `panel_dialog`).
        let volume = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 2.0, 0.05);
        volume.set_value(1.0);
        volume.add_mark(1.0, gtk::PositionType::Bottom, None);
        volume.set_margin_start(38);
        volume.set_tooltip_text(Some(&format!("Volume da voz de {name}")));
        volume.connect_value_changed({
            let controls = self.controls.clone();
            move |scale| {
                let _ = controls.send(SessionControl::SetVolume {
                    peer,
                    volume: scale.value(),
                });
            }
        });
        let revealer = gtk::Revealer::builder().child(&volume).build();
        let button = gtk::ToggleButton::builder()
            .child(&line.content)
            .tooltip_text("Ajustar o volume da voz")
            .css_classes(["flat", "harmony-person"])
            .build();
        button
            .bind_property("active", &revealer, "reveal-child")
            .build();
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .build();
        let overlay = gtk::Overlay::builder().child(&button).build();
        overlay.add_overlay(&line.avatar);
        root.append(&overlay);
        root.append(&revealer);
        self.people.append(&root);
        self.rows.borrow_mut().insert(
            peer,
            Person {
                line,
                root,
                volume,
                link: Cell::new(Link::Connecting),
            },
        );
        self.show_count();
    }

    pub fn remove(&self, peer: PeerId) {
        if let Some(person) = self.rows.borrow_mut().remove(&peer) {
            self.people.remove(&person.root);
        }
        self.show_count();
    }

    pub fn set_link(&self, peer: PeerId, link: Link) {
        if let Some(person) = self.rows.borrow().get(&peer) {
            person.link.set(link);
            person.line.set_status(match link {
                Link::Connecting => "Conectando…",
                Link::Connected => "",
                Link::Unstable => "Conexão instável…",
            });
            if link != Link::Connected {
                person.line.set_speaking(false);
            }
        }
    }

    /// Everyone's connection, for the summary at the bottom.
    pub fn links(&self) -> Vec<Link> {
        self.rows.borrow().values().map(|p| p.link.get()).collect()
    }

    /// "Jogando X" under the name; `None` is ourselves.
    pub fn set_game(&self, peer: Option<PeerId>, game: Option<&str>) {
        match peer {
            None => self.own.line.set_game(game),
            Some(peer) => {
                if let Some(person) = self.rows.borrow().get(&peer) {
                    person.line.set_game(game);
                }
            }
        }
    }

    /// "Ouvindo X" under someone's name; `None` is ourselves.
    pub fn set_music(&self, peer: Option<PeerId>, track: Option<&Track>) {
        match peer {
            None => self.own.line.set_music(track),
            Some(peer) => {
                if let Some(person) = self.rows.borrow().get(&peer) {
                    person.line.set_music(track);
                }
            }
        }
    }

    /// The "AO VIVO" tag; `None` is ourselves.
    pub fn set_live(&self, peer: Option<PeerId>, live: bool) {
        match peer {
            None => self.own.line.live.set_visible(live),
            Some(peer) => {
                if let Some(person) = self.rows.borrow().get(&peer) {
                    person.line.live.set_visible(live);
                }
            }
        }
    }

    pub fn update(&self, event: &VoiceEvent) {
        match event {
            VoiceEvent::Speaking {
                who: Speaker::Me,
                speaking,
            } => self.own.show(&self.mic, *speaking),
            VoiceEvent::Speaking {
                who: Speaker::Peer(peer),
                speaking,
            } => {
                if let Some(person) = self.rows.borrow().get(peer) {
                    person.line.set_speaking(*speaking);
                }
            }
            VoiceEvent::Muted { peer, muted } => {
                if let Some(person) = self.rows.borrow().get(peer) {
                    person.line.muted.set_visible(*muted);
                }
            }
            VoiceEvent::Changed { peer, on } => {
                if let Some(person) = self.rows.borrow().get(peer) {
                    person.line.changed.set_visible(*on);
                }
            }
            VoiceEvent::Recorded(samples) => self.own.voice.recorded(samples.clone()),
        }
    }
}
