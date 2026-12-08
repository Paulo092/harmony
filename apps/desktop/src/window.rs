//! The window: home (Transmitir / Entrar numa sala), the host's page with the
//! invite link and viewers, and the viewer's video page. UI text is pt-BR.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib};
use harmony_media::gst;
use harmony_media::session::{HostEnd, HostEvent, SessionControl, ViewerEnd, ViewerEvent};
use harmony_media::voice::Microphone;
use harmony_protocol::PeerId;
use tokio::sync::mpsc::unbounded_channel;
use tokio::sync::oneshot;

use harmony_audio_patchbay::{AppKey, AudioApp, AudioInput, Patchbay};

use crate::chat_panel::ChatPanel;
use crate::host::{self, AudioChoice, HostOptions, HostUpdate};
use crate::viewer::{self, ViewerUpdate};
use crate::voice_panel::VoicePanel;

const HOME: &str = "home";
const MAX_NAME_CHARS: usize = 32;

/// Shared by the pages: the running session, if any.
#[derive(Default)]
struct State {
    /// Sending (or dropping) it stops the session.
    stop: Option<oneshot::Sender<()>>,
    /// The window waits for the session to end before closing.
    closing: bool,
}

#[derive(Clone)]
struct Ui {
    window: adw::ApplicationWindow,
    nav: adw::NavigationView,
    toasts: adw::ToastOverlay,
    state: Rc<RefCell<State>>,
}

pub fn build(app: &adw::Application, link: Option<String>) {
    let nav = adw::NavigationView::new();
    let toasts = adw::ToastOverlay::new();
    toasts.set_child(Some(&nav));
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Harmony")
        .default_width(960)
        .default_height(640)
        .content(&toasts)
        .build();
    let ui = Ui {
        window: window.clone(),
        nav: nav.clone(),
        toasts,
        state: Rc::default(),
    };

    nav.add(&home_page(&ui));
    window.connect_close_request({
        let ui = ui.clone();
        move |_| {
            let mut state = ui.state.borrow_mut();
            match state.stop.take() {
                // End the session first; the window closes when it is over.
                Some(stop) => {
                    state.closing = true;
                    let _ = stop.send(());
                    glib::Propagation::Stop
                }
                None => glib::Propagation::Proceed,
            }
        }
    });
    window.present();

    // Opened from an invite: go straight to the video, as clicking it would.
    if let Some(link) = link {
        nav.push(&join_page(&ui, Some(&link)));
        let name = valid_name(&default_name()).unwrap_or_else(|| "Viewer".into());
        match video_page(&ui, link, name, Microphone::Default) {
            Ok(page) => nav.push(&page),
            Err(err) => ui.error("Não foi possível abrir o vídeo", &err.to_string()),
        }
    }
}

impl Ui {
    fn error(&self, heading: &str, body: &str) {
        let dialog = adw::AlertDialog::new(Some(heading), Some(body));
        dialog.add_response("ok", "OK");
        dialog.present(Some(&self.window));
    }

    fn toast(&self, text: &str) {
        self.toasts.add_toast(adw::Toast::new(text));
    }

    /// Back to the home page once a session is over.
    fn session_over(&self) {
        let closing = {
            let mut state = self.state.borrow_mut();
            state.stop = None;
            state.closing
        };
        if closing {
            self.window.close();
        } else {
            self.nav.pop_to_tag(HOME);
        }
    }
}

// ---------------------------------------------------------------- home ----

fn home_page(ui: &Ui) -> adw::NavigationPage {
    let share = pill("Transmitir", true);
    let join = pill("Entrar numa sala", false);
    let buttons = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .halign(gtk::Align::Center)
        .build();
    buttons.append(&share);
    buttons.append(&join);

    let status = adw::StatusPage::builder()
        .icon_name("video-display-symbolic")
        .title("Harmony")
        .description("Transmita sua tela com áudio, direto entre os computadores.")
        .child(&buttons)
        .build();

    share.connect_clicked({
        let ui = ui.clone();
        move |_| ui.nav.push(&host_setup_page(&ui))
    });
    join.connect_clicked({
        let ui = ui.clone();
        move |_| ui.nav.push(&join_page(&ui, None))
    });
    page("Harmony", Some(HOME), &status, true)
}

