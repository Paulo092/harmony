//! The room page, the same for whoever opened the room and whoever joined:
//! the transmission in focus (big), a shelf with everyone sharing (watch,
//! stop, focus, volume) and our own transmission, voice controls, the chat
//! and the invite. UI text is pt-BR.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib};
use harmony_media::gst;
use harmony_media::session::{ChatEvent, RoomEnd, RoomEvent, SessionControl, WatchEnd, WatchState};
use harmony_media::voice::Microphone;
use harmony_protocol::PeerId;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::chat_panel::ChatPanel;
use crate::room::{self, RoomOptions, RoomUpdate};
use crate::share::{self, AudioChoice, ShareHandle, ShareOptions, ShareUpdate};
use crate::sounds::{self, Sound};
use crate::voice_panel::VoicePanel;
use crate::window::{AudioControls, Ui, clamped, column, page, pill, unreachable_explanation};

const STAGE_EMPTY: &str = "empty";
const STAGE_VIDEO: &str = "video";
const THUMB_WIDTH: i32 = 208;
const THUMB_HEIGHT: i32 = 117;

/// Someone else's transmission on the shelf.
struct Tile {
    card: gtk::Box,
    thumb: gtk::Picture,
    state: gtk::Label,
    watch: gtk::Button,
    focus: gtk::Button,
    volume: gtk::Scale,
    /// Created on the first "Assistir"; reused if they share again.
    sink: Option<gst::Element>,
    paintable: Option<gdk::Paintable>,
    watching: bool,
    playing: bool,
}

/// Our own transmission on the shelf.
struct OwnTile {
    card: gtk::Box,
    state: gtk::Label,
}

struct Room {
    ui: Ui,
    controls: UnboundedSender<SessionControl>,
    page: adw::NavigationPage,
    me: Cell<Option<PeerId>>,
    host: Cell<Option<PeerId>>,
    names: RefCell<HashMap<PeerId, String>>,
    banner: adw::Banner,
    voice: VoicePanel,
    chat: ChatPanel,
    invite: RefCell<Option<String>>,
    invite_row: adw::ActionRow,
    invite_group: adw::PreferencesGroup,
    // The stage: the transmission in focus, or a hint.
    stage: gtk::Stack,
    empty: adw::StatusPage,
    copy_invite: gtk::Button,
    picture: gtk::Picture,
    stage_status: gtk::Label,
    focused: Cell<Option<PeerId>>,
    // The shelf.
    shelf: gtk::Box,
    shelf_scroller: gtk::ScrolledWindow,
    tiles: RefCell<BTreeMap<PeerId, Tile>>,
    own: OwnTile,
    // Our sharing.
    share_button: gtk::Button,
    sharing_menu: gtk::Button,
    sharing_dialog: adw::Dialog,
    sharing_box: gtk::Box,
    share: RefCell<Option<ShareHandle>>,
    audio_choice: RefCell<AudioChoice>,
    live_audio: RefCell<Option<AudioControls>>,
    watchers: RefCell<BTreeSet<PeerId>>,
    /// Between `Reconnecting` and the next `Joined`: people leaving and
    /// coming back then is our own reconnection, not worth a sound.
    reconnecting: Cell<bool>,
}

