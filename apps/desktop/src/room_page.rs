//! The room page, the same for whoever opened the room and whoever joined: a
//! sidebar (who is here, connection, sharing, our microphone) and, beside it,
//! the stage (the transmission in focus, plus a thumbnail per person sharing)
//! over the chat. The stage only exists while someone else shares. UI text is
//! pt-BR.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use gtk::{gdk, glib};
use harmony_media::gst;
use harmony_media::session::{ChatEvent, RoomEnd, RoomEvent, SessionControl, WatchEnd, WatchState};
use harmony_media::voice::Microphone;
use harmony_protocol::{MessageId, PeerId, RoomId};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::chat_message::snippet;
use crate::chat_panel::ChatPanel;
use crate::faces::{self, Who};
use crate::games::{self, GameSpot, GamesPanel};
use crate::notify::{Notifier, Topic};
use crate::profile;
use crate::relay::LinkState;
use crate::room::{self, RoomOptions, RoomUpdate};
use crate::settings;
use crate::share::{self, AudioChoice, ShareHandle, ShareOptions, ShareUpdate};
use crate::sounds::{self, Sound};
use crate::tips::{TIP_SECONDS, Tips};
use crate::voice_panel::{Link, VoicePanel};
use crate::widgets::{icon_button, label, live_badge, paragraph, section, text_button};
use crate::window::{
    AudioControls, Ui, clamped, column, row, set_margins, unreachable_explanation,
};

const CHAT: &str = "chat";
const GAMES: &str = "games";
const STAGE_HINT: &str = "hint";
const STAGE_VIDEO: &str = "video";
const THUMB_WIDTH: i32 = 144;
const THUMB_HEIGHT: i32 = 81;
/// Height of the stage until the user drags the divider.
const STAGE_HEIGHT: i32 = 340;
const SIDEBAR_WIDTH: f64 = 250.0;
/// In full screen, the controls over the video hide after this long without
/// the pointer moving.
const CONTROLS_IDLE: Duration = Duration::from_secs(3);

/// Someone else's transmission: its thumbnail beside the stage.
struct Tile {
    button: gtk::Button,
    thumb: gtk::Picture,
    state: gtk::Label,
    /// Kept here while another transmission has the stage's slider.
    volume: f64,
    /// Created on the first "Assistir"; reused if they share again.
    sink: Option<gst::Element>,
    paintable: Option<gdk::Paintable>,
    watching: bool,
    playing: bool,
}

/// The summary at the bottom of the sidebar.
struct Summary {
    icon: gtk::Image,
    title: gtk::Label,
    detail: gtk::Label,
}

struct Room {
    ui: Ui,
    /// Desktop notifications, while the window is not in use.
    notifier: Rc<Notifier>,
    controls: UnboundedSender<SessionControl>,
    me: Cell<Option<PeerId>>,
    host: Cell<Option<PeerId>>,
    names: RefCell<HashMap<PeerId, String>>,
    banner: adw::Banner,
    title: gtk::Label,
    subtitle: gtk::Label,
    voice: VoicePanel,
    summary: Summary,
    chat: ChatPanel,
    /// Over the chat's area: the chat, or the games.
    lower: gtk::Stack,
    chat_title: gtk::Label,
    games: Rc<GamesPanel>,
    /// Hidden with the chat.
    gallery_button: gtk::Button,
    games_button: gtk::ToggleButton,
    /// In the empty chat, while there is nobody to talk to.
    wait_game: GameSpot,
    /// In the chat while it is empty.
    hint_title: gtk::Label,
    hint_text: gtk::Label,
    /// A tip, while waiting (see [`Room::waiting`]).
    tip: gtk::Label,
    tips: Tips,
    tip_step: Cell<usize>,
    /// The hint's title until we are in.
    opening_title: &'static str,
    /// When the page opened: how long we have been waiting.
    opened: Instant,
    /// Guest: the invite's address does not answer yet; still trying.
    waiting_link: Cell<bool>,
    /// Our room's invite through the tunnel: whether it works yet. `None`
    /// when not checked (joined someone's room, no tunnel).
    link: Cell<Option<LinkState>>,
    /// The open "Convidar" dialog's link status and copy button.
    invite_view: RefCell<Option<(glib::WeakRef<gtk::Label>, glib::WeakRef<gtk::Button>)>>,
    copy_invite: gtk::Button,
    invite: RefCell<Option<String>>,
    /// Where our own room's server answers on this machine (we opened the
    /// room, through the tunnel).
    local_server: RefCell<Option<String>>,
    invite_button: gtk::Button,
    // The stage: the transmission in focus, or a hint, and the thumbnails.
    stage_area: gtk::Box,
    stage: gtk::Stack,
    stage_hint: gtk::Label,
    stage_watch: gtk::Button,
    frame: gtk::AspectFrame,
    picture: gtk::Picture,
    stage_name: gtk::Label,
    stage_status: gtk::Label,
    stage_controls: gtk::Revealer,
    volume: gtk::Scale,
    focused: Cell<Option<PeerId>>,
    thumbs: gtk::Box,
    thumbs_scroller: gtk::ScrolledWindow,
    collapse: gtk::Button,
    /// "Recolher" was clicked.
    collapsed: Cell<bool>,
    /// While collapsed: the stage's height before it.
    open_height: Cell<Option<i32>>,
    tiles: RefCell<BTreeMap<PeerId, Tile>>,
    // What full screen hides.
    paned: gtk::Paned,
    split: adw::OverlaySplitView,
    toolbar: adw::ToolbarView,
    immersive: Cell<bool>,
    /// Whether the sidebar showed before full screen.
    had_sidebar: Cell<bool>,
    fullscreen_handler: RefCell<Option<glib::SignalHandlerId>>,
    // Our sharing.
    share_button: gtk::Button,
    sharing_menu: gtk::Button,
    sharing_watchers: gtk::Label,
    sharing_dialog: adw::Dialog,
    sharing_box: gtk::Box,
    share: RefCell<Option<ShareHandle>>,
    audio_choice: RefCell<AudioChoice>,
    live_audio: RefCell<Option<AudioControls>>,
    watchers: RefCell<BTreeSet<PeerId>>,
    /// Between `Reconnecting` and the next `Joined`: people leaving and
    /// coming back then is our own reconnection, not worth a sound.
    reconnecting: Cell<bool>,
    /// With a microphone and no echo cancellation: advise headphones, once,
    /// on entering.
    advise_headphones: Cell<bool>,
}