// ---------------------------------------------------------------- host ----

fn host_setup_page(ui: &Ui) -> adw::NavigationPage {
    let name = adw::EntryRow::builder()
        .title("Seu nome")
        .text(default_name())
        .build();
    let quality = adw::ComboRow::builder()
        .title("Qualidade")
        .model(&gtk::StringList::new(&["720p", "1080p"]))
        .selected(1)
        .build();
    let mic = MicPicker::new();
    let group = adw::PreferencesGroup::new();
    group.add(&name);
    group.add(&quality);
    group.add(&mic.row);
    let audio = AudioControls::new(&AudioChoice::Everything);

    let start = pill("Começar a transmitir", true);
    let content = column(&[
        group.upcast_ref(),
        audio.group.upcast_ref(),
        audio.apps.upcast_ref(),
        start.upcast_ref(),
    ]);

    start.connect_clicked({
        let ui = ui.clone();
        let audio = audio.clone();
        let mic = mic.clone();
        move |_| {
            let Some(name) = valid_name(&name.text()) else {
                ui.error("Nome inválido", "Use um nome de 1 a 32 caracteres.");
                return;
            };
            let choice = audio.choice();
            if choice == AudioChoice::Only(Vec::new()) {
                ui.error(
                    "Nenhum app escolhido",
                    "Ligue pelo menos um app na lista, ou escolha outra opção de áudio.",
                );
                return;
            }
            let options = HostOptions {
                name,
                audio: choice,
                max_height: if quality.selected() == 0 { 720 } else { 1080 },
                microphone: mic.choice(),
            };
            ui.nav.push(&host_live_page(&ui, options));
        }
    });
    let page = page("Transmitir", None, &clamped(&content), true);
    // The app and microphone lists are only needed while this page is on
    // screen.
    page.connect_hidden(move |_| {
        audio.stop_watching();
        mic.stop_watching();
    });
    page
}

type OnAudioChange = Box<dyn Fn(AudioChoice)>;

const MODE_NONE: u32 = 0;
const MODE_EVERYTHING: u32 = 1;
const MODE_ONLY: u32 = 2;

/// Audio mode plus the live list of apps playing audio, each with a switch.
/// Used on the setup page and, live, during the transmission.
#[derive(Clone)]
struct AudioControls {
    group: adw::PreferencesGroup,
    mode: adw::ComboRow,
    apps: adw::PreferencesGroup,
    chosen: Rc<RefCell<BTreeSet<AppKey>>>,
    /// Feeds the list; dropped when the page goes away.
    watcher: Rc<RefCell<Option<Patchbay>>>,
    on_change: Rc<RefCell<Option<OnAudioChange>>>,
}

impl AudioControls {
    fn new(initial: &AudioChoice) -> Self {
        let mode = adw::ComboRow::builder()
            .title("Som")
            .model(&gtk::StringList::new(&[
                "Sem áudio",
                "Todo o computador (menos o Harmony)",
                "Só os apps escolhidos",
            ]))
            .selected(match initial {
                AudioChoice::None => MODE_NONE,
                AudioChoice::Everything => MODE_EVERYTHING,
                AudioChoice::Only(_) => MODE_ONLY,
            })
            .build();
        let group = adw::PreferencesGroup::builder().title("Áudio").build();
        group.add(&mode);
        let apps = adw::PreferencesGroup::builder()
            .title("Apps")
            .description("Aparecem os apps tocando som agora. O Harmony nunca entra.")
            .visible(mode.selected() == MODE_ONLY)
            .build();
        let chosen: BTreeSet<AppKey> = match initial {
            AudioChoice::Only(keys) => keys.iter().cloned().collect(),
            _ => BTreeSet::new(),
        };
        let controls = Self {
            group,
            mode,
            apps,
            chosen: Rc::new(RefCell::new(chosen)),
            watcher: Rc::default(),
            on_change: Rc::default(),
        };
        controls.mode.connect_selected_notify({
            let controls = controls.clone();
            move |mode| {
                controls.apps.set_visible(mode.selected() == MODE_ONLY);
                controls.changed();
            }
        });
        controls.watch_apps();
        controls
    }

