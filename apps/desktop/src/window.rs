//! The window: home (Transmitir / Entrar numa sala), the host's page with the
//! invite link and viewers, and the viewer's video page. UI text is pt-BR.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib};
use telap2p_media::gst;
use telap2p_media::session::{HostEnd, HostEvent, ViewerEnd, ViewerEvent};
use telap2p_protocol::PeerId;
use tokio::sync::mpsc::unbounded_channel;
use tokio::sync::oneshot;

use telap2p_audio_patchbay::{AppKey, AudioApp, Patchbay};

use crate::host::{self, AudioChoice, HostOptions, HostUpdate};
use crate::viewer::{self, ViewerUpdate};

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
        .title("TelaP2P")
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
        match video_page(&ui, link, name) {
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
        .title("TelaP2P")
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
    page("TelaP2P", Some(HOME), &status, true)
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
    let group = adw::PreferencesGroup::new();
    group.add(&name);
    group.add(&quality);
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
            };
            ui.nav.push(&host_live_page(&ui, options));
        }
    });
    let page = page("Transmitir", None, &clamped(&content), true);
    // The app list is only needed while this page is on screen.
    page.connect_hidden(move |_| audio.stop_watching());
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
                "Todo o computador (menos o TelaP2P)",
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
            .description("Aparecem os apps tocando som agora. O TelaP2P nunca entra.")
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

    let viewers_group = adw::PreferencesGroup::builder()
        .title("Quem está assistindo")
        .visible(false)
        .build();
    let nobody = adw::ActionRow::builder()
        .title("Ninguém entrou ainda")
        .build();
    viewers_group.add(&nobody);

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
        viewers_group.upcast_ref(),
        audio.group.upcast_ref(),
        audio.apps.upcast_ref(),
        stop.upcast_ref(),
    ]);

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
    glib::spawn_future_local({
        let ui = ui.clone();
        let audio = audio.clone();
        async move {
            let mut rows: BTreeMap<PeerId, adw::ActionRow> = BTreeMap::new();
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
                        viewers_group.set_visible(true);
                    }
                    HostUpdate::Event(HostEvent::ViewerJoined { peer, name }) => {
                        let row = adw::ActionRow::builder()
                            .title(&name)
                            .subtitle("Conectando…")
                            .build();
                        viewers_group.add(&row);
                        rows.insert(peer, row);
                        nobody.set_visible(false);
                        ui.toast(&format!("{name} entrou na sala"));
                    }
                    HostUpdate::Event(HostEvent::ViewerConnected { peer }) => {
                        if let Some(row) = rows.get(&peer) {
                            row.set_subtitle("Assistindo");
                        }
                    }
                    HostUpdate::Event(HostEvent::ViewerInterrupted { peer }) => {
                        if let Some(row) = rows.get(&peer) {
                            row.set_subtitle("Conexão instável…");
                        }
                    }
                    HostUpdate::Event(HostEvent::ViewerLeft { peer }) => {
                        if let Some(row) = rows.remove(&peer) {
                            viewers_group.remove(&row);
                        }
                        nobody.set_visible(rows.is_empty());
                    }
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
    let page = page("Transmitindo", None, &clamped(&content), false);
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
    let group = adw::PreferencesGroup::new();
    group.add(&link_row);
    group.add(&name);
    let join = pill("Entrar", true);
    let content = column(&[group.upcast_ref(), join.upcast_ref()]);

    join.connect_clicked({
        let ui = ui.clone();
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
            match video_page(&ui, link, name) {
                Ok(page) => ui.nav.push(&page),
                Err(err) => ui.error("Não foi possível abrir o vídeo", &err.to_string()),
            }
        }
    });
    page("Entrar numa sala", None, &clamped(&content), true)
}

fn video_page(ui: &Ui, link: String, name: String) -> anyhow::Result<adw::NavigationPage> {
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
    let header = adw::HeaderBar::new();
    header.pack_start(&leave);
    header.pack_end(&fullscreen);
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&overlay));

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
    ui.state.borrow_mut().stop = Some(viewer::start(link, name, sink, tx));
    let page = page("Assistindo", None, &toolbar, false);
    glib::spawn_future_local({
        let ui = ui.clone();
        let page = page.clone();
        async move {
            while let Some(update) = rx.recv().await {
                match update {
                    ViewerUpdate::Event(ViewerEvent::Joined { host_name }) => {
                        page.set_title(&format!("Tela de {host_name}"));
                        status.set_label(&format!("Conectando a {host_name}…"));
                    }
                    ViewerUpdate::Event(ViewerEvent::Connected) => status.set_visible(false),
                    ViewerUpdate::Event(ViewerEvent::Interrupted) => {
                        status.set_label("Conexão instável…");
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
                            Ok(ViewerEnd::ConnectionLost) => {
                                ui.error(
                                    "Conexão perdida",
                                    "A conexão direta com quem transmite caiu.",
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
