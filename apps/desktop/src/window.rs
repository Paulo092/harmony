//! The window: home (Criar uma sala / Entrar numa sala), the pages that ask
//! for a name and microphone, and the room itself (see [`crate::room_page`]).
//! UI text is pt-BR.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use harmony_media::voice::Microphone;
use tokio::sync::mpsc::unbounded_channel;
use tokio::sync::oneshot;

use harmony_audio_patchbay::{AppKey, AudioApp, AudioInput, Patchbay};

use crate::room::RoomOptions;
use crate::room_page::room_page;
use crate::share::AudioChoice;

const HOME: &str = "home";
const MAX_NAME_CHARS: usize = 32;

/// Shared by the pages: the running session, if any.
#[derive(Default)]
pub(crate) struct State {
    /// Sending (or dropping) it stops the session.
    pub(crate) stop: Option<oneshot::Sender<()>>,
    /// The window waits for the session to end before closing.
    closing: bool,
}

#[derive(Clone)]
pub(crate) struct Ui {
    pub(crate) window: adw::ApplicationWindow,
    nav: adw::NavigationView,
    toasts: adw::ToastOverlay,
    pub(crate) state: Rc<RefCell<State>>,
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

    // Opened from an invite: straight into the room, as clicking it would.
    if let Some(link) = link {
        nav.push(&join_page(&ui, Some(&link)));
        let name = valid_name(&default_name()).unwrap_or_else(|| "Convidado".into());
        let options = RoomOptions {
            link: Some(link),
            name,
            microphone: Microphone::Default,
        };
        nav.push(&room_page(&ui, options));
    }
}

impl Ui {
    pub(crate) fn error(&self, heading: &str, body: &str) {
        let dialog = adw::AlertDialog::new(Some(heading), Some(body));
        dialog.add_response("ok", "OK");
        dialog.present(Some(&self.window));
    }

    pub(crate) fn toast(&self, text: &str) {
        self.toasts.add_toast(adw::Toast::new(text));
    }

    /// Back to the home page once a session is over.
    pub(crate) fn session_over(&self) {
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
    let create = pill("Criar uma sala", true);
    let join = pill("Entrar numa sala", false);
    let buttons = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .halign(gtk::Align::Center)
        .build();
    buttons.append(&create);
    buttons.append(&join);

    let status = adw::StatusPage::builder().title("Harmony");
    let status = match app_logo() {
        Some(logo) => status.paintable(&logo),
        None => status.icon_name("video-display-symbolic"),
    };
    let status = status
        .description(
            "Uma sala para até 5 pessoas, com voz, chat e telas compartilhadas, \
             direto entre os computadores.",
        )
        .child(&buttons)
        .build();

    create.connect_clicked({
        let ui = ui.clone();
        move |_| ui.nav.push(&create_page(&ui))
    });
    join.connect_clicked({
        let ui = ui.clone();
        move |_| ui.nav.push(&join_page(&ui, None))
    });
    page("Harmony", Some(HOME), &status, true)
}

/// The app icon, rasterised at twice the page's 128 px so it stays sharp on
/// HiDPI screens. `None` if the SVG loader (librsvg) is missing.
fn app_logo() -> Option<gtk::gdk::Paintable> {
    use gtk::{gdk, gdk_pixbuf, gio};
    let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from_static(crate::APP_ICON));
    match gdk_pixbuf::Pixbuf::from_stream_at_scale(&stream, 256, 256, true, gio::Cancellable::NONE)
    {
        Ok(pixbuf) => Some(gdk::Texture::for_pixbuf(&pixbuf).upcast()),
        Err(err) => {
            tracing::warn!("cannot load the app icon: {err}");
            None
        }
    }
}