    fn choice(&self) -> AudioChoice {
        match self.mode.selected() {
            MODE_NONE => AudioChoice::None,
            MODE_EVERYTHING => AudioChoice::Everything,
            _ => AudioChoice::Only(self.chosen.borrow().iter().cloned().collect()),
        }
    }

    fn connect_changed(&self, callback: impl Fn(AudioChoice) + 'static) {
        *self.on_change.borrow_mut() = Some(Box::new(callback));
    }

    fn changed(&self) {
        if let Some(callback) = self.on_change.borrow().as_ref() {
            callback(self.choice());
        }
    }

    fn set_adjustable(&self, adjustable: bool) {
        self.group.set_sensitive(adjustable);
        self.apps.set_sensitive(adjustable);
        if !adjustable {
            self.group.set_description(Some(
                "O PipeWire não deixou separar os apps: não dá para mudar o áudio agora.",
            ));
        }
    }

    fn stop_watching(&self) {
        self.watcher.borrow_mut().take();
    }

    fn watch_apps(&self) {
        let empty = adw::ActionRow::builder()
            .title("Nenhum app tocando som")
            .subtitle("Dê play no que quer transmitir")
            .build();
        self.apps.add(&empty);

        let (tx, mut rx) = unbounded_channel::<Vec<AudioApp>>();
        match Patchbay::watch_apps(move |apps| {
            let _ = tx.send(apps);
        }) {
            Ok(watcher) => *self.watcher.borrow_mut() = Some(watcher),
            Err(err) => {
                tracing::warn!("cannot list audio apps: {err}");
                empty.set_title("Não foi possível listar os apps");
                empty.set_subtitle("O PipeWire não respondeu");
                return;
            }
        }

        let controls = self.clone();
        glib::spawn_future_local(async move {
            // Chosen apps stay listed after they go quiet, so they can be
            // switched off; the rest only while they play.
            let mut known: BTreeMap<AppKey, AudioApp> = BTreeMap::new();
            let mut rows: Vec<adw::SwitchRow> = Vec::new();
            while let Some(playing) = rx.recv().await {
                let playing_keys: BTreeSet<AppKey> =
                    playing.iter().map(|a| a.key.clone()).collect();
                for app in playing {
                    known.insert(app.key.clone(), app);
                }
                let chosen = controls.chosen.borrow().clone();
                known.retain(|key, _| playing_keys.contains(key) || chosen.contains(key));

                for row in rows.drain(..) {
                    controls.apps.remove(&row);
                }
                empty.set_visible(known.is_empty());
                let mut listed: Vec<&AudioApp> = known.values().collect();
                listed.sort_by_key(|a| a.name.to_lowercase());
                for app in listed {
                    let row = adw::SwitchRow::builder()
                        .title(&app.name)
                        .active(chosen.contains(&app.key))
                        .build();
                    if !playing_keys.contains(&app.key) {
                        row.set_subtitle("Sem som agora");
                    }
                    let icon = gtk::Image::from_icon_name(
                        app.icon.as_deref().unwrap_or("audio-x-generic-symbolic"),
                    );
                    icon.set_pixel_size(32);
                    row.add_prefix(&icon);
                    let key = app.key.clone();
                    let toggled = controls.clone();
                    row.connect_active_notify(move |row| {
                        if row.is_active() {
                            toggled.chosen.borrow_mut().insert(key.clone());
                        } else {
                            toggled.chosen.borrow_mut().remove(&key);
                        }
                        toggled.changed();
                    });
                    controls.apps.add(&row);
                    rows.push(row);
                }
            }
        });
    }
}