pub(crate) fn room_page(ui: &Ui, options: RoomOptions) -> adw::NavigationPage {
    let has_mic = options.microphone != Microphone::None;
    let creating = options.link.is_none();
    let (tx, mut rx) = unbounded_channel();
    let handle = room::start(options, tx);
    ui.state.borrow_mut().stop = Some(handle.stop);
    let controls = handle.controls;

    // ---- stage
    let picture = gtk::Picture::builder()
        .content_fit(gtk::ContentFit::Contain)
        .hexpand(true)
        .vexpand(true)
        .build();
    picture.add_css_class("video");
    let stage_status = gtk::Label::builder()
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .css_classes(["osd", "title-2"])
        .visible(false)
        .build();
    let video = gtk::Overlay::builder().child(&picture).build();
    video.add_overlay(&stage_status);
    let copy_invite = pill("Copiar o link do convite", false);
    copy_invite.set_visible(false);
    let empty = adw::StatusPage::builder()
        .icon_name("video-display-symbolic")
        .title(if creating {
            "Abrindo a sala…"
        } else {
            "Entrando na sala…"
        })
        .child(&copy_invite)
        .vexpand(true)
        .build();
    let stage = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .vexpand(true)
        .build();
    stage.add_named(&empty, Some(STAGE_EMPTY));
    stage.add_named(&video, Some(STAGE_VIDEO));

    // ---- shelf
    let shelf = gtk::Box::builder()
        .spacing(12)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(12)
        .margin_end(12)
        .build();
    let shelf_scroller = gtk::ScrolledWindow::builder()
        .vscrollbar_policy(gtk::PolicyType::Never)
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .child(&shelf)
        .visible(false)
        .build();
    let own = own_tile();
    shelf.append(&own.card);

    let banner = adw::Banner::new("");
    let main = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .build();
    main.append(&banner);
    main.append(&stage);
    main.append(&shelf_scroller);

    // ---- voice, invite, chat
    let voice = VoicePanel::new("Na sala", "Só você por enquanto", has_mic, controls.clone());
    let mic_toggle = gtk::ToggleButton::builder()
        .icon_name("audio-input-microphone-symbolic")
        .tooltip_text("Ligar ou desligar seu microfone")
        .active(voice.has_mic())
        .sensitive(voice.has_mic())
        .build();
    voice
        .mic_switch()
        .bind_property("active", &mic_toggle, "active")
        .bidirectional()
        .sync_create()
        .build();
    // Connected after the binding's first sync: runs on real changes only.
    mic_toggle.connect_active_notify(|button| {
        button.set_icon_name(if button.is_active() {
            "audio-input-microphone-symbolic"
        } else {
            "microphone-sensitivity-muted-symbolic"
        });
        sounds::play(if button.is_active() {
            Sound::MicOn
        } else {
            Sound::MicOff
        });
    });
    let copy = gtk::Button::builder()
        .icon_name("edit-copy-symbolic")
        .tooltip_text("Copiar o link")
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    let invite_row = adw::ActionRow::builder()
        .title("Link para chamar mais gente")
        .subtitle_selectable(true)
        .build();
    invite_row.add_suffix(&copy);
    let invite_group = adw::PreferencesGroup::builder()
        .title("Convite")
        .visible(false)
        .build();
    invite_group.add(&invite_row);
    let popover_content = column(&[
        invite_group.upcast_ref(),
        voice.mic_group.upcast_ref(),
        voice.people.upcast_ref(),
    ]);
    let people_dialog = panel_dialog("Pessoas", &clamped(&popover_content));
    let people = gtk::Button::builder()
        .icon_name("system-users-symbolic")
        .tooltip_text("Quem está na sala, volumes e convite")
        .build();
    people.connect_clicked({
        let window = ui.window.clone();
        move |_| people_dialog.present(Some(&window))
    });
    let chat = ChatPanel::new(&main, controls.clone(), creating);

    // ---- sharing
    let share_button = gtk::Button::builder()
        .label("Transmitir")
        .tooltip_text("Mostrar sua tela para a sala")
        .css_classes(["suggested-action"])
        .sensitive(false)
        .build();
    let sharing_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    let sharing_dialog = panel_dialog("Transmitindo", &sharing_box);
    let sharing_menu = gtk::Button::builder()
        .label("Transmitindo")
        .tooltip_text("Som da transmissão e parar")
        .css_classes(["destructive-action"])
        .visible(false)
        .build();
    sharing_menu.connect_clicked({
        let window = ui.window.clone();
        let dialog = sharing_dialog.clone();
        move |_| dialog.present(Some(&window))
    });

    // ---- header
    let leave = gtk::Button::builder().label("Sair").build();
    let fullscreen = gtk::Button::builder()
        .icon_name("view-fullscreen-symbolic")
        .tooltip_text("Tela cheia (duplo clique no vídeo)")
        .build();
    let header = adw::HeaderBar::new();
    header.pack_start(&leave);
    header.pack_end(&fullscreen);
    header.pack_end(&chat.toggle);
    header.pack_end(&people);
    header.pack_end(&mic_toggle);
    header.pack_end(&share_button);
    header.pack_end(&sharing_menu);
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&chat.split));
    let page = page(
        if creating { "Sua sala" } else { "Sala" },
        None,
        &toolbar,
        false,
    );

    let room = Rc::new(Room {
        ui: ui.clone(),
        controls,
        page: page.clone(),
        me: Cell::new(None),
        host: Cell::new(None),
        names: RefCell::default(),
        banner,
        voice,
        chat,
        invite: RefCell::default(),
        invite_row,
        invite_group,
        stage,
        empty,
        copy_invite: copy_invite.clone(),
        picture: picture.clone(),
        stage_status,
        focused: Cell::new(None),
        shelf,
        shelf_scroller: shelf_scroller.clone(),
        tiles: RefCell::default(),
        own,
        share_button: share_button.clone(),
        sharing_menu,
        sharing_dialog,
        sharing_box,
        share: RefCell::default(),
        audio_choice: RefCell::new(AudioChoice::Everything),
        live_audio: RefCell::default(),
        watchers: RefCell::default(),
        reconnecting: Cell::new(false),
    });

    // ---- wiring
    for button in [&copy, &copy_invite] {
        button.connect_clicked({
            let room = room.clone();
            move |button| room.copy_invite(button)
        });
    }
    share_button.connect_clicked({
        let room = room.clone();
        move |_| share_dialog(&room)
    });
    leave.connect_clicked({
        let ui = ui.clone();
        move |button| {
            button.set_sensitive(false);
            if let Some(stop) = ui.state.borrow_mut().stop.take() {
                let _ = stop.send(());
            }
        }
    });
    let toggle_fullscreen = {
        let window = ui.window.clone();
        let toolbar = toolbar.clone();
        let shelf = shelf_scroller.clone();
        let room = room.clone();
        move || {
            let full = !window.is_fullscreen();
            window.set_fullscreened(full);
            toolbar.set_reveal_top_bars(!full);
            shelf.set_visible(!full && room.shelf_has_cards());
        }
    };
    fullscreen.connect_clicked({
        let toggle = toggle_fullscreen.clone();
        move |_| toggle()
    });
    let double_click = gtk::GestureClick::new();
    double_click.connect_pressed({
        let toggle = toggle_fullscreen.clone();
        move |_, presses, _, _| {
            if presses == 2 {
                toggle();
            }
        }
    });
    picture.add_controller(double_click);
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed({
        let window = ui.window.clone();
        let toggle = toggle_fullscreen;
        move |_, key, _, _| {
            if key == gdk::Key::Escape && window.is_fullscreen() {
                toggle();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }
    });
    toolbar.add_controller(keys);

    glib::spawn_future_local({
        let room = room.clone();
        async move {
            while let Some(update) = rx.recv().await {
                match update {
                    RoomUpdate::Status(text) => room.show_banner(text),
                    RoomUpdate::Event(event) => room.event(event),
                    RoomUpdate::Finished(result) => {
                        room.finished(result);
                        break;
                    }
                }
            }
        }
    });
    page
}

