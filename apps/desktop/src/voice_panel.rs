//! Voice chat controls, shared by the host's page and the viewer's video
//! page: own microphone (mute), and one row per person with a speaking
//! indicator, a muted icon and a volume slider.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use adw::prelude::*;
use harmony_media::session::{SessionControl, VoiceEvent};
use harmony_media::voice::Speaker;
use harmony_protocol::PeerId;
use tokio::sync::mpsc::UnboundedSender;

const SPEAKING_ICON: &str = "audio-volume-high-symbolic";
const MUTED_ICON: &str = "microphone-sensitivity-muted-symbolic";
const QUIET_OPACITY: f64 = 0.2;

struct Person {
    row: adw::ActionRow,
    speaking: gtk::Image,
    muted: gtk::Image,
}

#[derive(Clone)]
pub struct VoicePanel {
    /// "Seu microfone" switch.
    pub mic_group: adw::PreferencesGroup,
    /// Everyone else.
    pub people: adw::PreferencesGroup,
    mic: adw::SwitchRow,
    has_mic: bool,
    nobody: adw::ActionRow,
    rows: Rc<RefCell<BTreeMap<PeerId, Person>>>,
    controls: UnboundedSender<SessionControl>,
}

impl VoicePanel {
    /// `people_title`: heading of the list ("Quem está assistindo", …).
    pub fn new(
        people_title: &str,
        nobody: &str,
        has_mic: bool,
        controls: UnboundedSender<SessionControl>,
    ) -> Self {
        let mic = adw::SwitchRow::builder()
            .title("Seu microfone")
            .active(has_mic)
            .sensitive(has_mic)
            .build();
        if !has_mic {
            mic.set_subtitle("Sem microfone: você só ouve");
        }
        let mic_group = adw::PreferencesGroup::builder().title("Voz").build();
        mic_group.add(&mic);

        let people = adw::PreferencesGroup::builder().title(people_title).build();
        let nobody = adw::ActionRow::builder().title(nobody).build();
        people.add(&nobody);

        mic.connect_active_notify({
            let controls = controls.clone();
            move |row| {
                if !row.is_sensitive() {
                    return;
                }
                let _ = controls.send(SessionControl::SetMuted(!row.is_active()));
                if !row.is_active() {
                    row.set_subtitle("Desligado: ninguém ouve você");
                }
            }
        });
        Self {
            mic_group,
            people,
            mic,
            has_mic,
            nobody,
            rows: Rc::default(),
            controls,
        }
    }

    /// The microphone switch, for a quick toggle elsewhere (header bar).
    pub fn mic_switch(&self) -> &adw::SwitchRow {
        &self.mic
    }

    pub fn has_mic(&self) -> bool {
        self.has_mic
    }

    /// Adds someone; if they are already listed (back after a reconnect),
    /// only the name is updated, so their volume stays where it was.
    pub fn add(&self, peer: PeerId, name: &str) {
        if let Some(person) = self.rows.borrow().get(&peer) {
            person.row.set_title(name);
            return;
        }
        let speaking = gtk::Image::from_icon_name(SPEAKING_ICON);
        speaking.set_opacity(QUIET_OPACITY);
        speaking.set_tooltip_text(Some("Acende quando a pessoa fala"));
        let muted = gtk::Image::from_icon_name(MUTED_ICON);
        muted.set_tooltip_text(Some("Microfone desligado"));
        muted.set_visible(false);
        let volume = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 2.0, 0.05);
        volume.set_value(1.0);
        volume.add_mark(1.0, gtk::PositionType::Bottom, None);
        volume.set_width_request(140);
        volume.set_valign(gtk::Align::Center);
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
        let row = adw::ActionRow::builder().title(name).build();
        row.add_prefix(&speaking);
        row.add_suffix(&muted);
        row.add_suffix(&volume);
        self.people.add(&row);
        self.rows.borrow_mut().insert(
            peer,
            Person {
                row,
                speaking,
                muted,
            },
        );
        self.nobody.set_visible(false);
    }

    pub fn remove(&self, peer: PeerId) {
        if let Some(person) = self.rows.borrow_mut().remove(&peer) {
            self.people.remove(&person.row);
        }
        self.nobody.set_visible(self.rows.borrow().is_empty());
    }

    /// Connection state under the name (host's list).
    pub fn set_status(&self, peer: PeerId, status: &str) {
        if let Some(person) = self.rows.borrow().get(&peer) {
            person.row.set_subtitle(status);
        }
    }

    pub fn update(&self, event: &VoiceEvent) {
        match *event {
            VoiceEvent::Speaking {
                who: Speaker::Me,
                speaking,
            } => {
                if self.mic.is_active() {
                    self.mic
                        .set_subtitle(if speaking { "Falando…" } else { "" });
                }
            }
            VoiceEvent::Speaking {
                who: Speaker::Peer(peer),
                speaking,
            } => {
                if let Some(person) = self.rows.borrow().get(&peer) {
                    person
                        .speaking
                        .set_opacity(if speaking { 1.0 } else { QUIET_OPACITY });
                }
            }
            VoiceEvent::Muted { peer, muted } => {
                if let Some(person) = self.rows.borrow().get(&peer) {
                    person.muted.set_visible(muted);
                }
            }
        }
    }
}