fn host_live_page(ui: &Ui, options: HostOptions) -> adw::NavigationPage {
    let spinner = gtk::Spinner::builder().spinning(true).build();
    let status = gtk::Label::builder()
        .wrap(true)
        .justify(gtk::Justification::Center)
        .build();
    let preparing = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .build();
    preparing.append(&spinner);
    preparing.append(&status);

    let link_row = adw::ActionRow::builder()
        .title("Mande este link para quem vai assistir")
        .subtitle_selectable(true)
        .build();
    let copy = gtk::Button::builder()
        .icon_name("edit-copy-symbolic")
        .tooltip_text("Copiar o link")
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    link_row.add_suffix(&copy);
    let link_group = adw::PreferencesGroup::builder()
        .title("Convite")
        .visible(false)
        .build();
    link_group.add(&link_row);

    let (voice_tx, mut voice_rx) = unbounded_channel::<SessionControl>();
    let voice = VoicePanel::new(
        "Quem está assistindo",
        "Ninguém entrou ainda",
        options.microphone != Microphone::None,
        voice_tx.clone(),
    );
    voice.people.set_visible(false);
    voice.mic_group.set_visible(false);

    // Same controls as the setup page; enabled once the audio is running.
    let audio = AudioControls::new(&options.audio);
    audio.group.set_visible(false);
    audio.apps.set_visible(false);
    audio.set_adjustable(false);

    let stop = pill("Parar", false);
    stop.add_css_class("destructive-action");
    let content = column(&[
        preparing.upcast_ref(),
        link_group.upcast_ref(),
        voice.people.upcast_ref(),
        voice.mic_group.upcast_ref(),
        audio.group.upcast_ref(),
        audio.apps.upcast_ref(),
        stop.upcast_ref(),
    ]);
    let chat = ChatPanel::new(&clamped(&content), voice_tx, true);
    chat.split.set_sensitive(false);

    copy.connect_clicked({
        let ui = ui.clone();
        let link_row = link_row.clone();
        move |button| {
            button
                .clipboard()
                .set_text(&link_row.subtitle().unwrap_or_default());
            ui.toast("Link copiado");
        }
    });
    stop.connect_clicked({
        let ui = ui.clone();
        move |button| {
            button.set_sensitive(false);
            if let Some(stop) = ui.state.borrow_mut().stop.take() {
                let _ = stop.send(());
            }
        }
    });

    let (tx, mut rx) = unbounded_channel();
    let handle = host::start(options, tx);
    ui.state.borrow_mut().stop = Some(handle.stop);
    audio.connect_changed(move |choice| {
        let _ = handle.audio.send(choice);
    });
    // The panel's controls go to the session.
    let session_voice = handle.voice;
    glib::spawn_future_local(async move {
        while let Some(control) = voice_rx.recv().await {
            let _ = session_voice.send(control);
        }
    });
    glib::spawn_future_local({
        let ui = ui.clone();
        let audio = audio.clone();
        let chat = chat.clone();
        async move {
            let mut names: BTreeMap<PeerId, String> = BTreeMap::new();
            while let Some(update) = rx.recv().await {
                match update {
                    HostUpdate::Status(text) => status.set_label(text),
                    HostUpdate::Warning(text) => ui.toast(text),
                    HostUpdate::AudioAdjustable(adjustable) => {
                        audio.group.set_visible(true);
                        audio.apps.set_visible(audio.mode.selected() == MODE_ONLY);
                        audio.set_adjustable(adjustable);
                    }
                    HostUpdate::Event(HostEvent::RoomReady { invite }) => {
                        preparing.set_visible(false);
                        link_row.set_subtitle(&invite);
                        link_group.set_visible(true);
                        voice.people.set_visible(true);
                        voice.mic_group.set_visible(true);
                        chat.split.set_sensitive(true);
                    }
                    HostUpdate::Event(HostEvent::ViewerJoined { peer, name }) => {
                        voice.add(peer, &name);
                        voice.set_status(peer, "Conectando…");
                        ui.toast(&format!("{name} entrou na sala"));
                        chat.joined(peer, &name);
                        names.insert(peer, name);
                    }
                    HostUpdate::Event(HostEvent::ViewerConnected { peer }) => {
                        voice.set_status(peer, "Assistindo");
                    }
                    HostUpdate::Event(HostEvent::ViewerInterrupted { peer }) => {
                        voice.set_status(peer, "Conexão instável…");
                    }
                    HostUpdate::Event(HostEvent::ViewerUnreachable { peer }) => {
                        let name = names.remove(&peer).unwrap_or_else(|| "alguém".into());
                        ui.error(
                            &format!("Não deu para conectar a {name}"),
                            &unreachable_explanation(),
                        );
                    }
                    HostUpdate::Event(HostEvent::ViewerLeft { peer }) => {
                        voice.remove(peer);
                        chat.left(peer);
                        if let Some(name) = names.remove(&peer) {
                            ui.toast(&format!("{name} saiu"));
                        }
                    }
                    HostUpdate::Event(HostEvent::Voice(event)) => voice.update(&event),
                    HostUpdate::Event(HostEvent::Chat(event)) => chat.update(&event),
                    HostUpdate::Event(HostEvent::SignalingLost) => ui.toast(
                        "A sala saiu da internet: quem já assiste continua, ninguém novo entra",
                    ),
                    HostUpdate::Finished(result) => {
                        match result {
                            Ok(HostEnd::Alone) => ui.toast("Todos saíram: transmissão encerrada"),
                            Ok(_) => {}
                            Err(message) => ui.error("A transmissão não continuou", &message),
                        }
                        ui.session_over();
                        break;
                    }
                }
            }
        }
    });
    let header = adw::HeaderBar::new();
    header.pack_end(&chat.toggle);
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&chat.split));
    let page = page("Transmitindo", None, &toolbar, false);
    page.connect_hidden(move |_| audio.stop_watching());
    page
}

