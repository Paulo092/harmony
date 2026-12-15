//! The window: home (name, microphone, then join a room or open one) and the
//! room itself (see [`crate::room_page`]). UI text is pt-BR.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use harmony_media::voice::Microphone;
use tokio::sync::mpsc::unbounded_channel;
use tokio::sync::oneshot;

use harmony_audio_patchbay::{AppKey, AudioApp, AudioInput, Patchbay};
use harmony_protocol::{MAX_NAME_CHARS, display_name};

use crate::faces::{self, Who};
use crate::profile;
use crate::room::RoomOptions;
use crate::room_page::room_page;
use crate::share::AudioChoice;
use crate::sounds::HomeMusic;
use crate::widgets::{label, paragraph, section, text_button};

const HOME: &str = "home";
/// The line between the halves of the home card, by how they are placed.
const SECOND_BESIDE: &str = "harmony-beside";
const SECOND_BELOW: &str = "harmony-below";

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
    /// Shown only in developer mode.
    dev_widgets: Rc<RefCell<Vec<glib::WeakRef<gtk::Widget>>>>,
}

pub fn build(app: &adw::Application, link: Option<String>) {
    let nav = adw::NavigationView::new();
    let toasts = adw::ToastOverlay::new();
    toasts.set_child(Some(&nav));
    // Over everything: where a card shows large (`card::spotlight`).
    let stage = gtk::Overlay::builder().child(&toasts).build();
    crate::card::set_stage(&stage, &toasts);
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Harmony")
        .default_width(1180)
        .default_height(760)
        .width_request(360)
        .height_request(360)
        .content(&stage)
        .build();
    let ui = Ui {
        window: window.clone(),
        nav: nav.clone(),
        toasts,
        state: Rc::default(),
        dev_widgets: Rc::default(),
    };

    nav.add(&home_page(&ui, link.as_deref()));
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
    dev_mode_key(&ui);
    window.present();

    // Opened from an invite: the link is filled in on the home page, and the
    // room only opens on "Entrar". A web page can open `harmony://` links;
    // it must not take anyone into a stranger's room with the microphone on.
    if link.is_some() {
        ui.toast("Convite aberto: confira seu nome e o microfone e clique em Entrar");
    }
}

/// F1 anywhere in the window turns developer mode on or off.
fn dev_mode_key(ui: &Ui) {
    let toggle = gtk::CallbackAction::new({
        let ui = ui.clone();
        move |_, _| {
            let on = crate::toggle_dev_mode();
            ui.toast(if on {
                "Modo desenvolvedor ligado"
            } else {
                "Modo desenvolvedor desligado"
            });
            ui.dev_widgets
                .borrow_mut()
                .retain(|widget| widget.upgrade().inspect(|w| w.set_visible(on)).is_some());
            glib::Propagation::Stop
        }
    });
    let shortcuts = gtk::ShortcutController::new();
    shortcuts.set_scope(gtk::ShortcutScope::Global);
    shortcuts.add_shortcut(gtk::Shortcut::new(
        gtk::ShortcutTrigger::parse_string("F1"),
        Some(toggle),
    ));
    ui.window.add_controller(shortcuts);
}

impl Ui {
    pub(crate) fn error(&self, heading: &str, body: &str) {
        let dialog = adw::AlertDialog::new(Some(heading), Some(body));
        dialog.add_response("ok", "OK");
        dialog.present(Some(&self.window));
    }

    /// "Registro" (the app's log), for the header bars; only in developer
    /// mode.
    pub(crate) fn log_button(&self) -> gtk::Button {
        let button = gtk::Button::builder()
            .icon_name("utilities-terminal-symbolic")
            .tooltip_text("Registro do app")
            .css_classes(["flat"])
            .visible(crate::dev_mode())
            .build();
        button.connect_clicked({
            let window = self.window.clone();
            move |_| crate::logfile::dialog(&window)
        });
        self.dev_widgets
            .borrow_mut()
            .push(button.upcast_ref::<gtk::Widget>().downgrade());
        button
    }

    pub(crate) fn toast(&self, text: &str) {
        self.toast_for(text, 5);
    }