pub(crate) fn room_page(ui: &Ui, options: RoomOptions) -> adw::NavigationPage {
    let has_mic = options.microphone != Microphone::None;
    let creating = options.link.is_none();
    let own_name = options.name.clone();
    let (tx, mut rx) = unbounded_channel();
    let handle = room::start(options, tx);
    ui.state.borrow_mut().stop = Some(handle.stop);
    let controls = handle.controls;
    // Our profile now, and again whenever it changes, while in the room.
    let _ = controls.send(SessionControl::SetProfile(Box::new(profile::current())));
    profile::watch({
        let controls = controls.clone();
        move |ours| {
            controls
                .send(SessionControl::SetProfile(Box::new(ours.clone())))
                .is_ok()
        }
    });
    // What we play, while in the room, if the settings let the room see it.
    let (show_game, shown) = tokio::sync::watch::channel(crate::settings::sound().show_game);
    crate::settings::watch_sound(move |s| {
        show_game.send_if_modified(|shown| std::mem::replace(shown, s.show_game) != s.show_game);
        !show_game.is_closed()
    });
    crate::runtime().spawn(crate::playing::follow(controls.clone(), shown));
    // And the song we listen to, the same way.
    let (show_music, shown) = tokio::sync::watch::channel(crate::settings::sound().show_music);
    crate::settings::watch_sound(move |s| {
        show_music.send_if_modified(|shown| std::mem::replace(shown, s.show_music) != s.show_music);
        !show_music.is_closed()
    });
    crate::runtime().spawn(crate::listening::follow(controls.clone(), shown));

    // ---- stage
    let picture = gtk::Picture::builder()
        .content_fit(gtk::ContentFit::Contain)
        .focusable(true)
        .hexpand(true)
        .vexpand(true)
        .build();
    let stage_status = label("", &["harmony-overlay-label"]);
    stage_status.set_halign(gtk::Align::Center);
    stage_status.set_valign(gtk::Align::Center);
    let stage_name = label("", &["harmony-overlay-label"]);
    let tags = row(6);
    tags.append(&live_badge());
    tags.append(&stage_name);
    tags.set_halign(gtk::Align::Start);
    tags.set_valign(gtk::Align::Start);
    set_margins(&tags, 10, 10);
    tags.set_can_target(false);

    let volume = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 2.0, 0.05);
    volume.set_value(1.0);
    volume.set_width_request(110);
    volume.set_tooltip_text(Some("Volume do som desta transmissão"));
    let stop_watching = icon_button("media-playback-stop-symbolic", "Parar de assistir");
    let fullscreen = icon_button(
        "view-fullscreen-symbolic",
        "Tela cheia (duplo clique no vídeo)",
    );
    let bar = row(2);
    bar.add_css_class("harmony-overlay-bar");
    let volume_icon = gtk::Image::from_icon_name("audio-volume-high-symbolic");
    volume_icon.set_margin_start(8);
    bar.append(&volume_icon);
    bar.append(&volume);
    bar.append(&stop_watching);
    bar.append(&fullscreen);
    set_margins(&bar, 10, 10);
    let stage_controls = gtk::Revealer::builder()
        .child(&bar)
        .transition_type(gtk::RevealerTransitionType::Crossfade)
        .reveal_child(true)
        .halign(gtk::Align::End)
        .valign(gtk::Align::End)
        .build();

    let video = gtk::Overlay::builder()
        .child(&picture)
        .overflow(gtk::Overflow::Hidden)
        .css_classes(["harmony-video"])
        .build();
    video.add_overlay(&stage_status);
    video.add_overlay(&tags);
    video.add_overlay(&stage_controls);
    // Keeps the tags and controls on the picture, not on the empty sides.
    let frame = gtk::AspectFrame::builder()
        .ratio(16.0 / 9.0)
        .obey_child(false)
        .child(&video)
        .build();

    let stage_hint = label("", &["harmony-title"]);
    let stage_watch = text_button("Assistir", true);
    stage_watch.set_halign(gtk::Align::Center);
    let hint = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .build();
    hint.append(&stage_hint);
    hint.append(&stage_watch);

    let stage = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .hexpand(true)
        .vexpand(true)
        .build();
    stage.add_named(&hint, Some(STAGE_HINT));
    stage.add_named(&frame, Some(STAGE_VIDEO));

    let thumbs = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .build();
    let thumbs_scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&thumbs)
        .build();
    let stage_row = row(12);
    stage_row.append(&stage);
    stage_row.append(&thumbs_scroller);
    let collapse = gtk::Button::builder()
        .label("Recolher")
        .tooltip_text("Esconder ou mostrar as transmissões")
        .halign(gtk::Align::Center)
        .css_classes(["flat", "harmony-collapse"])
        .build();
    let stage_area = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .css_classes(["harmony-stage"])
        .visible(false)
        .build();
    stage_area.append(&stage_row);
    stage_area.append(&collapse);

    // ---- chat, with the hint it shows while empty
    let chat = ChatPanel::new(&own_name, controls.clone());
    let opening_title = if creating {
        "Abrindo a sala…"
    } else {
        "Entrando na sala…"
    };
    let hint_title = label(opening_title, &["harmony-title"]);
    hint_title.set_halign(gtk::Align::Center);
    let hint_text = paragraph("", &["harmony-muted"]);
    hint_text.set_justify(gtk::Justification::Center);
    hint_text.set_max_width_chars(52);
    hint_text.set_xalign(0.5);
    hint_text.set_visible(false);
    let tips = Tips::new();
    let tip = paragraph(&tip_text(tips.at(0)), &["harmony-muted", "harmony-small"]);
    tip.set_justify(gtk::Justification::Center);
    tip.set_max_width_chars(52);
    tip.set_xalign(0.5);
    tip.set_margin_top(16);
    let copy_invite = text_button("Copiar o link do convite", true);
    copy_invite.set_halign(gtk::Align::Center);
    copy_invite.set_margin_top(8);
    copy_invite.set_visible(false);
    chat.placeholder.append(&hint_title);
    chat.placeholder.append(&hint_text);
    chat.placeholder.append(&copy_invite);
    let wait_game = GameSpot::new({
        let ui = ui.clone();
        move || ui.toast("Jogo pausado. Continue quando quiser pelo botão de jogos.")
    });
    wait_game.root.set_margin_top(8);
    chat.placeholder.append(&wait_game.root);
    chat.placeholder.append(&tip);

    let games = GamesPanel::new();
    // No animation: whatever goes away pauses its game at once.
    let lower = gtk::Stack::new();
    lower.add_named(&chat.root, Some(CHAT));
    lower.add_named(&games.root, Some(GAMES));

    let paned = gtk::Paned::builder()
        .orientation(gtk::Orientation::Vertical)
        .start_child(&stage_area)
        .end_child(&lower)
        .resize_start_child(false)
        .shrink_start_child(false)
        .shrink_end_child(false)
        .position(STAGE_HEIGHT)
        .build();
    let banner = adw::Banner::new("");
    let main = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .build();
    main.append(&banner);
    main.append(&paned);

    let show_sidebar = gtk::ToggleButton::builder()
        .icon_name("sidebar-show-symbolic")
        .tooltip_text("Mostrar quem está na sala")
        .visible(false)
        .build();
    let subtitle = label("", &["harmony-muted", "harmony-small"]);
    let header = adw::HeaderBar::builder().show_title(false).build();
    header.pack_start(&show_sidebar);
    let chat_title = label("Chat da sala", &["heading"]);
    chat_title.set_margin_start(6);
    header.pack_start(&chat_title);
    // In a box: the games hide the subtitle, a very narrow window the box.
    let subtitle_slot = gtk::Box::default();
    subtitle_slot.append(&subtitle);
    header.pack_start(&subtitle_slot);
    header.pack_end(&crate::settings::sound_button());
    header.pack_end(&ui.log_button());
    let games_button = gtk::ToggleButton::builder()
        .icon_name(games::ICON)
        .tooltip_text("Jogos rápidos")
        .css_classes(["flat"])
        .build();
    header.pack_end(&games_button);
    let gallery_button = icon_button("folder-pictures-symbolic", "Galeria da sala");
    gallery_button.connect_clicked({
        let chat = chat.clone();
        move |_| chat.show_gallery()
    });
    header.pack_end(&gallery_button);
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&main));

    // ---- sidebar
    let voice = VoicePanel::new(&own_name, has_mic, controls.clone());
    set_margins(&voice.people, 12, 8);
    let people_scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&voice.people)
        .build();

    let summary = Summary {
        icon: gtk::Image::from_icon_name("network-wireless-signal-excellent-symbolic"),
        title: label("", &["heading", "harmony-small"]),
        detail: label("", &["harmony-muted", "harmony-small"]),
    };
    let summary_texts = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .hexpand(true)
        .build();
    summary_texts.append(&summary.title);
    summary_texts.append(&summary.detail);
    let leave = icon_button("system-log-out-symbolic", "Sair da sala");
    leave.add_css_class("harmony-bad");
    let status_row = row(10);
    status_row.append(&summary.icon);
    status_row.append(&summary_texts);
    status_row.append(&leave);

    let share_button = text_button("Transmitir tela", false);
    share_button.set_tooltip_text(Some("Mostrar sua tela para a sala"));
    share_button.set_sensitive(false);
    let sharing_menu = text_button("Transmitindo", false);
    sharing_menu.add_css_class("destructive-action");
    sharing_menu.set_tooltip_text(Some("Som da transmissão e parar"));
    sharing_menu.set_visible(false);
    let sharing_watchers = paragraph("", &["harmony-muted", "harmony-small"]);
    sharing_watchers.set_visible(false);
    let room_bar = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .build();
    room_bar.append(&status_row);
    room_bar.append(&share_button);
    room_bar.append(&sharing_menu);
    room_bar.append(&sharing_watchers);
    set_margins(&room_bar, 10, 12);
    let footer = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .build();
    for bar in [&room_bar, &voice.own_bar] {
        let section = gtk::Box::builder().css_classes(["harmony-footer"]).build();
        bar.set_hexpand(true);
        section.append(bar);
        footer.append(&section);
    }

    let title = label(if creating { "Sua sala" } else { "Sala" }, &["heading"]);
    title.set_margin_start(6);
    let invite_button = icon_button("contact-new-symbolic", "Convidar para a sala");
    invite_button.set_visible(false);
    let side_header = adw::HeaderBar::builder().show_title(false).build();
    side_header.pack_start(&title);
    side_header.pack_end(&invite_button);
    let sidebar = adw::ToolbarView::new();
    sidebar.add_top_bar(&side_header);
    sidebar.set_content(Some(&people_scroller));
    sidebar.add_bottom_bar(&footer);

    let split = adw::OverlaySplitView::builder()
        .sidebar(&sidebar)
        .content(&toolbar)
        .min_sidebar_width(SIDEBAR_WIDTH)
        .max_sidebar_width(SIDEBAR_WIDTH)
        .build();
    split
        .bind_property("show-sidebar", &show_sidebar, "active")
        .bidirectional()
        .sync_create()
        .build();
    // In a narrow window the sidebar slides over the content instead.
    let bin = adw::BreakpointBin::builder()
        .width_request(340)
        .height_request(300)
        .child(&split)
        .build();
    let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        720.0,
        adw::LengthUnit::Sp,
    ));
    // Only one applies at a time, the last that fits, so it repeats the first.
    let very_narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        440.0,
        adw::LengthUnit::Sp,
    ));
    very_narrow.add_setter(&subtitle_slot, "visible", Some(&false.to_value()));
    for breakpoint in [narrow, very_narrow] {
        breakpoint.add_setter(&split, "collapsed", Some(&true.to_value()));
        breakpoint.add_setter(&show_sidebar, "visible", Some(&true.to_value()));
        bin.add_breakpoint(breakpoint);
    }
    let page = adw::NavigationPage::builder()
        .title("Sala")
        .child(&bin)
        .can_pop(false)
        .build();

    // ---- our transmission, live
    let sharing_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .build();
    set_margins(&sharing_box, 12, 12);
    let sharing_dialog = panel_dialog("Transmitindo", &sharing_box);
    sharing_menu.connect_clicked({
        let window = ui.window.clone();
        let dialog = sharing_dialog.clone();
        move |_| dialog.present(Some(&window))
    });

    let notifier = Notifier::new(&ui.window, {
        let (chat, games) = (chat.clone(), games_button.downgrade());
        move |topic| {
            // Leads to the message: the games may be in the chat's place.
            if topic != Topic::Room {
                if let Some(games) = games.upgrade() {
                    games.set_active(false);
                }
                chat.focus_entry();
            }
        }
    });
    let room = Rc::new(Room {
        ui: ui.clone(),
        notifier,
        controls,
        me: Cell::new(None),
        host: Cell::new(None),
        names: RefCell::default(),
        banner,
        title,
        subtitle,
        voice,
        summary,
        chat,
        lower,
        chat_title,
        games,
        games_button: games_button.clone(),
        gallery_button,
        wait_game,
        hint_title,
        hint_text,
        tip,
        tips,
        tip_step: Cell::new(0),
        opening_title,
        opened: Instant::now(),
        waiting_link: Cell::new(false),
        link: Cell::new(None),
        invite_view: RefCell::default(),
        copy_invite: copy_invite.clone(),
        invite: RefCell::default(),
        local_server: RefCell::default(),
        invite_button: invite_button.clone(),
        stage_area,
        stage,
        stage_hint,
        stage_watch: stage_watch.clone(),
        frame,
        picture: picture.clone(),
        stage_name,
        stage_status,
        stage_controls,
        volume: volume.clone(),
        focused: Cell::new(None),
        thumbs,
        thumbs_scroller,
        collapse: collapse.clone(),
        collapsed: Cell::new(false),
        open_height: Cell::new(None),
        tiles: RefCell::default(),
        paned,
        split,
        toolbar,
        immersive: Cell::new(false),
        had_sidebar: Cell::new(true),
        fullscreen_handler: RefCell::default(),
        share_button: share_button.clone(),
        sharing_menu,
        sharing_watchers,
        sharing_dialog,
        sharing_box,
        share: RefCell::default(),
        audio_choice: RefCell::new(AudioChoice::Everything),
        live_audio: RefCell::default(),
        watchers: RefCell::default(),
        reconnecting: Cell::new(false),
        advise_headphones: Cell::new(has_mic && !harmony_media::voice::echo_cancellation()),
    });
    room.refresh_people();

    // ---- wiring (weak: the event loop below keeps the room alive)
    copy_invite.connect_clicked(on_click(&room, |room, button| room.copy_invite(button)));
    invite_button.connect_clicked(on_click(&room, |room, _| invite_dialog(room)));
    share_button.connect_clicked(on_click(&room, |room, _| share_dialog(room)));
    stage_watch.connect_clicked(on_click(&room, |room, _| {
        let first = room.tiles.borrow().keys().next().copied();
        if let Some(peer) = first {
            room.open_tile(peer);
        }
    }));
    stop_watching.connect_clicked(on_click(&room, |room, _| {
        if let Some(peer) = room.focused.get() {
            room.unwatch(peer);
        }
    }));
    fullscreen.connect_clicked(on_click(&room, |room, _| room.toggle_fullscreen()));
    collapse.connect_clicked(on_click(&room, |room, _| {
        room.collapsed.set(!room.collapsed.get());
        room.refresh_stage();
    }));
    games_button.connect_toggled({
        let room = Rc::downgrade(&room);
        move |button| {
            if let Some(room) = room.upgrade() {
                room.show_games(button.is_active());
            }
        }
    });
    // Ready for the space bar, as soon as the page is there.
    page.connect_shown({
        let room = Rc::downgrade(&room);
        move |_| {
            if let Some(room) = room.upgrade()
                && room.wait_game.root.is_mapped()
            {
                room.wait_game.focus();
            }
        }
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
    volume.connect_value_changed({
        let room = Rc::downgrade(&room);
        move |scale| {
            if let Some(room) = room.upgrade() {
                room.set_volume(scale.value());
            }
        }
    });
    let double_click = gtk::GestureClick::new();
    double_click.connect_pressed({
        let room = Rc::downgrade(&room);
        move |_, presses, _, _| {
            if presses == 2
                && let Some(room) = room.upgrade()
            {
                room.toggle_fullscreen();
            }
        }
    });
    picture.add_controller(double_click);
    show_controls_on_motion(&video, &room);
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed({
        let room = Rc::downgrade(&room);
        move |_, key, _, _| {
            if key == gdk::Key::Escape
                && let Some(room) = room.upgrade()
                && room.immersive.get()
            {
                room.ui.window.set_fullscreened(false);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }
    });
    page.add_controller(keys);
    page.add_controller(voice_key(&room));
    // Also when the desktop itself changes it (F11, a window menu).
    let handler = ui.window.connect_fullscreened_notify({
        let room = Rc::downgrade(&room);
        move |_| {
            if let Some(room) = room.upgrade() {
                room.refresh_layout();
            }
        }
    });
    *room.fullscreen_handler.borrow_mut() = Some(handler);

    // While waiting: the time spent, and the next tip now and then.
    glib::timeout_add_seconds_local(1, {
        let room = Rc::downgrade(&room);
        let mut ticks = 0u32;
        move || {
            let Some(room) = room.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if room.waiting() {
                ticks += 1;
                if ticks.is_multiple_of(TIP_SECONDS) {
                    room.tip_step.set(room.tip_step.get() + 1);
                }
                room.refresh_hint();
            }
            glib::ControlFlow::Continue
        }
    });

    glib::spawn_future_local({
        let room = room.clone();
        async move {
            while let Some(update) = rx.recv().await {
                match update {
                    RoomUpdate::Status(text) => room.show_banner(text),
                    RoomUpdate::LocalServer(url) => *room.local_server.borrow_mut() = Some(url),
                    RoomUpdate::Link(state) => room.link_changed(state),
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
        if self.link.get() == Some(LinkState::Preparing) {
            return;
        }
        if let Some(invite) = self.invite.borrow().as_deref() {
            button.clipboard().set_text(invite);
            self.ui.toast("Link copiado");
        }
    }

    /// The invite through our room's server on this machine, without the
    /// tunnel: for another window of the app here (tests). Developer mode
    /// only.
    fn local_invite(&self) -> Option<String> {
        if !crate::dev_mode() {
            return None;
        }
        let local = self.local_server.borrow().clone()?;
        let room = RoomId::from_link(self.invite.borrow().as_deref()?).ok()?;
        Some(room.invite_url(&local))
    }

    fn event(self: &Rc<Self>, event: RoomEvent) {
        match event {
            RoomEvent::WaitingForLink => {
                self.waiting_link.set(true);
                self.show_banner("O link ainda não responde. Tentando de novo…");
                self.refresh_hint();
            }
            RoomEvent::Joined { me, host, invite } => {
                let waited = self.waiting_link.replace(false);
                sounds::play(if self.reconnecting.replace(false) {
                    Sound::Reconnected
                } else {
                    // Our own room: nobody to talk to yet, the game stays.
                    if me != host && !self.games_button.is_active() {
                        self.chat.focus_entry();
                    }
                    Sound::YouJoined
                });
                // It may have taken minutes: they went to do something else.
                if waited {
                    self.notifier
                        .tell(None, Topic::Room, "Você entrou na sala", "");
                }
                if self.advise_headphones.replace(false) {
                    self.ui.toast_for(
                        "Use fone de ouvido: neste computador não há cancelamento de eco, \
                         e com alto-falante os outros ouvem a própria voz de volta.",
                        12,
                    );
                }
                self.me.set(Some(me));
                self.host.set(Some(host));
                self.share_button.set_sensitive(true);
                self.voice.changer().set_in_room(true);
                if let Some(invite) = invite {
                    self.invite_button.set_visible(true);
                    self.copy_invite.set_visible(true);
                    *self.invite.borrow_mut() = Some(invite);
                }
                if me == host {
                    self.hide_banner();
                    self.title.set_label("Sua sala");
                } else {
                    self.show_banner("Conectando à sala…");
                }
                self.refresh_people();
            }
            RoomEvent::PeerJoined {
                peer,
                name,
                arrived,
            } => {
                if Some(peer) == self.host.get() && !self.is_host() {
                    self.title.set_label(&format!("Sala de {name}"));
                }
                self.voice.add(peer, &name);
                self.voice.set_link(peer, Link::Connecting);
                self.voice
                    .set_live(Some(peer), self.tiles.borrow().contains_key(&peer));
                if arrived && !self.reconnecting.get() {
                    sounds::play(Sound::PeerJoined);
                    let title = format!("{name} entrou na sala");
                    self.notifier.tell(Some(peer), Topic::Room, &title, "");
                }
                if arrived {
                    self.chat.joined(peer, &name);
                } else {
                    self.chat.set_name(peer, &name);
                }
                self.names.borrow_mut().insert(peer, name);
                self.refresh_people();
            }
            RoomEvent::PeerLeft { peer } => {
                if !self.reconnecting.get() {
                    sounds::play(Sound::PeerLeft);
                }
                self.voice.remove(peer);
                self.chat.left(peer);
                faces::forget(peer);
                self.remove_tile(peer);
                self.watchers.borrow_mut().remove(&peer);
                self.refresh_own();
                self.refresh_people();
            }
            RoomEvent::PeerConnected { peer } => {
                self.voice.set_link(peer, Link::Connected);
                self.refresh_people();
                if Some(peer) == self.host.get() {
                    self.hide_banner();
                }
            }
            RoomEvent::PeerInterrupted { peer } => {
                self.voice.set_link(peer, Link::Unstable);
                self.refresh_people();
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
                if sharing && !self.tiles.borrow().contains_key(&peer) {
                    let title = format!("{} começou a transmitir", self.name(peer));
                    self.notifier.tell(Some(peer), Topic::Room, &title, "");
                }
                self.voice.set_live(Some(peer), sharing);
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
                self.voice.changer().set_in_room(false);
                self.show_banner("A conexão caiu. Reconectando…");
            }
            RoomEvent::Voice(event) => {
                faces::voice(&event);
                self.voice.update(&event);
            }
            RoomEvent::Listening { peer, track } => {
                faces::set_listening(Who::from(peer), track.as_ref());
                self.voice.set_music(peer, track.as_ref());
            }
            RoomEvent::Playing { peer, playing } => {
                faces::set_playing(Who::from(peer), playing.as_deref());
                self.voice
                    .set_game(peer, playing.as_ref().map(|p| p.name.as_str()));
            }
            RoomEvent::Profile {
                peer,
                profile,
                complete,
            } => {
                faces::set_profile(Who::Peer(peer), &profile);
                if let Some(name) = crate::collection::met(peer, &profile, complete) {
                    sounds::play(Sound::CardKept);
                    self.ui
                        .toast(&format!("Cartão de {name} guardado na coleção"));
                }
            }
            RoomEvent::Chat(event) => {
                let shown = match &event {
                    ChatEvent::Received { from, text, .. } => {
                        let start: String = text.chars().take(80).collect();
                        Some(format!("{}: {start}", self.name(*from)))
                    }
                    ChatEvent::FileOffered { from, name, .. } => {
                        Some(format!("{} enviou {name}", self.name(*from)))
                    }
                    _ => None,
                };
                if let Some(text) = shown {
                    sounds::play(Sound::Message);
                    // Full screen and the games hide the chat.
                    if self.immersive.get() || self.games_button.is_active() {
                        self.ui.toast(&text);
                    }
                }
                self.notify_chat(&event);
                self.chat.update(&event);
            }
        }
    }

    /// The chat's news as a desktop notification.
    fn notify_chat(&self, event: &ChatEvent) {
        let hide = settings::sound().notify_hide_text;
        let message = |from: &PeerId, reply_to: &Option<MessageId>, text: String| {
            let name = self.name(*from);
            let to_us = reply_to.is_some_and(|mid| self.chat.own_message(mid).is_some());
            let (topic, title) = if to_us {
                (Topic::Reply, format!("{name} respondeu a você"))
            } else {
                (Topic::Message, name)
            };
            // Hidden, the title of a reply already says it all.
            let text = if hide && to_us { "" } else { &text };
            self.notifier.tell(Some(*from), topic, &title, text);
        };
        match event {
            ChatEvent::Received {
                from,
                text,
                reply_to,
                ..
            } => {
                let text = if hide {
                    "Nova mensagem".to_owned()
                } else {
                    snippet(text)
                };
                message(from, reply_to, text);
            }
            ChatEvent::FileOffered {
                from,
                name,
                reply_to,
                ..
            } => {
                let text = if hide {
                    "Enviou um arquivo".to_owned()
                } else {
                    format!("Enviou {name}")
                };
                message(from, reply_to, text);
            }
            ChatEvent::Reaction {
                from: Some(from),
                to,
                emoji,
                on: true,
            } => {
                let Some(ours) = self.chat.own_message(*to) else {
                    return;
                };
                let title = format!("{} reagiu com {emoji}", self.name(*from));
                let line = if hide { "" } else { &ours };
                self.notifier
                    .tell(Some(*from), Topic::Reaction, &title, line);
            }
            _ => {}
        }
    }

    fn finished(&self, result: Result<RoomEnd, String>) {
        self.notifier.finish();
        faces::forget_everyone();
        if let Some(handler) = self.fullscreen_handler.borrow_mut().take() {
            self.ui.window.disconnect(handler);
        }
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

    /// The head count, the summary in the sidebar and the empty chat's hint.
    fn refresh_people(&self) {
        let (count, links) = (self.voice.count(), self.voice.links());
        self.subtitle.set_label(&match count {
            1 => "mensagens não ficam guardadas".to_owned(),
            n => format!("{n} pessoas · mensagens não ficam guardadas"),
        });

        let connected = links.iter().filter(|l| **l == Link::Connected).count();
        let (class, title, detail) = if self.me.get().is_none() {
            ("harmony-warn", "Conectando…", String::new())
        } else if links.is_empty() {
            ("harmony-good", "Sala aberta", "Só você por enquanto".into())
        } else if links.contains(&Link::Unstable) {
            (
                "harmony-warn",
                "Conexão instável",
                people_connected(connected),
            )
        } else if connected < links.len() {
            ("harmony-warn", "Conectando…", people_connected(connected))
        } else {
            ("harmony-good", "Voz conectada", people_connected(connected))
        };
        for widget in [
            self.summary.icon.upcast_ref::<gtk::Widget>(),
            self.summary.title.upcast_ref(),
        ] {
            widget.remove_css_class("harmony-good");
            widget.remove_css_class("harmony-warn");
            widget.add_css_class(class);
        }
        self.summary.title.set_label(title);
        self.summary.detail.set_visible(!detail.is_empty());
        self.summary.detail.set_label(&detail);

        self.refresh_hint();
    }

    /// The games in the chat's place, or the chat again.
    fn show_games(&self, show: bool) {
        // Before the pages change: the one that comes shows the run as it is
        // left, and there is no notice that it stopped.
        let playing = self.wait_game.pause();
        self.games.pause();
        if !show {
            self.wait_game.follow();
        }
        self.lower
            .set_visible_child_name(if show { GAMES } else { CHAT });
        self.chat_title.set_label(if show {
            "Jogos rápidos"
        } else {
            "Chat da sala"
        });
        self.subtitle.set_visible(!show);
        self.gallery_button.set_visible(!show);
        self.games_button.set_tooltip_text(Some(if show {
            "Voltar ao chat"
        } else {
            "Jogos rápidos"
        }));
        if show {
            self.games.open(playing);
        } else {
            self.chat.focus_entry();
        }
    }

    /// Still getting in, or our invite link is not ready yet: the hint
    /// shows the time spent and tips.
    fn waiting(&self) -> bool {
        self.me.get().is_none()
            || (self.link.get() == Some(LinkState::Preparing) && self.voice.links().is_empty())
    }

    /// The chat's hint while it is empty.
    fn refresh_hint(&self) {
        let alone = self.voice.links().is_empty();
        let waited = elapsed(self.opened.elapsed());
        let (title, text) = if self.me.get().is_none() {
            if self.waiting_link.get() {
                (
                    "O link ainda não responde",
                    Some(format!(
                        "Um link novo leva alguns minutos para funcionar pela internet, e o \
                         Harmony continua tentando sozinho por até 15 minutos. Se a sala já \
                         fechou, peça um link novo a quem abriu.\n\nTentando há {waited}."
                    )),
                )
            } else {
                (self.opening_title, None)
            }
        } else if alone && self.link.get() == Some(LinkState::Preparing) {
            (
                "Preparando o link do convite…",
                Some(format!(
                    "A internet ainda está encontrando o endereço da sala, o que pode levar \
                     alguns minutos. Deixe a sala aberta: fechar e abrir de novo cria outro \
                     link, e a espera recomeça.\n\nEsperando há {waited}."
                )),
            )
        } else if alone && self.link.get() == Some(LinkState::NotResponding) {
            (
                "O link parou de responder",
                Some(
                    "O endereço da sala não está respondendo pela internet. O Harmony continua \
                     conferindo; se não voltar, feche a sala e abra outra para ter um link novo."
                        .to_owned(),
                ),
            )
        } else if alone {
            (
                "Só você na sala",
                Some(
                    "Mande o link do convite para quem vai participar. Até 5 pessoas, com voz, \
                     chat e telas compartilhadas."
                        .to_owned(),
                ),
            )
        } else {
            (
                "Nenhuma mensagem ainda",
                Some(
                    "As mensagens vão direto para quem está na sala e não ficam guardadas."
                        .to_owned(),
                ),
            )
        };
        self.hint_title.set_label(title);
        self.hint_text.set_visible(text.is_some());
        if let Some(text) = text {
            self.hint_text.set_label(&text);
        }
        // The game, until there is somebody to talk to.
        let play = self.me.get().is_none() || alone;
        if !play && self.wait_game.has_focus() {
            self.chat.focus_entry();
        }
        self.wait_game.root.set_visible(play);
        let waiting = self.waiting();
        self.tip.set_visible(waiting && !self.wait_game.playing());
        if waiting {
            self.tip
                .set_label(&tip_text(self.tips.at(self.tip_step.get())));
        }
        self.copy_invite
            .set_visible(self.me.get().is_some() && alone && self.invite.borrow().is_some());
        self.copy_invite
            .set_sensitive(self.link.get() != Some(LinkState::Preparing));
    }

    /// Our invite link started or stopped working from the internet.
    fn link_changed(&self, state: LinkState) {
        let before = self.link.replace(Some(state));
        if state == LinkState::Ready
            && matches!(
                before,
                Some(LinkState::Preparing | LinkState::NotResponding)
            )
        {
            let ready = "O link do convite está pronto";
            self.ui.toast(ready);
            self.notifier.tell(None, Topic::Room, ready, "");
        }
        self.refresh_hint();
        self.refresh_invite_view();
    }

    /// The open "Convidar" dialog follows the link's state.
    fn refresh_invite_view(&self) {
        let view = self.invite_view.borrow();
        let Some((status, copy)) = view.as_ref() else {
            return;
        };
        if let Some(status) = status.upgrade() {
            show_link_status(&status, self.link.get());
        }
        if let Some(copy) = copy.upgrade() {
            copy.set_sensitive(self.link.get() != Some(LinkState::Preparing));
        }
    }

    // ------------------------------------------------------------ tiles ----

    fn add_tile(self: &Rc<Self>, peer: PeerId) {
        if self.tiles.borrow().contains_key(&peer) {
            return;
        }
        let thumb = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Cover)
            .build();
        // Gives the size; the picture on top only fills it.
        let base = gtk::Box::builder()
            .width_request(THUMB_WIDTH)
            .height_request(THUMB_HEIGHT)
            .build();
        let state = label("Assistir", &["harmony-small"]);
        state.set_halign(gtk::Align::Center);
        state.set_valign(gtk::Align::Center);
        let name = label(&self.name(peer), &["harmony-overlay-label"]);
        name.set_halign(gtk::Align::Start);
        name.set_valign(gtk::Align::End);
        set_margins(&name, 4, 4);
        let overlay = gtk::Overlay::builder()
            .child(&base)
            .overflow(gtk::Overflow::Hidden)
            .build();
        overlay.add_overlay(&thumb);
        overlay.add_overlay(&state);
        overlay.add_overlay(&name);
        let button = gtk::Button::builder()
            .child(&overlay)
            .tooltip_text(format!("Assistir à tela de {}", self.name(peer)))
            .css_classes(["harmony-tile"])
            .build();
        button.connect_clicked(on_click(self, move |room, _| room.open_tile(peer)));
        self.thumbs.append(&button);
        self.tiles.borrow_mut().insert(
            peer,
            Tile {
                button,
                thumb,
                state,
                volume: 1.0,
                sink: None,
                paintable: None,
                watching: false,
                playing: false,
            },
        );
        self.refresh_tiles();
        self.refresh_stage();
    }

    fn remove_tile(&self, peer: PeerId) {
        let Some(tile) = self.tiles.borrow_mut().remove(&peer) else {
            return;
        };
        self.thumbs.remove(&tile.button);
        if self.focused.get() == Some(peer) {
            self.focus(self.next_focus());
        }
        self.refresh_tiles();
        self.refresh_stage();
    }

    /// Puts someone's transmission on the stage, watching it if needed.
    fn open_tile(self: &Rc<Self>, peer: PeerId) {
        let watching = self.tiles.borrow().get(&peer).map(|t| t.watching);
        match watching {
            Some(false) => self.watch(peer),
            Some(true) => {}
            None => return,
        }
        self.collapsed.set(false);
        self.focus(Some(peer));
    }

    fn watch(self: &Rc<Self>, peer: PeerId) {
        let mut tiles = self.tiles.borrow_mut();
        let Some(tile) = tiles.get_mut(&peer) else {
            return;
        };
        if tile.sink.is_none() {
            // The sink hands frames to GTK through a paintable created here,
            // on the main thread.
            match gst::ElementFactory::make("gtk4paintablesink").build() {
                Ok(sink) => {
                    let paintable = sink.property::<gdk::Paintable>("paintable");
                    paintable.connect_invalidate_size({
                        let room = Rc::downgrade(self);
                        move |_| {
                            if let Some(room) = room.upgrade() {
                                room.fit_frame();
                            }
                        }
                    });
                    tile.paintable = Some(paintable);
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
        tile.state.set_label("Conectando…");
        let _ = self.controls.send(SessionControl::Watch {
            peer,
            sink: tile.sink.clone(),
        });
    }

    fn unwatch(&self, peer: PeerId) {
        if let Some(tile) = self.tiles.borrow_mut().get_mut(&peer) {
            tile.watching = false;
            tile.playing = false;
        }
        let _ = self.controls.send(SessionControl::Unwatch(peer));
        if self.focused.get() == Some(peer) {
            self.focus(self.next_focus());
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
                self.set_tile_state(peer, "");
            }
            WatchState::Interrupted => self.set_tile_state(peer, "Conexão instável…"),
            WatchState::Ended(why) => {
                if let Some(tile) = self.tiles.borrow_mut().get_mut(&peer) {
                    tile.watching = false;
                    tile.playing = false;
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
            }
        }
        self.refresh_tiles();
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
        let found = peer.and_then(|peer| {
            self.tiles
                .borrow()
                .get(&peer)
                .filter(|tile| tile.watching)
                .and_then(|tile| Some((tile.paintable.clone()?, tile.volume)))
        });
        let peer = found.as_ref().and(peer);
        self.focused.set(peer);
        self.picture
            .set_paintable(found.as_ref().map(|(paintable, _)| paintable));
        if let (Some(peer), Some((_, volume))) = (peer, &found) {
            self.stage_name
                .set_label(&format!("Tela de {}", self.name(peer)));
            self.volume.set_value(*volume);
            self.fit_frame();
        }
        self.refresh_tiles();
        self.refresh_stage();
    }

    /// The stage's slider moved: it belongs to the transmission in focus.
    fn set_volume(&self, volume: f64) {
        let Some(peer) = self.focused.get() else {
            return;
        };
        if let Some(tile) = self.tiles.borrow_mut().get_mut(&peer)
            && (tile.volume - volume).abs() > f64::EPSILON
        {
            tile.volume = volume;
            let _ = self
                .controls
                .send(SessionControl::SetTransmissionVolume { peer, volume });
        }
    }

    /// The frame takes the picture's shape.
    fn fit_frame(&self) {
        if let Some(paintable) = self.picture.paintable() {
            let ratio = paintable.intrinsic_aspect_ratio();
            if ratio > 0.0 {
                #[allow(clippy::cast_possible_truncation)]
                self.frame.set_ratio(ratio as f32);
            }
        }
    }

    /// Thumbnails follow each tile's state.
    fn refresh_tiles(&self) {
        let focused = self.focused.get();
        for (peer, tile) in self.tiles.borrow().iter() {
            if !tile.watching {
                tile.state.set_label("Assistir");
            }
            tile.state.set_visible(!tile.state.label().is_empty());
            tile.thumb.set_paintable(if tile.watching {
                tile.paintable.as_ref()
            } else {
                None
            });
            if focused == Some(*peer) {
                tile.button.add_css_class("focused");
            } else {
                tile.button.remove_css_class("focused");
            }
        }
    }

    /// The area over the chat: the transmission in focus, or who is sharing.
    fn refresh_stage(&self) {
        let (count, first) = {
            let tiles = self.tiles.borrow();
            (tiles.len(), tiles.keys().next().copied())
        };
        self.stage_area.set_visible(count > 0);
        let playing = self
            .focused
            .get()
            .and_then(|peer| self.tiles.borrow().get(&peer).map(|t| t.playing));
        match (playing, first) {
            (Some(playing), _) => {
                self.stage.set_visible_child_name(STAGE_VIDEO);
                self.stage_status.set_label("Conectando…");
                self.stage_status.set_visible(!playing);
            }
            (None, Some(first)) => {
                self.stage.set_visible_child_name(STAGE_HINT);
                self.stage_hint.set_label(&if count == 1 {
                    format!("{} está transmitindo", self.name(first))
                } else {
                    format!("{count} pessoas transmitindo: escolha uma tela ao lado")
                });
                self.stage_watch.set_visible(count == 1);
            }
            (None, None) => {}
        }
        self.refresh_layout();
    }

    // ------------------------------------------------------ full screen ----

    fn toggle_fullscreen(&self) {
        let window = &self.ui.window;
        window.set_fullscreened(!window.is_fullscreen());
    }

    /// In full screen only the transmission in focus shows; everything else
    /// comes back with the window, or if there is nothing left to watch.
    fn refresh_layout(&self) {
        let full = self.ui.window.is_fullscreen();
        let immersive = full && self.focused.get().is_some();
        let changed = self.immersive.replace(immersive) != immersive;
        if changed {
            if immersive {
                self.had_sidebar.set(self.split.shows_sidebar());
                self.split.set_show_sidebar(false);
                self.stage_area.add_css_class("harmony-immersive");
                self.picture.grab_focus();
            } else {
                self.split.set_show_sidebar(self.had_sidebar.get());
                self.stage_area.remove_css_class("harmony-immersive");
                self.stage_controls.set_reveal_child(true);
                if full {
                    self.ui.window.set_fullscreened(false);
                }
            }
            self.toolbar.set_reveal_top_bars(!immersive);
            self.lower.set_visible(!immersive);
            self.collapse.set_visible(!immersive);
        }

        let collapsed = self.collapsed.get() && !immersive;
        // With a single transmission the stage is enough.
        let several = self.tiles.borrow().len() > 1;
        self.stage.set_visible(!collapsed);
        self.thumbs_scroller
            .set_visible(!collapsed && !immersive && several);
        match (collapsed, self.open_height.get()) {
            (true, None) => {
                self.open_height.set(Some(self.paned.position()));
                // As small as it goes: only the button that brings it back.
                self.paned.set_position(0);
            }
            (false, Some(height)) => {
                self.open_height.set(None);
                self.paned.set_position(height);
            }
            _ => {}
        }
        self.collapse.set_label(if collapsed {
            "Mostrar as transmissões"
        } else {
            "Recolher"
        });
        let margin = if immersive { 0 } else { 12 };
        if let Some(row) = self.stage.parent() {
            row.set_margin_top(if collapsed { 0 } else { margin });
            row.set_margin_start(margin);
            row.set_margin_end(margin);
        }
    }

    // -------------------------------------------------------------- own ----

    fn own_sharing(&self, sharing: bool, error: Option<String>) {
        self.share_button.set_label("Transmitir tela");
        self.share_button.set_sensitive(true);
        self.share_button.set_visible(!sharing);
        self.sharing_menu.set_visible(sharing);
        self.sharing_watchers.set_visible(sharing);
        self.voice.set_live(None, sharing);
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
        let stop = text_button("Parar de transmitir", false);
        stop.add_css_class("destructive-action");
        stop.set_margin_start(12);
        stop.set_margin_end(12);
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
        self.sharing_watchers.set_label(&text);
    }
}

/// A click handler that does not keep the room alive.
fn on_click(
    room: &Rc<Room>,
    action: impl Fn(&Rc<Room>, &gtk::Button) + 'static,
) -> impl Fn(&gtk::Button) + 'static {
    let room = Rc::downgrade(room);
    move |button| {
        if let Some(room) = room.upgrade() {
            action(&room, button);
        }
    }
}

fn people_connected(count: usize) -> String {
    match count {
        0 => "Ninguém conectado ainda".into(),
        1 => "1 conexão direta".into(),
        n => format!("{n} conexões diretas"),
    }
}

/// In full screen the controls over the video hide while the pointer rests.
fn show_controls_on_motion(video: &gtk::Overlay, room: &Rc<Room>) {
    let pending: Rc<RefCell<Option<glib::SourceId>>> = Rc::default();
    let motion = gtk::EventControllerMotion::new();
    motion.connect_motion({
        let room = Rc::downgrade(room);
        move |_, _, _| {
            let Some(strong) = room.upgrade() else {
                return;
            };
            strong.stage_controls.set_reveal_child(true);
            if let Some(source) = pending.borrow_mut().take() {
                source.remove();
            }
            let hide = {
                let room = room.clone();
                let pending = pending.clone();
                move || {
                    pending.borrow_mut().take();
                    if let Some(room) = room.upgrade()
                        && room.immersive.get()
                    {
                        room.stage_controls.set_reveal_child(false);
                    }
                }
            };
            *pending.borrow_mut() = Some(glib::timeout_add_local_once(CONTROLS_IDLE, hide));
        }
    });
    video.add_controller(motion);
}

/// Ctrl+E turns the voice changer on (with the last voice) and off.
fn voice_key(room: &Rc<Room>) -> gtk::ShortcutController {
    let toggle = gtk::CallbackAction::new({
        let room = Rc::downgrade(room);
        move |_, _| {
            if let Some(room) = room.upgrade()
                && let Some(news) = room.voice.changer().toggle()
            {
                room.ui.toast(&news);
            }
            glib::Propagation::Stop
        }
    });
    let shortcuts = gtk::ShortcutController::new();
    shortcuts.set_scope(gtk::ShortcutScope::Global);
    shortcuts.add_shortcut(gtk::Shortcut::new(
        gtk::ShortcutTrigger::parse_string("<Control>e"),
        Some(toggle),
    ));
    shortcuts
}

/// A panel drawn inside the window. Not a popover: on Wayland that is a
/// surface of its own, and with a dropdown inside (microphone, sound) it
/// could stop closing on outside clicks and float over other apps' windows.
/// Presented again on each click; closing only hides it.
pub(crate) fn panel_dialog(title: &str, content: &impl IsA<gtk::Widget>) -> adw::Dialog {
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(content));
    adw::Dialog::builder()
        .title(title)
        .content_width(480)
        .child(&toolbar)
        .build()
}

/// The invite link, to copy.
fn invite_dialog(room: &Rc<Room>) {
    let Some(invite) = room.invite.borrow().clone() else {
        return;
    };
    let link = gtk::Entry::builder()
        .text(&invite)
        .editable(false)
        .hexpand(true)
        .css_classes(["harmony-field"])
        .build();
    link.update_property(&[gtk::accessible::Property::Label("Link do convite")]);
    let copy = text_button("Copiar", true);
    copy.connect_clicked(on_click(room, |room, button| room.copy_invite(button)));
    copy.set_sensitive(room.link.get() != Some(LinkState::Preparing));
    let line = row(8);
    line.append(&link);
    line.append(&copy);
    let status = paragraph("", &["harmony-small"]);
    show_link_status(&status, room.link.get());
    *room.invite_view.borrow_mut() = Some((status.downgrade(), copy.downgrade()));
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .build();
    content.append(&section("Link do convite"));
    content.append(&line);
    content.append(&status);
    content.append(&paragraph(
        "Vale enquanto a sala estiver aberta, para até 5 pessoas. Quem abrir o link precisa \
         do Harmony instalado.",
        &["harmony-muted", "harmony-small"],
    ));
    if let Some(local) = room.local_invite() {
        let link = gtk::Entry::builder()
            .text(&local)
            .editable(false)
            .hexpand(true)
            .css_classes(["harmony-field"])
            .build();
        link.update_property(&[gtk::accessible::Property::Label("Link nesta máquina")]);
        let copy = text_button("Copiar", false);
        copy.connect_clicked(on_click(room, move |room, button| {
            button.clipboard().set_text(&local);
            room.ui.toast("Link copiado");
        }));
        let line = row(8);
        line.append(&link);
        line.append(&copy);
        let title = section("Nesta máquina");
        title.set_margin_top(12);
        content.append(&title);
        content.append(&line);
        content.append(&paragraph(
            "Só funciona neste computador, sem passar pela internet: para abrir a sala em \
             outra janela do Harmony, por exemplo para testar.",
            &["harmony-muted", "harmony-small"],
        ));
    }
    set_margins(&content, 16, 20);
    panel_dialog("Convidar para a sala", &content).present(Some(&room.ui.window));
}

/// The invite link's state, in the "Convidar" dialog; hidden when unknown.
fn show_link_status(status: &gtk::Label, state: Option<LinkState>) {
    let (text, class) = match state {
        Some(LinkState::Preparing) => (
            "Preparando o link… A internet ainda está encontrando o endereço da sala, o que \
             pode levar alguns minutos. O botão Copiar libera quando ele estiver pronto.",
            "harmony-warn",
        ),
        Some(LinkState::Ready) => ("Link pronto: já funciona pela internet.", "harmony-good"),
        Some(LinkState::NotResponding) => (
            "O link não está respondendo pela internet agora. Quem já está na sala continua \
             conectado.",
            "harmony-warn",
        ),
        Some(LinkState::Unknown) | None => ("", ""),
    };
    status.set_label(text);
    status.set_visible(!text.is_empty());
    status.remove_css_class("harmony-good");
    status.remove_css_class("harmony-warn");
    if !class.is_empty() {
        status.add_css_class(class);
    }
}

fn tip_text(tip: &str) -> String {
    format!("Dica: {tip}")
}

/// `m:ss` (or `h:mm:ss`).
fn elapsed(time: Duration) -> String {
    let secs = time.as_secs();
    let (hours, minutes, seconds) = (secs / 3600, secs / 60 % 60, secs % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// Asks what to share (sound, quality), then the system's own dialog asks
/// which screen or window.
fn share_dialog(room: &Rc<Room>) {
    let low = gtk::ToggleButton::builder()
        .label("720p")
        .hexpand(true)
        .build();
    let high = gtk::ToggleButton::builder()
        .label("1080p")
        .hexpand(true)
        .group(&low)
        .active(true)
        .build();
    let sizes = row(0);
    sizes.add_css_class("harmony-segmented");
    sizes.append(&low);
    sizes.append(&high);
    let quality = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .build();
    quality.append(&section("Resolução"));
    quality.append(&sizes);
    quality.append(&paragraph(
        "720p pesa menos na internet. Cada pessoa que assiste recebe uma cópia sua.",
        &["harmony-muted", "harmony-small"],
    ));
    let audio = AudioControls::new(&room.audio_choice.borrow());
    let start = text_button("Escolher a tela", true);
    let content = column(&[
        quality.upcast_ref(),
        audio.group.upcast_ref(),
        audio.apps.upcast_ref(),
        start.upcast_ref(),
    ]);
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&clamped(&content)));
    let dialog = adw::Dialog::builder()
        .title("Transmitir tela")
        .content_width(520)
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
                max_height: if low.is_active() { 720 } else { 1080 },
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
                                room.share_button.set_label("Transmitir tela");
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