impl Room {
    fn name(&self, peer: PeerId) -> String {
        self.names
            .borrow()
            .get(&peer)
            .cloned()
            .unwrap_or_else(|| "Alguém".into())
    }

    fn is_host(&self) -> bool {
        self.me.get().is_some() && self.me.get() == self.host.get()
    }

    fn show_banner(&self, text: &str) {
        self.banner.set_title(text);
        self.banner.set_revealed(true);
    }

    fn hide_banner(&self) {
        self.banner.set_revealed(false);
    }

    fn copy_invite(&self, button: &gtk::Button) {
        if let Some(invite) = self.invite.borrow().as_deref() {
            button.clipboard().set_text(invite);
            self.ui.toast("Link copiado");
        }
    }

    fn event(self: &Rc<Self>, event: RoomEvent) {
        match event {
            RoomEvent::Joined { me, host, invite } => {
                sounds::play(if self.reconnecting.replace(false) {
                    Sound::Reconnected
                } else {
                    Sound::YouJoined
                });
                self.me.set(Some(me));
                self.host.set(Some(host));
                self.share_button.set_sensitive(true);
                if let Some(invite) = invite {
                    self.invite_row.set_subtitle(&invite);
                    self.invite_group.set_visible(true);
                    self.copy_invite.set_visible(true);
                    *self.invite.borrow_mut() = Some(invite);
                }
                if me == host {
                    self.hide_banner();
                    self.page.set_title("Sua sala");
                    self.ui
                        .toast("Sala aberta: mande o link do convite para quem vai participar");
                } else {
                    self.show_banner("Conectando à sala…");
                }
                self.refresh_stage();
            }
            RoomEvent::PeerJoined {
                peer,
                name,
                arrived,
            } => {
                if Some(peer) == self.host.get() && !self.is_host() {
                    self.page.set_title(&format!("Sala de {name}"));
                }
                self.voice.add(peer, &name);
                self.voice.set_status(peer, "Conectando…");
                if arrived && !self.reconnecting.get() {
                    sounds::play(Sound::PeerJoined);
                }
                if arrived {
                    self.chat.joined(peer, &name);
                } else {
                    self.chat.set_name(peer, &name);
                }
                self.names.borrow_mut().insert(peer, name);
            }
            RoomEvent::PeerLeft { peer } => {
                if !self.reconnecting.get() {
                    sounds::play(Sound::PeerLeft);
                }
                self.voice.remove(peer);
                self.chat.left(peer);
                self.remove_tile(peer);
                self.watchers.borrow_mut().remove(&peer);
                self.refresh_own();
            }
            RoomEvent::PeerConnected { peer } => {
                self.voice.set_status(peer, "Conectado");
                if Some(peer) == self.host.get() {
                    self.hide_banner();
                }
            }
            RoomEvent::PeerInterrupted { peer } => {
                self.voice.set_status(peer, "Conexão instável…");
                if Some(peer) == self.host.get() && !self.is_host() {
                    self.show_banner("Conexão instável com a sala…");
                }
            }
            RoomEvent::PeerUnreachable { peer } => self.ui.error(
                &format!("Não deu para conectar a {}", self.name(peer)),
                &unreachable_explanation(),
            ),
            RoomEvent::Sharing { peer, sharing } => {
                // `sharing` is sent again whenever someone joins: a sound
                // only when it changes.
                if sharing != self.tiles.borrow().contains_key(&peer) {
                    sounds::play(if sharing {
                        Sound::ShareStarted
                    } else {
                        Sound::ShareEnded
                    });
                }
                if sharing {
                    self.add_tile(peer);
                } else {
                    self.remove_tile(peer);
                }
            }
            RoomEvent::OwnSharing { sharing, error } => {
                if sharing != self.sharing_menu.is_visible() {
                    sounds::play(if sharing {
                        Sound::ShareStarted
                    } else {
                        Sound::ShareEnded
                    });
                }
                self.own_sharing(sharing, error);
            }
            RoomEvent::Watcher { peer, watching } => {
                if watching {
                    self.watchers.borrow_mut().insert(peer);
                } else {
                    self.watchers.borrow_mut().remove(&peer);
                }
                self.refresh_own();
            }
            RoomEvent::Watch { peer, state } => self.watch_state(peer, state),
            RoomEvent::SignalingLost => self.show_banner(
                "A sala saiu da internet: quem já está aqui continua, mas ninguém novo entra",
            ),
            RoomEvent::Reconnecting => {
                if !self.reconnecting.replace(true) {
                    sounds::play(Sound::ConnectionLost);
                }
                self.show_banner("A conexão caiu. Reconectando…");
            }
            RoomEvent::Voice(event) => self.voice.update(&event),
            RoomEvent::Chat(event) => {
                if matches!(event, ChatEvent::Received { .. }) {
                    sounds::play(Sound::Message);
                }
                self.chat.update(&event);
            }
        }
    }