// -------------------------------------------------------------- viewer ----

fn join_page(ui: &Ui, link: Option<&str>) -> adw::NavigationPage {
    let link_row = adw::EntryRow::builder()
        .title("Link do convite")
        .text(link.unwrap_or_default())
        .build();
    let name = adw::EntryRow::builder()
        .title("Seu nome")
        .text(default_name())
        .build();
    let mic = MicPicker::new();
    let group = adw::PreferencesGroup::new();
    group.add(&link_row);
    group.add(&name);
    group.add(&mic.row);
    let join = pill("Entrar", true);
    let content = column(&[group.upcast_ref(), join.upcast_ref()]);

    join.connect_clicked({
        let ui = ui.clone();
        let mic = mic.clone();
        move |_| {
            let link = link_row.text().trim().to_owned();
            if link.is_empty() {
                ui.error("Falta o link", "Cole o link que quem transmite mandou.");
                return;
            }
            let Some(name) = valid_name(&name.text()) else {
                ui.error("Nome inválido", "Use um nome de 1 a 32 caracteres.");
                return;
            };
            match video_page(&ui, link, name, mic.choice()) {
                Ok(page) => ui.nav.push(&page),
                Err(err) => ui.error("Não foi possível abrir o vídeo", &err.to_string()),
            }
        }
    });
    let page = page("Entrar numa sala", None, &clamped(&content), true);
    page.connect_hidden(move |_| mic.stop_watching());
    page
}