    /// A toast that stays `seconds` (0: until closed), for longer advice.
    pub(crate) fn toast_for(&self, text: &str, seconds: u32) {
        // Toasts may carry people's names: never as markup.
        let toast = adw::Toast::new(text);
        toast.set_use_markup(false);
        toast.set_timeout(seconds);
        self.toasts.add_toast(toast);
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

/// One card: who you are on top, then "Entrar numa sala" beside "Criar sala"
/// (stacked in a narrow window). `link`: an invite to fill in.
fn home_page(ui: &Ui, link: Option<&str>) -> adw::NavigationPage {
    // ---- who you are
    let name = gtk::Entry::builder()
        .text(default_name())
        .max_length(i32::try_from(MAX_NAME_CHARS).unwrap_or(i32::MAX))
        .width_chars(16)
        .valign(gtk::Align::Center)
        .css_classes(["harmony-field"])
        .build();
    name.update_property(&[gtk::accessible::Property::Label("Seu nome")]);
    faces::set_name(Who::Me, &name.text());
    let avatar = faces::avatar(Who::Me, &name.text(), 32);
    name.connect_changed(|name| faces::set_name(Who::Me, &name.text()));
    // The avatar opens the profile, and so does a button for it.
    avatar.set_cursor_from_name(Some("pointer"));
    avatar.set_tooltip_text(Some("Editar seu perfil"));
    let click = gtk::GestureClick::new();
    click.connect_released(|gesture, _, _, _| {
        if let Some(avatar) = gesture.widget() {
            profile::editor(&avatar);
        }
    });
    avatar.add_controller(click);
    let edit_profile = gtk::Button::builder()
        .icon_name("document-edit-symbolic")
        .tooltip_text("Editar seu perfil: foto, fundo, cor e uma descrição")
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    edit_profile.connect_clicked(profile::editor);
    let collection = gtk::Button::builder()
        .child(
            &adw::ButtonContent::builder()
                .icon_name("view-grid-symbolic")
                .label("Coleção")
                .build(),
        )
        .tooltip_text("Os cartões de quem você encontrou")
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .margin_start(8)
        .build();
    collection.connect_clicked(crate::collection::dialog);
    let brand = label("HARMONY", &["harmony-brand"]);
    brand.set_hexpand(true);
    let top = row(12);
    if let Some(logo) = app_logo() {
        let logo = gtk::Image::from_paintable(Some(&logo));
        logo.set_pixel_size(40);
        top.append(&logo);
    }
    top.append(&brand);
    top.append(&avatar);
    top.append(&name);
    top.append(&edit_profile);
    top.append(&collection);
    set_margins(&top, 20, 24);

    let mic = MicPicker::new();
    let mic_list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    mic_list.append(&mic.row);
    set_margins(&mic_list, 16, 24);

    // ---- join
    let link_entry = gtk::Entry::builder()
        .text(link.unwrap_or_default())
        .placeholder_text("https://…")
        .css_classes(["harmony-field"])
        .build();
    link_entry.update_property(&[gtk::accessible::Property::Label("Link do convite")]);
    let join = text_button("Entrar", true);
    let join_side = home_side(
        "Entrar numa sala",
        "Cole o link que te mandaram.",
        &[
            section("Link do convite").upcast_ref(),
            link_entry.upcast_ref(),
        ],
        &join,
    );

    // ---- create
    let create = text_button("Criar sala", false);
    let create_side = home_side(
        "Criar sala",
        "Você recebe um link para convidar até 4 pessoas. A sala fica aberta enquanto você \
         estiver nela.",
        &[],
        &create,
    );

    create_side.add_css_class(SECOND_BESIDE);
    let sides = gtk::Box::builder().homogeneous(true).build();
    sides.append(&join_side);
    sides.append(&create_side);

    let panel = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .css_classes(["harmony-panel"])
        .build();
    panel.append(&top);
    panel.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    panel.append(&mic_list);
    panel.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    panel.append(&sides);
    let footnote = paragraph(
        "Voz, telas e mensagens vão criptografadas direto entre os participantes.",
        &["harmony-muted", "harmony-small"],
    );
    footnote.set_justify(gtk::Justification::Center);
    footnote.set_xalign(0.5);
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(16)
        .valign(gtk::Align::Center)
        .build();
    content.append(&panel);
    content.append(&footnote);
    set_margins(&content, 24, 16);
    let clamp = adw::Clamp::builder()
        .maximum_size(820)
        .child(&content)
        .build();
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&clamp)
        .build();

    let bin = adw::BreakpointBin::builder()
        .width_request(340)
        .height_request(200)
        .child(&scroller)
        .build();
    let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        640.0,
        adw::LengthUnit::Sp,
    ));
    narrow.add_setter(
        &sides,
        "orientation",
        Some(&gtk::Orientation::Vertical.to_value()),
    );
    narrow.add_setter(&brand, "visible", Some(&false.to_value()));
    narrow.add_setter(&sides, "homogeneous", Some(&false.to_value()));
    narrow.add_setter(
        &create_side,
        "css-classes",
        Some(&vec![SECOND_BELOW.to_owned()].to_value()),
    );
    bin.add_breakpoint(narrow);

    // ---- wiring
    let enter = {
        let ui = ui.clone();
        let mic = mic.clone();
        move |link: Option<String>| {
            let Some(name) = valid_name(&name.text()) else {
                ui.error(
                    "Nome inválido",
                    "Use um nome de 1 a 32 caracteres, numa linha só e sem símbolos de controle.",
                );
                return;
            };
            let options = RoomOptions {
                link,
                name,
                microphone: mic.choice(),
            };
            ui.nav.push(&room_page(&ui, options));
        }
    };
    create.connect_clicked({
        let enter = enter.clone();
        move |_| enter(None)
    });
    let join_room = {
        let ui = ui.clone();
        let entry = link_entry.clone();
        move || {
            let link = entry.text().trim().to_owned();
            if link.is_empty() {
                ui.error("Falta o link", "Cole o link do convite.");
                return;
            }
            enter(Some(link));
        }
    };
    join.connect_clicked({
        let join_room = join_room.clone();
        move |_| join_room()
    });
    link_entry.connect_activate(move |_| join_room());

    let music = HomeMusic::new();
    let header = adw::HeaderBar::builder().show_title(false).build();
    header.pack_end(&crate::settings::sound_button());
    header.pack_end(&ui.log_button());
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&bin));
    let page = adw::NavigationPage::builder()
        .title("Harmony")
        .tag(HOME)
        .child(&toolbar)
        .build();
    page.add_css_class("harmony-home");
    // The list of microphones is only kept up to date while it shows.
    page.connect_showing({
        let mic = mic.clone();
        let music = music.clone();
        move |_| {
            mic.watch();
            music.set_showing(true);
        }
    });
    page.connect_shown(move |_| {
        link_entry.grab_focus();
    });
    page.connect_hidden(move |_| {
        mic.stop_watching();
        music.set_showing(false);
    });
    page
}