fn create_page(ui: &Ui) -> adw::NavigationPage {
    let name = adw::EntryRow::builder()
        .title("Seu nome")
        .text(default_name())
        .build();
    let mic = MicPicker::new();
    let group = adw::PreferencesGroup::builder()
        .description(
            "A sala fica aberta enquanto você estiver nela. Depois de criar, mande o link \
             para quem vai participar.",
        )
        .build();
    group.add(&name);
    group.add(&mic.row);
    let create = pill("Criar sala", true);
    let content = column(&[group.upcast_ref(), create.upcast_ref()]);

    create.connect_clicked({
        let ui = ui.clone();
        let mic = mic.clone();
        move |_| {
            let Some(name) = valid_name(&name.text()) else {
                ui.error("Nome inválido", "Use um nome de 1 a 32 caracteres.");
                return;
            };
            let options = RoomOptions {
                link: None,
                name,
                microphone: mic.choice(),
            };
            ui.nav.push(&room_page(&ui, options));
        }
    });
    let page = page("Criar uma sala", None, &clamped(&content), true);
    page.connect_hidden(move |_| mic.stop_watching());
    page
}

// --------------------------------------------------------------- audio ----

type OnAudioChange = Box<dyn Fn(AudioChoice)>;

const MODE_NONE: u32 = 0;
const MODE_EVERYTHING: u32 = 1;
const MODE_ONLY: u32 = 2;

/// Audio mode plus the live list of apps playing audio, each with a switch.
/// Used before sharing and, live, during the transmission.
#[derive(Clone)]
pub(crate) struct AudioControls {
    pub(crate) group: adw::PreferencesGroup,
    mode: adw::ComboRow,
    pub(crate) apps: adw::PreferencesGroup,
    chosen: Rc<RefCell<BTreeSet<AppKey>>>,
    /// Feeds the list; dropped when the page goes away.
    watcher: Rc<RefCell<Option<Patchbay>>>,
    on_change: Rc<RefCell<Option<OnAudioChange>>>,
}

impl AudioControls {
    pub(crate) fn new(initial: &AudioChoice) -> Self {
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

    pub(crate) fn choice(&self) -> AudioChoice {
        match self.mode.selected() {
            MODE_NONE => AudioChoice::None,
            MODE_EVERYTHING => AudioChoice::Everything,
            _ => AudioChoice::Only(self.chosen.borrow().iter().cloned().collect()),
        }
    }

    pub(crate) fn connect_changed(&self, callback: impl Fn(AudioChoice) + 'static) {
        *self.on_change.borrow_mut() = Some(Box::new(callback));
    }

    fn changed(&self) {
        if let Some(callback) = self.on_change.borrow().as_ref() {
            callback(self.choice());
        }
    }

    pub(crate) fn set_adjustable(&self, adjustable: bool) {
        self.group.set_sensitive(adjustable);
        self.apps.set_sensitive(adjustable);
        if !adjustable {
            self.group.set_description(Some(
                "O PipeWire não deixou separar os apps: não dá para mudar o áudio agora.",
            ));
        }
    }

    pub(crate) fn stop_watching(&self) {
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

// ---------------------------------------------------------------- join ----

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
                ui.error("Falta o link", "Cole o link do convite.");
                return;
            }
            let Some(name) = valid_name(&name.text()) else {
                ui.error("Nome inválido", "Use um nome de 1 a 32 caracteres.");
                return;
            };
            let options = RoomOptions {
                link: Some(link),
                name,
                microphone: mic.choice(),
            };
            ui.nav.push(&room_page(&ui, options));
        }
    });
    let page = page("Entrar numa sala", None, &clamped(&content), true);
    page.connect_hidden(move |_| mic.stop_watching());
    page
}

// ------------------------------------------------------------- helpers ----

/// Why a direct connection never opened, and what to try (pt-BR).
pub(crate) fn unreachable_explanation() -> String {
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
pub(crate) struct MicPicker {
    pub(crate) row: adw::ComboRow,
    model: gtk::StringList,
    /// Listed after the fixed entries, in the same order.
    inputs: Rc<RefCell<Vec<AudioInput>>>,
    /// Feeds the list; dropped when the page goes away.
    watcher: Rc<RefCell<Option<Patchbay>>>,
}

impl MicPicker {
    pub(crate) fn new() -> Self {
        let model = gtk::StringList::new(&["Microfone padrão do sistema", "Nenhum (só ouvir)"]);
        let row = adw::ComboRow::builder()
            .title("Microfone")
            .subtitle("Para conversar na sala")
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
pub(crate) fn page(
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

pub(crate) fn pill(label: &str, suggested: bool) -> gtk::Button {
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

pub(crate) fn column(children: &[&gtk::Widget]) -> gtk::Box {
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

pub(crate) fn clamped(child: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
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