fn video_page(
    ui: &Ui,
    link: String,
    name: String,
    microphone: Microphone,
) -> anyhow::Result<adw::NavigationPage> {
    // The sink hands frames to GTK through a paintable created here, on the
    // main thread.
    let sink = gst::ElementFactory::make("gtk4paintablesink").build()?;
    let paintable = sink.property::<gdk::Paintable>("paintable");
    let picture = gtk::Picture::builder()
        .paintable(&paintable)
        .content_fit(gtk::ContentFit::Contain)
        .hexpand(true)
        .vexpand(true)
        .build();
    picture.add_css_class("video");

    let status = gtk::Label::builder()
        .label("Conectando…")
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .css_classes(["osd", "title-2"])
        .build();
    let overlay = gtk::Overlay::builder().child(&picture).build();
    overlay.add_overlay(&status);

    let leave = gtk::Button::builder().label("Sair").build();
    let fullscreen = gtk::Button::builder()
        .icon_name("view-fullscreen-symbolic")
        .tooltip_text("Tela cheia (duplo clique no vídeo)")
        .build();
    // Voice: microphone toggle and a popover with everyone's volume.
    let (voice_tx, mut voice_rx) = unbounded_channel::<SessionControl>();
    let voice = VoicePanel::new(
        "Na sala",
        "Ninguém ainda",
        microphone != Microphone::None,
        voice_tx.clone(),
    );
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
    mic_toggle.connect_active_notify(|button| {
        button.set_icon_name(if button.is_active() {
            "audio-input-microphone-symbolic"
        } else {
            "microphone-sensitivity-muted-symbolic"
        });
    });
    let transmission = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 2.0, 0.05);
    transmission.set_value(1.0);
    transmission.add_mark(1.0, gtk::PositionType::Bottom, None);
    transmission.set_width_request(140);
    transmission.set_valign(gtk::Align::Center);
    transmission.connect_value_changed({
        let voice_tx = voice_tx.clone();
        move |scale| {
            let _ = voice_tx.send(SessionControl::SetTransmissionVolume(scale.value()));
        }
    });
    let transmission_row = adw::ActionRow::builder()
        .title("Som da transmissão")
        .build();
    transmission_row.add_suffix(&transmission);
    let transmission_group = adw::PreferencesGroup::builder().title("Volume").build();
    transmission_group.add(&transmission_row);
    let popover_content = column(&[
        transmission_group.upcast_ref(),
        voice.mic_group.upcast_ref(),
        voice.people.upcast_ref(),
    ]);
    popover_content.set_width_request(380);
    let people = gtk::MenuButton::builder()
        .icon_name("system-users-symbolic")
        .tooltip_text("Volume e quem está na sala")
        .popover(&gtk::Popover::builder().child(&popover_content).build())
        .build();

    let chat = ChatPanel::new(&overlay, voice_tx.clone(), false);
    let header = adw::HeaderBar::new();
    header.pack_start(&leave);
    header.pack_end(&fullscreen);
    header.pack_end(&chat.toggle);
    header.pack_end(&people);
    header.pack_end(&mic_toggle);
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&chat.split));

    let toggle_fullscreen = {
        let window = ui.window.clone();
        let toolbar = toolbar.clone();
        move || {
            let full = !window.is_fullscreen();
            window.set_fullscreened(full);
            toolbar.set_reveal_top_bars(!full);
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
        let toolbar = toolbar.clone();
        move |_, key, _, _| {
            if key == gdk::Key::Escape && window.is_fullscreen() {
                window.set_fullscreened(false);
                toolbar.set_reveal_top_bars(true);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }
    });
    toolbar.add_controller(keys);

    leave.connect_clicked({
        let ui = ui.clone();
        move |button| {
            button.set_sensitive(false);
            if let Some(stop) = ui.state.borrow_mut().stop.take() {
                let _ = stop.send(());
            }
        }
    });

    let (tx, mut rx) = unbounded_channel();
    let handle = viewer::start(link, name, microphone, sink, tx);
    ui.state.borrow_mut().stop = Some(handle.stop);
    let session_voice = handle.voice;
    glib::spawn_future_local(async move {
        while let Some(control) = voice_rx.recv().await {
            let _ = session_voice.send(control);
        }
    });
    let page = page("Assistindo", None, &toolbar, false);
    glib::spawn_future_local({
        let ui = ui.clone();
        let page = page.clone();
        async move {
            // Back in the room after a drop, until the video returns.
            let mut reconnecting = false;
            while let Some(update) = rx.recv().await {
                match update {
                    ViewerUpdate::Event(ViewerEvent::Joined { host, host_name }) => {
                        page.set_title(&format!("Tela de {host_name}"));
                        status.set_label(&if reconnecting {
                            format!("Reconectando a {host_name}…")
                        } else {
                            format!("Conectando a {host_name}…")
                        });
                        voice.add(host, &format!("{host_name} (transmitindo)"));
                        chat.set_name(host, &host_name);
                    }
                    ViewerUpdate::Event(ViewerEvent::PeerJoined { peer, name }) => {
                        voice.add(peer, &name);
                        chat.joined(peer, &name);
                    }
                    ViewerUpdate::Event(ViewerEvent::PeerLeft { peer }) => {
                        voice.remove(peer);
                        chat.left(peer);
                    }
                    ViewerUpdate::Event(ViewerEvent::Voice(event)) => voice.update(&event),
                    ViewerUpdate::Event(ViewerEvent::Chat(event)) => chat.update(&event),
                    ViewerUpdate::Event(ViewerEvent::Connected) => {
                        reconnecting = false;
                        status.set_visible(false);
                    }
                    ViewerUpdate::Event(ViewerEvent::Interrupted) => {
                        status.set_label("Conexão instável…");
                        status.set_visible(true);
                    }
                    ViewerUpdate::Event(ViewerEvent::Reconnecting) => {
                        reconnecting = true;
                        status.set_label("A conexão caiu. Reconectando…");
                        status.set_visible(true);
                    }
                    ViewerUpdate::Event(ViewerEvent::SignalingLost) => {}
                    ViewerUpdate::Finished(result) => {
                        if ui.window.is_fullscreen() {
                            ui.window.set_fullscreened(false);
                        }
                        match result {
                            Ok(ViewerEnd::RoomClosed { .. }) => {
                                ui.toast("Quem transmitia encerrou a transmissão")
                            }
                            Ok(ViewerEnd::Unreachable) => ui.error(
                                "Não deu para conectar a quem transmite",
                                &unreachable_explanation(),
                            ),
                            Ok(ViewerEnd::ConnectionLost) => {
                                ui.error(
                                    "Conexão perdida",
                                    "A conexão direta com quem transmite caiu e não voltou \
                                     em 2 minutos. Se quem transmite ainda estiver no ar, \
                                     entre de novo pelo mesmo link.",
                                );
                            }
                            Ok(_) => {}
                            Err(message) => ui.error("Não foi possível assistir", &message),
                        }
                        ui.session_over();
                        break;
                    }
                }
            }
        }
    });
    Ok(page)
}