    fn finished(&self, result: Result<RoomEnd, String>) {
        if self.ui.window.is_fullscreen() {
            self.ui.window.set_fullscreened(false);
        }
        self.share.borrow_mut().take();
        if let Some(audio) = self.live_audio.borrow_mut().take() {
            audio.stop_watching();
        }
        match result {
            Ok(RoomEnd::Closed { .. }) => self.ui.toast("Quem abriu a sala encerrou a sala"),
            Ok(RoomEnd::Unreachable) => self.ui.error(
                "Não deu para conectar a quem abriu a sala",
                &unreachable_explanation(),
            ),
            Ok(RoomEnd::ConnectionLost) => self.ui.error(
                "Conexão perdida",
                "A conexão direta com a sala caiu e não voltou em 2 minutos. Se a sala ainda \
                 estiver aberta, entre de novo pelo mesmo link.",
            ),
            Ok(RoomEnd::Alone) => self.ui.toast("Todos saíram: sala encerrada"),
            Ok(RoomEnd::Stopped) => {}
            Err(message) => self.ui.error("A sala não continuou", &message),
        }
        self.ui.session_over();
    }

    // ------------------------------------------------------------ tiles ----

    fn add_tile(self: &Rc<Self>, peer: PeerId) {
        if self.tiles.borrow().contains_key(&peer) {
            return;
        }
        let thumb = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Contain)
            .width_request(THUMB_WIDTH)
            .height_request(THUMB_HEIGHT)
            .visible(false)
            .build();
        thumb.add_css_class("video");
        let name = gtk::Label::builder()
            .label(format!("Tela de {}", self.name(peer)))
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["heading"])
            .build();
        let state = gtk::Label::builder()
            .label("Transmitindo")
            .xalign(0.0)
            .css_classes(["dim-label", "caption"])
            .build();
        let watch = gtk::Button::builder()
            .label("Assistir")
            .css_classes(["suggested-action"])
            .build();
        let focus = gtk::Button::builder()
            .label("Destacar")
            .tooltip_text("Mostrar esta tela grande")
            .visible(false)
            .build();
        let buttons = gtk::Box::builder().spacing(6).build();
        buttons.append(&watch);
        buttons.append(&focus);
        let volume = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 2.0, 0.05);
        volume.set_value(1.0);
        volume.add_mark(1.0, gtk::PositionType::Bottom, None);
        volume.set_tooltip_text(Some("Volume do som desta transmissão"));
        volume.set_visible(false);
        let card = card();
        card.append(&thumb);
        card.append(&name);
        card.append(&state);
        card.append(&buttons);
        card.append(&volume);
        self.shelf.append(&card);

        watch.connect_clicked({
            let room = Rc::downgrade(self);
            move |_| {
                if let Some(room) = room.upgrade() {
                    room.toggle_watch(peer);
                }
            }
        });
        focus.connect_clicked({
            let room = Rc::downgrade(self);
            move |_| {
                if let Some(room) = room.upgrade() {
                    room.focus(Some(peer));
                }
            }
        });
        let click = gtk::GestureClick::new();
        click.connect_pressed({
            let room = Rc::downgrade(self);
            move |_, _, _, _| {
                if let Some(room) = room.upgrade() {
                    room.focus(Some(peer));
                }
            }
        });
        thumb.add_controller(click);
        volume.connect_value_changed({
            let controls = self.controls.clone();
            move |scale| {
                let _ = controls.send(SessionControl::SetTransmissionVolume {
                    peer,
                    volume: scale.value(),
                });
            }
        });
        self.tiles.borrow_mut().insert(
            peer,
            Tile {
                card,
                thumb,
                state,
                watch,
                focus,
                volume,
                sink: None,
                paintable: None,
                watching: false,
                playing: false,
            },
        );
        self.refresh_shelf();
        self.refresh_stage();
    }

    fn remove_tile(&self, peer: PeerId) {
        let Some(tile) = self.tiles.borrow_mut().remove(&peer) else {
            return;
        };
        self.shelf.remove(&tile.card);
        if self.focused.get() == Some(peer) {
            self.focus(self.next_focus());
        }
        self.refresh_shelf();
        self.refresh_stage();
    }

    fn toggle_watch(&self, peer: PeerId) {
        let watching = {
            let mut tiles = self.tiles.borrow_mut();
            let Some(tile) = tiles.get_mut(&peer) else {
                return;
            };
            if tile.watching {
                tile.watching = false;
                tile.playing = false;
                false
            } else {
                if tile.sink.is_none() {
                    // The sink hands frames to GTK through a paintable
                    // created here, on the main thread.
                    match gst::ElementFactory::make("gtk4paintablesink").build() {
                        Ok(sink) => {
                            tile.paintable = Some(sink.property::<gdk::Paintable>("paintable"));
                            tile.sink = Some(sink);
                        }
                        Err(err) => {
                            drop(tiles);
                            self.ui
                                .error("Não foi possível abrir o vídeo", &err.to_string());
                            return;
                        }
                    }
                }
                tile.watching = true;
                let _ = self.controls.send(SessionControl::Watch {
                    peer,
                    sink: tile.sink.clone(),
                });
                true
            }
        };
        if watching {
            self.set_tile_state(peer, "Conectando…");
            if self.focused.get().is_none() {
                self.focus(Some(peer));
            }
        } else {
            let _ = self.controls.send(SessionControl::Unwatch(peer));
            self.set_tile_state(peer, "Transmitindo");
            if self.focused.get() == Some(peer) {
                self.focus(self.next_focus());
            }
        }
        self.refresh_tiles();
        self.refresh_stage();
    }

    fn watch_state(&self, peer: PeerId, state: WatchState) {
        match state {
            WatchState::Connecting => self.set_tile_state(peer, "Conectando…"),
            WatchState::Playing => {
                if let Some(tile) = self.tiles.borrow_mut().get_mut(&peer) {
                    tile.playing = true;
                }
                self.set_tile_state(peer, "Assistindo");
                self.refresh_tiles();
            }
            WatchState::Interrupted => self.set_tile_state(peer, "Conexão instável…"),
            WatchState::Ended(why) => {
                let was_watching = match self.tiles.borrow_mut().get_mut(&peer) {
                    Some(tile) => {
                        let was = tile.watching;
                        tile.watching = false;
                        tile.playing = false;
                        was
                    }
                    None => false,
                };
                if was_watching {
                    self.set_tile_state(peer, "Transmitindo");
                }
                if self.focused.get() == Some(peer) {
                    self.focus(self.next_focus());
                }
                match why {
                    WatchEnd::Unreachable => self.ui.error(
                        &format!("Não deu para assistir a {}", self.name(peer)),
                        &unreachable_explanation(),
                    ),
                    WatchEnd::Failed => self
                        .ui
                        .toast(&format!("A transmissão de {} falhou", self.name(peer))),
                    WatchEnd::Stopped => {}
                }
                self.refresh_tiles();
            }
        }
        self.refresh_stage();
    }

    fn set_tile_state(&self, peer: PeerId, text: &str) {
        if let Some(tile) = self.tiles.borrow().get(&peer) {
            tile.state.set_label(text);
        }
    }

    /// Another transmission being watched, to take the focus.
    fn next_focus(&self) -> Option<PeerId> {
        let focused = self.focused.get();
        self.tiles
            .borrow()
            .iter()
            .find(|(peer, tile)| tile.watching && Some(**peer) != focused)
            .map(|(peer, _)| *peer)
    }

    fn focus(&self, peer: Option<PeerId>) {
        let paintable = peer.and_then(|peer| {
            self.tiles
                .borrow()
                .get(&peer)
                .filter(|tile| tile.watching)
                .and_then(|tile| tile.paintable.clone())
        });
        let peer = paintable.as_ref().and(peer);
        self.focused.set(peer);
        self.picture.set_paintable(paintable.as_ref());
        if let Some(peer) = peer {
            self.page
                .set_title(&format!("Assistindo a {}", self.name(peer)));
        }
        self.refresh_tiles();
        self.refresh_stage();
    }

    /// Thumbnails, buttons and volumes follow each tile's state.
    fn refresh_tiles(&self) {
        let focused = self.focused.get();
        for (peer, tile) in self.tiles.borrow().iter() {
            let in_focus = focused == Some(*peer);
            tile.watch
                .set_label(if tile.watching { "Parar" } else { "Assistir" });
            if tile.watching {
                tile.watch.remove_css_class("suggested-action");
            } else {
                tile.watch.add_css_class("suggested-action");
            }
            tile.focus.set_visible(tile.watching && !in_focus);
            tile.volume.set_visible(tile.watching);
            let thumb = tile.watching && !in_focus;
            tile.thumb
                .set_paintable(if thumb { tile.paintable.as_ref() } else { None });
            tile.thumb.set_visible(thumb);
            if in_focus && tile.playing {
                tile.state.set_label("Em destaque");
            }
        }
    }

    fn shelf_has_cards(&self) -> bool {
        !self.tiles.borrow().is_empty() || self.own.card.is_visible()
    }

    fn refresh_shelf(&self) {
        self.shelf_scroller
            .set_visible(self.shelf_has_cards() && !self.ui.window.is_fullscreen());
        self.refresh_tiles();
    }

    /// The big area: the transmission in focus, or what to do.
    fn refresh_stage(&self) {
        if let Some(peer) = self.focused.get() {
            let (watching, playing) = self
                .tiles
                .borrow()
                .get(&peer)
                .map_or((false, false), |t| (t.watching, t.playing));
            if watching {
                self.stage.set_visible_child_name(STAGE_VIDEO);
                self.stage_status.set_label("Conectando…");
                self.stage_status.set_visible(!playing);
                return;
            }
        }
        self.stage.set_visible_child_name(STAGE_EMPTY);
        if self.me.get().is_none() {
            return;
        }
        let someone_shares = !self.tiles.borrow().is_empty();
        let (title, description) = if someone_shares {
            (
                "Escolha uma tela",
                "Clique em Assistir, embaixo, na tela de quem você quer ver. Dá para assistir \
                 a mais de uma: uma fica em destaque.",
            )
        } else if self.names.borrow().is_empty() {
            (
                "Só você na sala",
                "Mande o link do convite para quem vai participar. Até 5 pessoas, com voz, \
                 chat e telas compartilhadas.",
            )
        } else {
            (
                "Ninguém está transmitindo",
                "Clique em Transmitir, no alto, para mostrar sua tela. Todos podem transmitir \
                 ao mesmo tempo.",
            )
        };
        self.empty.set_title(title);
        self.empty.set_description(Some(description));
    }

    // -------------------------------------------------------------- own ----

    fn own_sharing(&self, sharing: bool, error: Option<String>) {
        self.share_button.set_label("Transmitir");
        self.share_button.set_sensitive(true);
        self.share_button.set_visible(!sharing);
        self.sharing_menu.set_visible(sharing);
        self.own.card.set_visible(sharing);
        if sharing {
            self.show_live_audio();
        } else {
            self.sharing_dialog.close();
            self.share.borrow_mut().take();
            self.watchers.borrow_mut().clear();
            if let Some(audio) = self.live_audio.borrow_mut().take() {
                audio.stop_watching();
            }
            while let Some(child) = self.sharing_box.first_child() {
                self.sharing_box.remove(&child);
            }
            if let Some(error) = error {
                self.ui.error("Sua transmissão parou", &error);
            }
        }
        self.refresh_own();
        self.refresh_shelf();
    }

    /// The audio choice, live, plus "Parar" in the sharing menu.
    fn show_live_audio(&self) {
        let audio = AudioControls::new(&self.audio_choice.borrow());
        if let Some(share) = self.share.borrow().as_ref() {
            let sender = share.audio.clone();
            audio.connect_changed(move |choice| {
                let _ = sender.send(choice);
            });
        }
        let stop = pill("Parar de transmitir", false);
        stop.add_css_class("destructive-action");
        stop.connect_clicked({
            let controls = self.controls.clone();
            let dialog = self.sharing_dialog.clone();
            move |_| {
                dialog.close();
                let _ = controls.send(SessionControl::StopSharing);
            }
        });
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(420)
            .child(&column(&[
                audio.group.upcast_ref(),
                audio.apps.upcast_ref(),
            ]))
            .build();
        self.sharing_box.append(&scroller);
        self.sharing_box.append(&stop);
        *self.live_audio.borrow_mut() = Some(audio);
    }

    fn refresh_own(&self) {
        let watchers = self.watchers.borrow();
        let text = if watchers.is_empty() {
            "Ninguém assistindo ainda".to_owned()
        } else {
            let names: Vec<String> = watchers.iter().map(|p| self.name(*p)).collect();
            format!("Assistindo: {}", names.join(", "))
        };
        self.own.state.set_label(&text);
    }
}