/// Half of the home card: what it does, its fields, and the button at the
/// bottom (aligned with the other half's).
fn home_side(
    title: &str,
    description: &str,
    fields: &[&gtk::Widget],
    button: &gtk::Button,
) -> gtk::Box {
    let side = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .hexpand(true)
        .build();
    side.append(&label(title, &["harmony-title"]));
    side.append(&paragraph(description, &["harmony-muted"]));
    for (i, field) in fields.iter().enumerate() {
        if i == 0 {
            field.set_margin_top(8);
        }
        side.append(*field);
    }
    button.set_vexpand(true);
    button.set_valign(gtk::Align::End);
    button.set_margin_top(16);
    side.append(button);
    side.add_css_class("harmony-side");
    side
}

/// The app icon, rasterised well above the size shown so it stays sharp on
/// HiDPI screens. `None` if the SVG loader (librsvg) is missing.
fn app_logo() -> Option<gtk::gdk::Paintable> {
    use gtk::{gdk, gdk_pixbuf, gio};
    let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from_static(crate::APP_ICON));
    match gdk_pixbuf::Pixbuf::from_stream_at_scale(&stream, 128, 128, true, gio::Cancellable::NONE)
    {
        Ok(pixbuf) => Some(gdk::Texture::for_pixbuf(&pixbuf).upcast()),
        Err(err) => {
            tracing::warn!("cannot load the app icon: {err}");
            None
        }
    }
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
            .subtitle("O do Harmony nunca entra")
            .model(&gtk::StringList::new(&[
                "Sem áudio",
                "Todo o computador",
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
            .description("Aparecem os apps tocando som agora.")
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
                        .use_markup(false)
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
struct MicPicker {
    row: adw::ComboRow,
    model: gtk::StringList,
    /// Listed after the fixed entries, in the same order.
    inputs: Rc<RefCell<Vec<AudioInput>>>,
    /// Feeds the list; only while the page shows.
    watcher: Rc<RefCell<Option<Patchbay>>>,
}

impl MicPicker {
    fn new() -> Self {
        let model = gtk::StringList::new(&["Microfone padrão do sistema", "Nenhum (só ouvir)"]);
        let row = adw::ComboRow::builder()
            .title("Microfone")
            .subtitle("Para conversar na sala")
            .model(&model)
            .build();
        Self {
            row,
            model,
            inputs: Rc::default(),
            watcher: Rc::default(),
        }
    }

    /// Follows the system's microphones until [`Self::stop_watching`].
    fn watch(&self) {
        if self.watcher.borrow().is_some() {
            return;
        }
        let (tx, mut rx) = unbounded_channel::<Vec<AudioInput>>();
        match Patchbay::watch_inputs(move |inputs| {
            let _ = tx.send(inputs);
        }) {
            Ok(watcher) => *self.watcher.borrow_mut() = Some(watcher),
            // The fixed entries still work.
            Err(err) => tracing::warn!("cannot list microphones: {err}"),
        }
        glib::spawn_future_local({
            let picker = self.clone();
            async move {
                while let Some(inputs) = rx.recv().await {
                    picker.show(inputs);
                }
            }
        });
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

/// A horizontal box.
pub(crate) fn row(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Horizontal, spacing)
}

pub(crate) fn set_margins(widget: &impl IsA<gtk::Widget>, vertical: i32, horizontal: i32) {
    widget.set_margin_top(vertical);
    widget.set_margin_bottom(vertical);
    widget.set_margin_start(horizontal);
    widget.set_margin_end(horizontal);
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
        .propagate_natural_height(true)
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
    display_name(&name)
}

fn valid_name(text: &str) -> Option<String> {
    harmony_protocol::valid_name(text).map(str::to_owned)
}