// ------------------------------------------------------------- helpers ----

/// Why a direct connection never opened, and what to try (pt-BR).
fn unreachable_explanation() -> String {
    "O Harmony liga os computadores direto, sem passar por servidor. A rede de um dos \
     lados (a sua ou a da outra pessoa) bloqueia esse tipo de conexão: acontece com \
     algumas operadoras e redes de empresa ou faculdade.\n\n\
     O que tentar:\n\
     • outra rede, como o roteador do celular, em um dos lados;\n\
     • uma VPN direta entre os dois computadores, como o Tailscale (grátis), e \
     transmitir de novo com ela ligada."
        .into()
}

/// First entries of the microphone list; the system's sources follow.
const MIC_DEFAULT: u32 = 0;
const MIC_NONE: u32 = 1;
const MIC_FIXED: u32 = 2;

/// "Microfone" choice: the system default, none (listen only), or one of
/// the capture sources PipeWire has right now (kept up to date).
#[derive(Clone)]
struct MicPicker {
    row: adw::ComboRow,
    model: gtk::StringList,
    /// Listed after the fixed entries, in the same order.
    inputs: Rc<RefCell<Vec<AudioInput>>>,
    /// Feeds the list; dropped when the page goes away.
    watcher: Rc<RefCell<Option<Patchbay>>>,
}