/// A shelf card; children go inside its padding.
fn card() -> gtk::Box {
    gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .width_request(THUMB_WIDTH + 24)
        .margin_top(6)
        .margin_bottom(6)
        .css_classes(["card", "harmony-tile"])
        .build()
}

fn own_tile() -> OwnTile {
    let card = card();
    let title = gtk::Label::builder()
        .label("Sua tela")
        .xalign(0.0)
        .css_classes(["heading"])
        .build();
    let state = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .css_classes(["dim-label", "caption"])
        .build();
    card.append(&title);
    card.append(&state);
    card.set_visible(false);
    OwnTile { card, state }
}

/// A panel drawn inside the window. Not a popover: on Wayland that is a
/// surface of its own, and with a dropdown inside (microphone, sound) it
/// could stop closing on outside clicks and float over other apps' windows.
/// Presented again on each click; closing only hides it.
fn panel_dialog(title: &str, content: &impl IsA<gtk::Widget>) -> adw::Dialog {
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(content));
    adw::Dialog::builder()
        .title(title)
        .content_width(480)
        .child(&toolbar)
        .build()
}

/// Asks what to share (sound, quality), then the system's own dialog asks
/// which screen or window.
fn share_dialog(room: &Rc<Room>) {
    let quality = adw::ComboRow::builder()
        .title("Qualidade")
        .subtitle("720p pesa menos na internet")
        .model(&gtk::StringList::new(&["720p", "1080p"]))
        .selected(1)
        .build();
    let group = adw::PreferencesGroup::new();
    group.add(&quality);
    let audio = AudioControls::new(&room.audio_choice.borrow());
    let start = pill("Escolher a tela", true);
    let content = column(&[
        group.upcast_ref(),
        audio.group.upcast_ref(),
        audio.apps.upcast_ref(),
        start.upcast_ref(),
    ]);
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&clamped(&content)));
    let dialog = adw::Dialog::builder()
        .title("Transmitir")
        .content_width(520)
        .content_height(560)
        .child(&toolbar)
        .build();
    dialog.connect_closed({
        let audio = audio.clone();
        move |_| audio.stop_watching()
    });
    start.connect_clicked({
        let room = room.clone();
        let dialog = dialog.clone();
        move |_| {
            let choice = audio.choice();
            if choice == AudioChoice::Only(Vec::new()) {
                room.ui.error(
                    "Nenhum app escolhido",
                    "Ligue pelo menos um app na lista, ou escolha outra opção de áudio.",
                );
                return;
            }
            dialog.close();
            *room.audio_choice.borrow_mut() = choice.clone();
            room.share_button.set_sensitive(false);
            room.share_button.set_label("Preparando…");
            let options = ShareOptions {
                audio: choice,
                max_height: if quality.selected() == 0 { 720 } else { 1080 },
            };
            let (tx, mut rx) = unbounded_channel();
            *room.share.borrow_mut() = Some(share::start(options, room.controls.clone(), tx));
            glib::spawn_future_local({
                let room = room.clone();
                async move {
                    while let Some(update) = rx.recv().await {
                        match update {
                            ShareUpdate::Warning(text) => room.ui.toast(text),
                            ShareUpdate::AudioAdjustable(adjustable) => {
                                if let Some(audio) = room.live_audio.borrow().as_ref() {
                                    audio.set_adjustable(adjustable);
                                }
                            }
                            ShareUpdate::Failed(message) => {
                                room.share.borrow_mut().take();
                                room.share_button.set_label("Transmitir");
                                room.share_button.set_sensitive(true);
                                room.ui.error("Não deu para transmitir", &message);
                            }
                        }
                    }
                }
            });
        }
    });
    dialog.present(Some(&room.ui.window));
}