impl MicPicker {
    fn new() -> Self {
        let model = gtk::StringList::new(&["Microfone padrão do sistema", "Nenhum (só ouvir)"]);
        let row = adw::ComboRow::builder()
            .title("Microfone")
            .subtitle("Para conversar durante a transmissão")
            .model(&model)
            .build();
        let picker = Self {
            row,
            model,
            inputs: Rc::default(),
            watcher: Rc::default(),
        };

        let (tx, mut rx) = unbounded_channel::<Vec<AudioInput>>();
        match Patchbay::watch_inputs(move |inputs| {
            let _ = tx.send(inputs);
        }) {
            Ok(watcher) => *picker.watcher.borrow_mut() = Some(watcher),
            // The fixed entries still work.
            Err(err) => tracing::warn!("cannot list microphones: {err}"),
        }
        glib::spawn_future_local({
            let picker = picker.clone();
            async move {
                while let Some(inputs) = rx.recv().await {
                    picker.show(inputs);
                }
            }
        });
        picker
    }

    /// Replaces the listed sources, keeping the current choice when that
    /// source is still there (else back to the system default).
    fn show(&self, inputs: Vec<AudioInput>) {
        let before = self.choice();
        let labels: Vec<&str> = inputs.iter().map(|i| i.description.as_str()).collect();
        let listed = self.model.n_items().saturating_sub(MIC_FIXED);
        self.model.splice(MIC_FIXED, listed, &labels);
        let selected = match &before {
            Microphone::None => MIC_NONE,
            Microphone::Target(name) => inputs
                .iter()
                .position(|i| &i.node_name == name)
                .and_then(|i| u32::try_from(i).ok())
                .map_or(MIC_DEFAULT, |i| i + MIC_FIXED),
            Microphone::Default | Microphone::Test => MIC_DEFAULT,
        };
        *self.inputs.borrow_mut() = inputs;
        self.row.set_selected(selected);
    }

    fn choice(&self) -> Microphone {
        match self.row.selected() {
            MIC_DEFAULT => Microphone::Default,
            MIC_NONE => Microphone::None,
            n => usize::try_from(n - MIC_FIXED)
                .ok()
                .and_then(|i| self.inputs.borrow().get(i).cloned())
                .map_or(Microphone::Default, |input| {
                    Microphone::Target(input.node_name)
                }),
        }
    }

    fn stop_watching(&self) {
        self.watcher.borrow_mut().take();
    }
}

/// A page with a header bar (only the home and setup pages can go back).
fn page(
    title: &str,
    tag: Option<&str>,
    child: &impl IsA<gtk::Widget>,
    can_pop: bool,
) -> adw::NavigationPage {
    let content: gtk::Widget = if child.is::<adw::ToolbarView>() {
        child.clone().upcast()
    } else {
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&adw::HeaderBar::new());
        toolbar.set_content(Some(child));
        toolbar.upcast()
    };
    let page = adw::NavigationPage::builder()
        .title(title)
        .child(&content)
        .can_pop(can_pop)
        .build();
    if let Some(tag) = tag {
        page.set_tag(Some(tag));
    }
    page
}

fn pill(label: &str, suggested: bool) -> gtk::Button {
    let button = gtk::Button::builder()
        .label(label)
        .halign(gtk::Align::Center)
        .css_classes(["pill"])
        .build();
    if suggested {
        button.add_css_class("suggested-action");
    }
    button
}

fn column(children: &[&gtk::Widget]) -> gtk::Box {
    let column = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(24)
        .margin_top(24)
        .margin_bottom(24)
        .margin_start(12)
        .margin_end(12)
        .build();
    for child in children {
        column.append(*child);
    }
    column
}

fn clamped(child: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    let clamp = adw::Clamp::builder().maximum_size(560).child(child).build();
    gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&clamp)
        .build()
}

fn default_name() -> String {
    let real = glib::real_name().to_string_lossy().trim().to_owned();
    let name = if real.is_empty() || real == "Unknown" {
        glib::user_name().to_string_lossy().into_owned()
    } else {
        real
    };
    name.chars().take(MAX_NAME_CHARS).collect()
}

fn valid_name(text: &str) -> Option<String> {
    let name = text.trim();
    (!name.is_empty() && name.chars().count() <= MAX_NAME_CHARS).then(|| name.to_owned())
}
