//! The room's chat: messages (plain text, never markup, except the
//! `http(s)://` links we find in it and make clickable), link previews,
//! pictures and files, and an entry. Nothing is kept after the session; who
//! joins later does not see earlier messages. Each message can be answered
//! and reacted to ([`crate::chat_message`]), unless it came from a version
//! before 1.8; [`crate::chat_gallery`] gathers what was sent.
//!
//! Files come in through the attach button, by dropping them on the chat or
//! by pasting a picture. Pictures others send download on their own (up to
//! [`MAX_FILE_BYTES`]); other files only when asked ("Baixar"). A picture is
//! shown only if its header says it is one, small enough to decode
//! ([`harmony_protocol::image_info`]); a video (MP4/MOV, WebM/MKV, see
//! [`harmony_media::clip::is_video`]) plays in the conversation once
//! downloaded ([`crate::clip_view`]); anything else stays a file to save.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::ops::Range;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use harmony_media::clip::is_video;
use harmony_media::session::{ChatEvent, LinkPreview, SessionControl, file_size};
use harmony_protocol::{
    MAX_FILE_BYTES, MAX_TEXT_CHARS, MessageId, PeerId, TYPING_AGAIN, TYPING_LASTS, find_links,
    image_info, is_link,
};
use tokio::sync::mpsc::UnboundedSender;

use crate::chat_gallery::{Action, Gallery, Item, Kind};
use crate::chat_message::{self, Actions, Posted, snippet};
use crate::clip_view::{self, Player};
use crate::faces::{self, Who};
use crate::widgets::{icon_button, label, paragraph, person_color, text_button};
use crate::window::{row, set_margins};

const AVATAR: i32 = 40;
/// Room around a message's text, lit while the mouse is on it (the side
/// padding of `.harmony-message`).
const MESSAGE_PADDING: i32 = 8;
/// Messages from the same person within this time share one header.
const GROUP_WINDOW: Duration = Duration::from_secs(5 * 60);
/// Largest size of a picture in the conversation.
const PICTURE_WIDTH: f64 = 360.0;
const PICTURE_HEIGHT: f64 = 260.0;
/// Name of a picture pasted from the clipboard.
const PASTED_NAME: &str = "imagem.png";
/// Width of a file's card.
const FILE_CARD_WIDTH: i32 = 280;
/// Widest a link's preview gets.
const LINK_CARD_WIDTH: i32 = 420;
/// Messages with links that a preview may still come for.
const LINK_SLOTS: usize = 50;
/// Back at the chat, frames before it scrolls to the new messages.
const LOOK_FRAMES: u32 = 4;
/// Without a key for this long, we are no longer writing.
const TYPING_PAUSE: Duration = Duration::from_secs(5);

/// A message with links, where their preview goes when it comes.
struct LinkSlot {
    /// `None`: ourselves.
    author: Option<PeerId>,
    urls: Vec<String>,
    slot: gtk::Box,
    filled: bool,
}

/// The last message shown, while the next one may still join its group.
struct Group {
    /// `None`: ourselves.
    author: Option<PeerId>,
    started: Instant,
    texts: gtk::Box,
}

/// Who sent something and when ("21:05"); `order` counts up.
#[derive(Debug, Clone)]
struct Sent {
    order: usize,
    name: String,
    time: String,
}

impl Sent {
    fn detail(&self, rest: &str) -> String {
        let Self { name, time, .. } = self;
        if rest.is_empty() {
            format!("{name} · {time}")
        } else {
            format!("{name} · {time} · {rest}")
        }
    }
}

/// A link someone sent, for the gallery.
struct SentLink {
    url: String,
    title: Option<String>,
    sent: Sent,
    slot: gtk::Box,
}

/// How a message is named and which one it answers.
#[derive(Debug, Clone, Copy)]
struct Refs {
    mid: Option<MessageId>,
    reply_to: Option<MessageId>,
}

/// A file: who sent it (`None`: ourselves) and the sender's id for it.
type FileKey = (Option<PeerId>, u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileState {
    /// Announced, not asked for.
    Offered,
    Downloading,
    /// Here (`data` is set).
    Ready,
    Failed,
    /// Whoever sent it left before it came.
    Gone,
}

/// A file in the conversation, as a card (or, once it is a picture that
/// came, the picture in its place).
struct FileView {
    name: String,
    kind: Kind,
    /// Who sent it and when, for the gallery.
    sent: Sent,
    /// The picture, decoded.
    texture: Option<gdk::Texture>,
    size: u64,
    state: FileState,
    data: Option<glib::Bytes>,
    slot: gtk::Box,
    /// Name, size, progress and button; hidden while a video plays in its
    /// place.
    card: gtk::Box,
    status: gtk::Label,
    progress: gtk::ProgressBar,
    button: gtk::Button,
    /// A video, once it came.
    player: Option<Rc<Player>>,
    /// A video not here yet (by the sender's hint), shown in the card's
    /// place.
    poster: Option<Poster>,
    /// Play the video as soon as it comes (asked for from its poster).
    autoplay: bool,
}

/// A video before it comes: a dark frame with a play button, its name and
/// size, and the download's progress.
struct Poster {
    root: gtk::Widget,
    play: gtk::Button,
    status: gtk::Label,
    progress: gtk::ProgressBar,
}

impl FileView {
    fn show(&self) {
        let size = file_size(self.size);
        let (status, button) = match self.state {
            FileState::Offered => (size.clone(), Some("Baixar")),
            FileState::Downloading => (format!("{size} · baixando…"), None),
            FileState::Ready => (size.clone(), Some("Salvar")),
            FileState::Failed => (format!("{size} · não veio"), Some("Tentar de novo")),
            FileState::Gone => (format!("{size} · quem enviou saiu da sala"), None),
        };
        self.status.set_text(&status);
        self.progress
            .set_visible(self.state == FileState::Downloading);
        if let Some(poster) = &self.poster {
            let status = match self.state {
                FileState::Offered | FileState::Ready => format!("Vídeo · {size}"),
                FileState::Downloading => format!("Vídeo · {size} · baixando…"),
                FileState::Failed => format!("Vídeo · {size} · não veio, tente de novo"),
                FileState::Gone => format!("Vídeo · {size} · quem enviou saiu da sala"),
            };
            poster.status.set_text(&status);
            poster
                .progress
                .set_visible(self.state == FileState::Downloading);
            poster
                .play
                .set_visible(matches!(self.state, FileState::Offered | FileState::Failed));
        }
        match button {
            Some(text) => {
                self.button.set_label(text);
                self.button.set_visible(true);
            }
            None => self.button.set_visible(false),
        }
    }
}

struct Inner {
    own_name: Rc<str>,
    controls: UnboundedSender<SessionControl>,
    root: gtk::Box,
    list: gtk::ListBox,
    /// The view follows new content (it is at the bottom, or we just
    /// wrote): see [`stick_to_bottom`].
    stick: Rc<Cell<bool>>,
    scroll: gtk::Adjustment,
    entry: gtk::Entry,
    /// Over the entry while answering a message.
    reply_bar: gtk::Box,
    reply_name: gtk::Label,
    reply_text: gtk::Label,
    replying: Cell<Option<MessageId>>,
    /// The messages that replies and reactions can point at.
    messages: RefCell<HashMap<MessageId, Rc<Posted>>>,
    links: RefCell<Vec<SentLink>>,
    /// Things sent so far, to order the gallery.
    count: Cell<usize>,
    /// Open now.
    gallery: RefCell<Option<Rc<Gallery>>>,
    gallery_stale: Cell<bool>,
    names: RefCell<HashMap<PeerId, String>>,
    group: RefCell<Option<Group>>,
    files: RefCell<HashMap<FileKey, FileView>>,
    link_slots: RefCell<VecDeque<LinkSlot>>,
    /// "Bia está digitando…", over the entry; always there, so that nothing
    /// moves when it changes.
    typing: gtk::Label,
    /// Who is writing, and until when that holds.
    typers: RefCell<Vec<(PeerId, Instant)>>,
    /// When we last told the room we are writing (`None`: we are not).
    typing_told: Cell<Option<Instant>>,
    typing_pause: RefCell<Option<glib::SourceId>>,
    /// "Novas mensagens", before the first one that came while nobody was
    /// looking at the chat.
    unread: RefCell<Option<Unread>>,
    active_handler: RefCell<Option<(glib::WeakRef<gtk::Window>, glib::SignalHandlerId)>>,
}

struct Unread {
    line: gtk::ListBoxRow,
    /// The chat was looked at since: the next ones get a line of their own.
    seen: bool,
}

#[derive(Clone)]
pub struct ChatPanel {
    pub root: gtk::Box,
    /// Shown while there are no messages; the room page fills it in.
    pub placeholder: gtk::Box,
    inner: Rc<Inner>,
}

impl ChatPanel {
    pub fn new(own_name: &str, controls: UnboundedSender<SessionControl>) -> Self {
        let placeholder = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .halign(gtk::Align::Center)
            .build();
        set_margins(&placeholder, 24, 24);
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .valign(gtk::Align::Center)
            .vexpand(true)
            .build();
        list.set_placeholder(Some(&placeholder));
        set_margins(&list, 12, 16);
        // The line of who is writing comes next.
        list.set_margin_bottom(0);
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&list)
            .build();
        let stick = Rc::new(Cell::new(true));
        stick_to_bottom(&scroller.vadjustment(), &stick);

        let entry = gtk::Entry::builder()
            .placeholder_text("Conversar na sala")
            .max_length(i32::try_from(MAX_TEXT_CHARS).unwrap_or(i32::MAX))
            .hexpand(true)
            .build();
        entry.update_property(&[gtk::accessible::Property::Label("Mensagem")]);
        let attach = icon_button("mail-attachment-symbolic", "Enviar arquivo ou imagem");
        let send = icon_button("document-send-symbolic", "Enviar");
        let compose = row(4);
        compose.add_css_class("harmony-compose");
        compose.append(&attach);
        compose.append(&entry);
        compose.append(&send);
        compose.set_margin_start(16);
        compose.set_margin_end(16);
        compose.set_margin_bottom(16);

        let reply_name = label("", &["harmony-reply-name"]);
        reply_name.set_ellipsize(gtk::pango::EllipsizeMode::None);
        let reply_text = label("", &["harmony-muted"]);
        reply_text.set_hexpand(true);
        let cancel_reply = icon_button("window-close-symbolic", "Não responder (Esc)");
        let reply_bar = row(8);
        reply_bar.add_css_class("harmony-reply-bar");
        reply_bar.set_visible(false);
        reply_bar.set_margin_start(16);
        reply_bar.set_margin_end(16);
        reply_bar.append(&reply_name);
        reply_bar.append(&reply_text);
        reply_bar.append(&cancel_reply);

        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["harmony-chat"])
            .build();
        let typing = label("", &["harmony-muted", "harmony-typing"]);
        typing.set_margin_start(18);
        typing.set_margin_end(18);
        root.append(&scroller);
        root.append(&typing);
        root.append(&reply_bar);
        root.append(&compose);

        let inner = Rc::new(Inner {
            own_name: own_name.into(),
            controls,
            root: root.clone(),
            list,
            stick,
            scroll: scroller.vadjustment(),
            entry: entry.clone(),
            reply_bar,
            reply_name,
            reply_text,
            replying: Cell::new(None),
            messages: RefCell::default(),
            links: RefCell::default(),
            count: Cell::new(0),
            gallery: RefCell::default(),
            gallery_stale: Cell::new(false),
            names: RefCell::default(),
            group: RefCell::default(),
            files: RefCell::default(),
            link_slots: RefCell::default(),
            typing,
            typers: RefCell::default(),
            typing_told: Cell::new(None),
            typing_pause: RefCell::default(),
            unread: RefCell::default(),
            active_handler: RefCell::default(),
        });
        watch_reading(&inner);

        // Closures hold the panel weakly: its widgets hold the closures.
        let weak = Rc::downgrade(&inner);
        entry.connect_activate(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.submit();
            }
        });
        let weak = Rc::downgrade(&inner);
        entry.connect_changed(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.wrote();
            }
        });
        let weak = Rc::downgrade(&inner);
        send.connect_clicked(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.submit();
            }
        });
        let weak = Rc::downgrade(&inner);
        attach.connect_clicked(move |_| {
            let weak = weak.clone();
            glib::spawn_future_local(async move { pick_files(weak).await });
        });
        let weak = Rc::downgrade(&inner);
        cancel_reply.connect_clicked(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.take_reply();
                inner.entry.grab_focus();
            }
        });
        entry.add_controller(escape_reply(Rc::downgrade(&inner)));
        entry.add_controller(paste_pictures(Rc::downgrade(&inner)));
        root.add_controller(drop_files(Rc::downgrade(&inner)));

        Self {
            root,
            placeholder,
            inner,
        }
    }

    pub fn focus_entry(&self) {
        self.inner.entry.grab_focus();
    }

    /// What message `mid` says, if it is ours.
    pub fn own_message(&self, mid: MessageId) -> Option<String> {
        let messages = self.inner.messages.borrow();
        let message = messages.get(&mid)?;
        message.author.is_none().then(|| message.snippet.clone())
    }

    /// Opens "Galeria da sala".
    pub fn show_gallery(&self) {
        self.inner.show_gallery();
    }

    /// Someone arrived; says so in the chat the first time.
    pub fn joined(&self, peer: PeerId, name: &str) {
        let known = self
            .inner
            .names
            .borrow_mut()
            .insert(peer, name.to_owned())
            .is_some();
        if !known {
            self.inner.notice(&format!("{name} entrou na sala"));
        }
    }

    /// Names someone without announcing them (e.g. whoever we joined).
    pub fn set_name(&self, peer: PeerId, name: &str) {
        self.inner.names.borrow_mut().insert(peer, name.to_owned());
    }

    pub fn left(&self, peer: PeerId) {
        let name = self.inner.names.borrow_mut().remove(&peer);
        // Their files can no longer come.
        for ((from, _), view) in self.inner.files.borrow_mut().iter_mut() {
            if *from == Some(peer) && view.state != FileState::Ready {
                view.state = FileState::Gone;
                view.show();
            }
        }
        for message in self.inner.messages.borrow().values() {
            message.left(peer);
        }
        self.inner.refresh_gallery();
        self.inner.typing(peer, false);
        if let Some(name) = name {
            self.inner.notice(&format!("{name} saiu da sala"));
        }
    }

    pub fn update(&self, event: &ChatEvent) {
        let inner = &self.inner;
        match event {
            ChatEvent::Sent {
                text,
                mid,
                reply_to,
                delivered,
            } => {
                let note = (*delivered == 0).then_some(NOBODY);
                let refs = Refs {
                    mid: *mid,
                    reply_to: *reply_to,
                };
                inner.message(None, text, refs, note);
                inner.fetch_preview(text);
            }
            ChatEvent::LinkPreview { from, preview } => inner.add_link_preview(*from, preview),
            ChatEvent::Rejected { reason } => inner.notice(reason),
            ChatEvent::Received {
                from,
                text,
                mid,
                reply_to,
            } => {
                let refs = Refs {
                    mid: *mid,
                    reply_to: *reply_to,
                };
                inner.typing(*from, false);
                inner.message(Some(*from), text, refs, None);
            }
            ChatEvent::Typing { from, on } => inner.typing(*from, *on),
            ChatEvent::Reaction {
                from,
                to,
                emoji,
                on,
            } => {
                let message = inner.messages.borrow().get(to).cloned();
                if let Some(message) = message {
                    message.reacted(*from, &inner.author_name(*from), emoji, *on);
                }
            }
            ChatEvent::FileSent {
                id,
                name,
                size,
                image,
                video,
                data,
                mid,
                reply_to,
                delivered,
            } => {
                let key = (None, *id);
                let refs = Refs {
                    mid: *mid,
                    reply_to: *reply_to,
                };
                let note = (*delivered == 0).then_some(NOBODY);
                inner.add_file(key, name, *size, kind(*image, *video), refs, note);
                inner.arrived(key, data.clone());
            }
            ChatEvent::FileOffered {
                from,
                id,
                name,
                size,
                image,
                video,
                mid,
                reply_to,
            } => {
                let key = (Some(*from), *id);
                let refs = Refs {
                    mid: *mid,
                    reply_to: *reply_to,
                };
                inner.add_file(key, name, *size, kind(*image, *video), refs, None);
                if *video {
                    inner.add_poster(key);
                }
                if *image {
                    inner.request(key);
                }
            }
            ChatEvent::FileProgress { from, id, received } => {
                if let Some(view) = inner.files.borrow().get(&(Some(*from), *id)) {
                    let fraction = (*received as f64 / view.size.max(1) as f64).clamp(0.0, 1.0);
                    view.progress.set_fraction(fraction);
                    if let Some(poster) = &view.poster {
                        poster.progress.set_fraction(fraction);
                    }
                }
            }
            ChatEvent::FileReceived { from, id, data } => {
                inner.arrived((Some(*from), *id), data.clone());
            }
            ChatEvent::FileFailed { from, id } => {
                if let Some(view) = inner.files.borrow_mut().get_mut(&(Some(*from), *id))
                    && view.state == FileState::Downloading
                {
                    view.state = FileState::Failed;
                    view.show();
                }
                inner.refresh_gallery();
            }
        }
    }
}

const NOBODY: &str = "Ninguém conectado recebeu";

/// Who is writing (pt-BR); empty when nobody is.
fn typing_text(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => format!("{one} está digitando…"),
        [one, other] => format!("{one} e {other} estão digitando…"),
        _ => "Várias pessoas estão digitando…".into(),
    }
}

/// What a file is, by its sender's hints.
fn kind(image: bool, video: bool) -> Kind {
    match (image, video) {
        (true, _) => Kind::Picture,
        (_, true) => Kind::Video,
        _ => Kind::File,
    }
}

impl Inner {
    fn submit(&self) {
        let text = self.entry.text();
        if !text.trim().is_empty() {
            let _ = self.controls.send(SessionControl::SendChat {
                text: text.to_string(),
                reply_to: self.take_reply(),
            });
            // The message itself says we are done.
            self.stop_writing(false);
            self.entry.set_text("");
        }
    }

    // --------------------------------------------------------- typing ----

    /// The entry changed: the room hears that we are writing, now and then,
    /// and that we stopped.
    fn wrote(self: &Rc<Self>) {
        if self.entry.text().trim().is_empty() {
            self.stop_writing(true);
            return;
        }
        if self
            .typing_told
            .get()
            .is_none_or(|told| told.elapsed() >= TYPING_AGAIN)
        {
            self.typing_told.set(Some(Instant::now()));
            let _ = self.controls.send(SessionControl::SetTyping(true));
        }
        let weak = Rc::downgrade(self);
        let pause = glib::timeout_add_local_once(TYPING_PAUSE, move || {
            if let Some(inner) = weak.upgrade() {
                // It ran: nothing left to remove.
                inner.typing_pause.take();
                inner.stop_writing(true);
            }
        });
        if let Some(before) = self.typing_pause.replace(Some(pause)) {
            before.remove();
        }
    }

    fn stop_writing(&self, tell: bool) {
        if let Some(pause) = self.typing_pause.take() {
            pause.remove();
        }
        if self.typing_told.take().is_some() && tell {
            let _ = self.controls.send(SessionControl::SetTyping(false));
        }
    }

    /// `peer` is writing, or stopped.
    fn typing(self: &Rc<Self>, peer: PeerId, on: bool) {
        self.typers.borrow_mut().retain(|(who, _)| *who != peer);
        if on {
            let until = Instant::now() + TYPING_LASTS;
            self.typers.borrow_mut().push((peer, until));
            let weak = Rc::downgrade(self);
            glib::timeout_add_local_once(TYPING_LASTS, move || {
                if let Some(inner) = weak.upgrade() {
                    let now = Instant::now();
                    inner.typers.borrow_mut().retain(|(_, until)| *until > now);
                    inner.show_typing();
                }
            });
        }
        self.show_typing();
    }

    fn show_typing(&self) {
        let names: Vec<String> = self
            .typers
            .borrow()
            .iter()
            .map(|(peer, _)| self.name(*peer))
            .collect();
        self.typing.set_label(&typing_text(&names));
    }

    fn window(&self) -> Option<gtk::Window> {
        self.root.root().and_downcast::<gtk::Window>()
    }

    // -------------------------------------------- replies, reactions ----

    /// What we write next answers `mid`.
    fn reply(&self, mid: MessageId) {
        let Some(message) = self.messages.borrow().get(&mid).cloned() else {
            return;
        };
        self.replying.set(Some(mid));
        self.reply_name
            .set_label(&format!("Respondendo a {}", message.name));
        self.reply_text.set_label(&message.snippet);
        self.reply_bar.set_visible(true);
        self.entry.grab_focus();
    }

    /// The message being answered, if any; from now on none is.
    fn take_reply(&self) -> Option<MessageId> {
        self.reply_bar.set_visible(false);
        self.replying.take()
    }

    /// Scrolls to a message (by any widget in it) and lights it up.
    fn show_message(&self, widget: &gtk::Widget) {
        let root = widget
            .ancestor(gtk::ListBoxRow::static_type())
            .unwrap_or_else(|| widget.clone());
        let message = self
            .messages
            .borrow()
            .values()
            .find(|m| widget.is_ancestor(&m.root) || widget == m.root.upcast_ref::<gtk::Widget>())
            .cloned();
        // In its group, the message itself; without an id, the group.
        let target = message
            .as_ref()
            .map_or(root, |m| m.root.clone().upcast::<gtk::Widget>());
        if let Some(at) = target.compute_point(&self.list, &gtk::graphene::Point::zero()) {
            let page = self.scroll.page_size();
            self.scroll.set_value(f64::from(at.y()) - page / 3.0);
        }
        if let Some(message) = message {
            message.flash();
        }
    }

    fn author_name(&self, author: Option<PeerId>) -> String {
        match author {
            None => self.own_name.to_string(),
            Some(peer) => self.name(peer),
        }
    }

    /// `child` as a message of `author`, with its quote, reactions and
    /// buttons.
    fn post(
        self: &Rc<Self>,
        author: Option<PeerId>,
        child: &impl IsA<gtk::Widget>,
        snippet: String,
        refs: Refs,
        note: Option<&str>,
    ) {
        match author {
            // Whoever answers has read it.
            None => self.remove_unread_line(),
            Some(_) if !self.reading() => self.unread_line(),
            Some(_) => {}
        }
        let quote = refs.reply_to.map(|to| {
            let original = self.messages.borrow().get(&to).cloned();
            let Some(original) = original else {
                return chat_message::lost_quote();
            };
            let weak = Rc::downgrade(self);
            let target = original.root.downgrade();
            chat_message::quote(&original, move || {
                if let (Some(inner), Some(target)) = (weak.upgrade(), target.upgrade()) {
                    inner.show_message(target.upcast_ref());
                }
            })
        });
        // Nobody takes the id of a message that is already here.
        let mid = refs
            .mid
            .filter(|mid| !self.messages.borrow().contains_key(mid));
        let actions = mid.map(|mid| {
            let weak = Rc::downgrade(self);
            let reply = move || {
                if let Some(inner) = weak.upgrade() {
                    inner.reply(mid);
                }
            };
            let controls = self.controls.clone();
            let react = move |emoji: &str, on| {
                let _ = controls.send(SessionControl::React {
                    to: mid,
                    emoji: emoji.to_owned(),
                    on,
                });
            };
            Actions {
                reply: Box::new(reply),
                react: Rc::new(react),
            }
        });
        let name = self.author_name(author);
        let posted = Posted::new(author, name, snippet, quote, child, actions);
        self.add_to_group(author, &posted.root, note);
        if let Some(mid) = mid {
            self.messages.borrow_mut().insert(mid, posted);
        }
    }

    /// Now, by `author`.
    fn sent(&self, author: Option<PeerId>) -> Sent {
        let order = self.count.get() + 1;
        self.count.set(order);
        Sent {
            order,
            name: self.author_name(author),
            time: now(),
        }
    }

    // -------------------------------------------------------- gallery ----

    fn show_gallery(self: &Rc<Self>) {
        let gallery = Gallery::new();
        gallery.fill(self.gallery_items());
        let weak = Rc::downgrade(self);
        gallery.dialog.connect_closed(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.gallery.take();
            }
        });
        gallery.dialog.present(Some(&self.root));
        *self.gallery.borrow_mut() = Some(gallery);
    }

    /// Something in the gallery changed: an open one shows it soon.
    fn refresh_gallery(self: &Rc<Self>) {
        if self.gallery.borrow().is_none() || self.gallery_stale.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            let Some(inner) = weak.upgrade() else { return };
            inner.gallery_stale.set(false);
            let gallery = inner.gallery.borrow().clone();
            if let Some(gallery) = gallery {
                gallery.fill(inner.gallery_items());
            }
        });
    }

    /// Everything sent, newest first.
    fn gallery_items(self: &Rc<Self>) -> Vec<Item> {
        let go = |slot: &gtk::Box| -> Box<dyn Fn()> {
            let (weak, slot) = (Rc::downgrade(self), slot.downgrade());
            Box::new(move || {
                let (Some(inner), Some(slot)) = (weak.upgrade(), slot.upgrade()) else {
                    return;
                };
                let gallery = inner.gallery.borrow().clone();
                if let Some(gallery) = gallery {
                    gallery.dialog.close();
                }
                inner.show_message(slot.upcast_ref());
            })
        };
        let mut items: Vec<(usize, Item)> = Vec::new();
        for (key, view) in self.files.borrow().iter() {
            let item = Item {
                kind: view.kind,
                title: view.name.clone(),
                detail: view.sent.detail(&match view.kind {
                    // Little room under a picture.
                    Kind::Picture => String::new(),
                    _ => view.status.text().to_string(),
                }),
                picture: view.texture.clone(),
                action: self.gallery_action(*key, view),
                go: go(&view.slot),
            };
            items.push((view.sent.order, item));
        }
        for link in self.links.borrow().iter() {
            let url = link.url.clone();
            let weak = Rc::downgrade(self);
            let open = move || {
                let window = weak.upgrade().and_then(|inner| inner.window());
                open_link(&url, window.as_ref());
            };
            let item = Item {
                kind: Kind::Link,
                title: link.title.clone().unwrap_or_else(|| link.url.clone()),
                // The address always shows: a title can say anything.
                detail: link
                    .sent
                    .detail(link.title.as_ref().map_or("", |_| link.url.as_str())),
                picture: None,
                action: Some(("Abrir", Box::new(open))),
                go: go(&link.slot),
            };
            items.push((link.sent.order, item));
        }
        items.sort_by_key(|(order, _)| std::cmp::Reverse(*order));
        items.into_iter().map(|(_, item)| item).collect()
    }

    fn gallery_action(self: &Rc<Self>, key: FileKey, view: &FileView) -> Option<Action> {
        let call = |act: fn(&Rc<Self>, FileKey)| -> Box<dyn Fn()> {
            let weak = Rc::downgrade(self);
            Box::new(move || {
                if let Some(inner) = weak.upgrade() {
                    act(&inner, key);
                }
            })
        };
        match view.state {
            FileState::Offered | FileState::Failed => {
                Some(("Baixar", call(|inner, key| inner.request(key))))
            }
            FileState::Ready if view.texture.is_some() => Some((
                "Ver",
                call(|inner, key| {
                    let texture = inner
                        .files
                        .borrow()
                        .get(&key)
                        .and_then(|v| v.texture.clone());
                    if let Some(texture) = texture {
                        inner.view_picture(key, &texture);
                    }
                }),
            )),
            FileState::Ready if view.player.is_some() => {
                Some(("Assistir", call(|inner, key| inner.view_video(key))))
            }
            // Our own files need no saving.
            FileState::Ready if key.0.is_some() => {
                Some(("Salvar", call(|inner, key| inner.save(key))))
            }
            _ => None,
        }
    }

    // ------------------------------------------------------- messages ----

    fn message(
        self: &Rc<Self>,
        author: Option<PeerId>,
        text: &str,
        refs: Refs,
        note: Option<&str>,
    ) {
        let body = paragraph(text, &[]);
        body.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        body.set_selectable(true);
        let links = find_links(text);
        if links.is_empty() {
            self.post(author, &body, snippet(text), refs, note);
            return;
        }
        body.set_markup(&linked_markup(text, &links));
        opens_links(&body);
        // The preview, when it comes, goes right under the text.
        let slot = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .build();
        slot.append(&body);
        self.post(author, &slot, snippet(text), refs, note);
        let urls: Vec<String> = links.into_iter().map(|r| text[r].to_owned()).collect();
        for url in &urls {
            self.links.borrow_mut().push(SentLink {
                url: url.clone(),
                title: None,
                sent: self.sent(author),
                slot: slot.clone(),
            });
        }
        self.refresh_gallery();
        let mut slots = self.link_slots.borrow_mut();
        slots.push_back(LinkSlot {
            author,
            urls,
            slot,
            filled: false,
        });
        while slots.len() > LINK_SLOTS {
            slots.pop_front();
        }
    }

    /// Fetches the preview of the first link in a text we sent; the session
    /// sends it to the room and shows it here too. Not if the settings say
    /// no: the link goes alone.
    fn fetch_preview(&self, text: &str) {
        if !crate::settings::sound().link_previews {
            return;
        }
        let Some(url) = find_links(text).first().map(|r| text[r.clone()].to_owned()) else {
            return;
        };
        let controls = self.controls.clone();
        crate::runtime().spawn(async move {
            if let Some(preview) = crate::link_preview::fetch(&url).await {
                let _ = controls.send(SessionControl::SendLinkPreview(Box::new(preview)));
            }
        });
    }

    /// Puts a preview under the latest message of `author` with its link
    /// (one preview per message).
    fn add_link_preview(self: &Rc<Self>, author: Option<PeerId>, preview: &LinkPreview) {
        let mut slots = self.link_slots.borrow_mut();
        let Some(slot) = slots
            .iter_mut()
            .rev()
            .find(|s| s.author == author && !s.filled && s.urls.contains(&preview.url))
        else {
            return;
        };
        slot.filled = true;
        slot.slot.append(&link_card(preview));
        if !preview.title.is_empty() {
            for link in self.links.borrow_mut().iter_mut() {
                if link.slot == slot.slot && link.url == preview.url {
                    link.title = Some(preview.title.clone());
                }
            }
            self.refresh_gallery();
        }
        self.follow(author.is_none());
    }

    /// Adds `child` under `author`'s latest header, or under a new one.
    fn add_to_group(
        &self,
        author: Option<PeerId>,
        child: &impl IsA<gtk::Widget>,
        note: Option<&str>,
    ) {
        let texts = self
            .group
            .borrow()
            .as_ref()
            .filter(|g| g.author == author && g.started.elapsed() < GROUP_WINDOW)
            .map(|g| g.texts.clone());
        let texts = texts.unwrap_or_else(|| self.start_group(author));
        texts.append(child);
        if let Some(note) = note {
            let note = label(note, &["harmony-warn", "harmony-small"]);
            note.set_margin_start(MESSAGE_PADDING);
            texts.append(&note);
        }
        self.follow(author.is_none());
    }

    /// A new block with avatar, name and time; returns where the texts go.
    fn start_group(&self, author: Option<PeerId>) -> gtk::Box {
        let name = self.author_name(author);
        let time = now();
        let name_label = label(&name, &["harmony-author"]);
        if let Some(peer) = author {
            name_label.add_css_class(&person_color(peer));
        }
        let header = row(8);
        header.set_margin_start(MESSAGE_PADDING);
        header.append(&name_label);
        let time = label(&time, &["harmony-muted", "harmony-small"]);
        time.set_valign(gtk::Align::Baseline);
        header.append(&time);

        let texts = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .hexpand(true)
            .build();
        texts.append(&header);
        let picture = faces::avatar(Who::from(author), &name, AVATAR);
        picture.set_valign(gtk::Align::Start);
        faces::opens_card(&picture, Who::from(author));
        faces::opens_card(&name_label, Who::from(author));
        faces::tint_name(Who::from(author), &name_label);
        let block = row(14 - MESSAGE_PADDING);
        block.append(&picture);
        block.append(&texts);
        set_margins(&block, 7, 0);
        self.append(&block);
        *self.group.borrow_mut() = Some(Group {
            author,
            started: Instant::now(),
            texts: texts.clone(),
        });
        texts
    }

    fn name(&self, peer: PeerId) -> String {
        self.names
            .borrow()
            .get(&peer)
            .cloned()
            .unwrap_or_else(|| "Alguém".into())
    }

    fn notice(&self, text: &str) {
        let notice = paragraph(text, &["harmony-muted", "harmony-small"]);
        notice.set_margin_start(AVATAR + 14);
        notice.set_margin_top(4);
        notice.set_margin_bottom(4);
        self.append(&notice);
        self.group.borrow_mut().take();
        self.follow(false);
    }

    // --------------------------------------------------------- unread ----

    /// The chat shows (no game or transmission in its place) in the window
    /// in use.
    fn reading(&self) -> bool {
        self.root.is_mapped() && self.window().is_some_and(|w| w.is_active())
    }

    /// Something is about to come that nobody is there to see: the line goes
    /// before the first one.
    fn unread_line(&self) {
        if self.unread.borrow().as_ref().is_some_and(|u| !u.seen) {
            return;
        }
        self.remove_unread_line();
        let line = row(10);
        line.add_css_class("harmony-unread");
        for side in 0..2 {
            let rule = gtk::Separator::builder()
                .orientation(gtk::Orientation::Horizontal)
                .hexpand(true)
                .valign(gtk::Align::Center)
                .build();
            line.append(&rule);
            if side == 0 {
                line.append(&label("Novas mensagens", &[]));
            }
        }
        // The next message starts a block of its own, under the line.
        self.group.borrow_mut().take();
        let line = self.append(&line);
        *self.unread.borrow_mut() = Some(Unread { line, seen: false });
    }

    fn remove_unread_line(&self) {
        if let Some(unread) = self.unread.take() {
            self.list.remove(&unread.line);
        }
    }

    /// Back to the chat: shows where the new messages start, if they are
    /// more than fit.
    fn looked(self: &Rc<Self>) {
        let line = match self.unread.borrow_mut().as_mut() {
            Some(unread) if !unread.seen => {
                unread.seen = true;
                unread.line.downgrade()
            }
            _ => return,
        };
        // Only whoever was at the bottom: reading older ones, stay there.
        if !self.stick.get() {
            return;
        }
        let weak = Rc::downgrade(self);
        let frames = Cell::new(0u32);
        self.root.add_tick_callback(move |_, _| {
            // What came meanwhile takes its size, and the view goes down to
            // it, in the first ones.
            frames.set(frames.get() + 1);
            if frames.get() < LOOK_FRAMES {
                return glib::ControlFlow::Continue;
            }
            if let (Some(inner), Some(line)) = (weak.upgrade(), line.upgrade())
                && let Some(at) = line.compute_point(&inner.list, &gtk::graphene::Point::zero())
                && f64::from(at.y()) < inner.scroll.value()
            {
                inner.scroll.set_value(f64::from(at.y()));
            }
            glib::ControlFlow::Break
        });
    }

    fn append(&self, child: &impl IsA<gtk::Widget>) -> gtk::ListBoxRow {
        let row = gtk::ListBoxRow::builder()
            .activatable(false)
            .focusable(false)
            .child(child)
            .build();
        // The hint sits in the middle; messages pile up from the bottom.
        self.list.set_valign(gtk::Align::End);
        self.list.append(&row);
        row
    }

    /// Follows the conversation once the new content has its size.
    /// What we write always shows; what others write only if the view is
    /// at the bottom (not while reading older messages).
    fn follow(&self, own: bool) {
        if own {
            self.stick.set(true);
        }
    }

    // ---------------------------------------------------------- files ----

    /// A card for a file: name, size, progress and its button.
    fn add_file(
        self: &Rc<Self>,
        key: FileKey,
        name: &str,
        size: u64,
        kind: Kind,
        refs: Refs,
        note: Option<&str>,
    ) {
        let icon = gtk::Image::from_icon_name("emblem-documents-symbolic");
        icon.set_pixel_size(28);
        icon.set_valign(gtk::Align::Center);
        let title = label(name, &[]);
        title.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        let status = label("", &["harmony-muted", "harmony-small"]);
        let progress = gtk::ProgressBar::builder().visible(false).build();
        let texts = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        texts.append(&title);
        texts.append(&status);
        texts.append(&progress);
        let button = text_button("Baixar", false);
        button.set_valign(gtk::Align::Center);
        let weak = Rc::downgrade(self);
        button.connect_clicked(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.file_button(key);
            }
        });
        let card = row(12);
        card.add_css_class("harmony-file");
        card.append(&icon);
        card.append(&texts);
        card.append(&button);
        let slot = gtk::Box::builder()
            .halign(gtk::Align::Start)
            .width_request(FILE_CARD_WIDTH)
            .build();
        slot.append(&card);
        let what = match kind {
            Kind::Picture => "Imagem",
            Kind::Video => "Vídeo",
            _ => "Arquivo",
        };
        self.post(key.0, &slot, format!("{what}: {name}"), refs, note);

        let view = FileView {
            name: name.to_owned(),
            kind,
            sent: self.sent(key.0),
            texture: None,
            size,
            state: if key.0.is_none() {
                FileState::Downloading
            } else {
                FileState::Offered
            },
            data: None,
            slot,
            card,
            status,
            progress,
            button,
            player: None,
            poster: None,
            autoplay: false,
        };
        view.show();
        self.files.borrow_mut().insert(key, view);
        self.refresh_gallery();
    }

    /// Shows a video that is not here yet as one: [`Poster`] in place of the
    /// card. Clicking it downloads the video, which then plays.
    fn add_poster(self: &Rc<Self>, key: FileKey) {
        let mut files = self.files.borrow_mut();
        let Some(view) = files.get_mut(&key) else {
            return;
        };
        // An empty picture of 16:9 sizes the frame like a video's.
        let shape = gdk::Paintable::new_empty(1280, 720);
        let frame = preview(&shape, &view.name);
        let play = gtk::Button::builder()
            .child(&play_triangle())
            .tooltip_text("Baixar e assistir")
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .css_classes(["harmony-play"])
            .build();
        let title = label(&view.name, &[]);
        title.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        let status = label("", &["harmony-small"]);
        let progress = gtk::ProgressBar::builder().visible(false).build();
        let info = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .valign(gtk::Align::End)
            .css_classes(["harmony-overlay-bar", "harmony-poster-info"])
            .build();
        set_margins(&info, 8, 8);
        info.append(&title);
        info.append(&status);
        info.append(&progress);
        let overlay = gtk::Overlay::builder()
            .child(&frame)
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Start)
            .overflow(gtk::Overflow::Hidden)
            .css_classes(["harmony-clip"])
            .build();
        overlay.add_overlay(&play);
        overlay.add_overlay(&info);
        let weak = Rc::downgrade(self);
        play.connect_clicked(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.watch_video(key);
            }
        });
        let click = gtk::GestureClick::new();
        let weak = Rc::downgrade(self);
        click.connect_released(move |_, _, _, _| {
            if let Some(inner) = weak.upgrade() {
                inner.watch_video(key);
            }
        });
        overlay.add_controller(click);
        view.card.set_visible(false);
        view.slot.set_width_request(-1);
        view.slot.append(&overlay);
        view.poster = Some(Poster {
            root: overlay.upcast(),
            play,
            status,
            progress,
        });
        view.show();
    }

    /// The poster was clicked: download, then play.
    fn watch_video(self: &Rc<Self>, key: FileKey) {
        let state = {
            let mut files = self.files.borrow_mut();
            let Some(view) = files.get_mut(&key) else {
                return;
            };
            view.autoplay = true;
            view.state
        };
        if matches!(state, FileState::Offered | FileState::Failed) {
            self.request(key);
        }
    }

    fn file_button(self: &Rc<Self>, key: FileKey) {
        let state = self.files.borrow().get(&key).map(|v| v.state);
        match state {
            Some(FileState::Offered | FileState::Failed) => self.request(key),
            Some(FileState::Ready) => self.save(key),
            _ => {}
        }
    }

    fn request(self: &Rc<Self>, key: FileKey) {
        let (Some(from), id) = key else { return };
        let mut files = self.files.borrow_mut();
        let Some(view) = files.get_mut(&key) else {
            return;
        };
        view.state = FileState::Downloading;
        view.progress.set_fraction(0.0);
        view.show();
        let _ = self.controls.send(SessionControl::RequestFile {
            from,
            id,
            size: view.size,
        });
        self.refresh_gallery();
    }

    /// The file is here: a picture takes the card's place, anything else
    /// can be saved.
    fn arrived(self: &Rc<Self>, key: FileKey, data: glib::Bytes) {
        let picture = image_info(&data).is_some_and(|info| info.fits());
        {
            let mut files = self.files.borrow_mut();
            let Some(view) = files.get_mut(&key) else {
                return;
            };
            view.data = Some(data.clone());
            view.state = FileState::Ready;
            // The bytes tell, not the sender's hints. A picture that cannot
            // be decoded stays a file too.
            view.kind = kind(picture, is_video(&data));
            view.show();
            // Our own files need no saving.
            if key.0.is_none() {
                view.button.set_visible(false);
            }
        }
        self.refresh_gallery();
        if !picture {
            if is_video(&data) {
                self.show_video(key, data);
            } else {
                // The hint was wrong: a plain file after all.
                self.drop_poster(key);
            }
            return;
        }
        // Decoding a big picture takes a while: not on the main thread.
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let decoded = gio::spawn_blocking(move || gdk::Texture::from_bytes(&data)).await;
            let Some(inner) = weak.upgrade() else { return };
            match decoded {
                Ok(Ok(texture)) => inner.show_picture(key, &texture),
                Ok(Err(err)) => {
                    tracing::info!("not shown as a picture: {err}");
                    if let Some(view) = inner.files.borrow_mut().get_mut(&key) {
                        view.kind = Kind::File;
                    }
                    inner.refresh_gallery();
                }
                Err(_) => tracing::warn!("picture decoding panicked"),
            }
        });
    }

    fn show_picture(self: &Rc<Self>, key: FileKey, texture: &gdk::Texture) {
        let mut files = self.files.borrow_mut();
        let Some(view) = files.get_mut(&key) else {
            return;
        };
        view.texture = Some(texture.clone());
        let frame = preview(texture.upcast_ref(), &view.name);
        let button = gtk::Button::builder()
            .child(&frame)
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Start)
            .tooltip_text(view.name.as_str())
            .css_classes(["harmony-picture"])
            .overflow(gtk::Overflow::Hidden)
            .build();
        let weak = Rc::downgrade(self);
        let texture = texture.clone();
        button.connect_clicked(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.view_picture(key, &texture);
            }
        });
        while let Some(child) = view.slot.first_child() {
            view.slot.remove(&child);
        }
        view.slot.set_width_request(-1);
        view.slot.append(&button);
        drop(files);
        self.refresh_gallery();
    }

    /// A video takes the card's place (the card comes back if it cannot be
    /// played).
    fn show_video(self: &Rc<Self>, key: FileKey, data: glib::Bytes) {
        let weak = Rc::downgrade(self);
        let failed = move |reason: String| {
            if let Some(inner) = weak.upgrade() {
                inner.video_failed(key, &reason);
            }
        };
        let player = match Player::new(data, failed.clone()) {
            Ok(player) => player,
            Err(reason) => {
                failed(reason);
                return;
            }
        };
        let mut files = self.files.borrow_mut();
        let Some(view) = files.get_mut(&key) else {
            return;
        };
        let weak = Rc::downgrade(self);
        let tile = clip_view::tile(&player, &view.name, move || {
            if let Some(inner) = weak.upgrade() {
                inner.view_video(key);
            }
        });
        view.card.set_visible(false);
        view.slot.set_width_request(-1);
        if let Some(poster) = view.poster.take() {
            view.slot.remove(&poster.root);
        }
        view.slot.append(&tile);
        if std::mem::take(&mut view.autoplay) {
            player.play();
        }
        view.player = Some(player);
        drop(files);
        self.refresh_gallery();
    }

    /// The card again in place of the poster.
    fn drop_poster(&self, key: FileKey) {
        let mut files = self.files.borrow_mut();
        let Some(view) = files.get_mut(&key) else {
            return;
        };
        if let Some(poster) = view.poster.take() {
            view.slot.remove(&poster.root);
            view.card.set_visible(true);
            view.slot.set_width_request(FILE_CARD_WIDTH);
        }
    }

    fn video_failed(self: &Rc<Self>, key: FileKey, reason: &str) {
        let mut files = self.files.borrow_mut();
        let Some(view) = files.get_mut(&key) else {
            return;
        };
        let player = view.player.take();
        view.poster = None;
        let mut child = view.slot.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            if &widget != view.card.upcast_ref::<gtk::Widget>() {
                view.slot.remove(&widget);
            }
        }
        view.card.set_visible(true);
        view.slot.set_width_request(FILE_CARD_WIDTH);
        let name = view.name.clone();
        drop(files);
        drop(player);
        self.notice(&format!("{name}: {reason}"));
        self.refresh_gallery();
    }

    fn view_video(self: &Rc<Self>, key: FileKey) {
        let Some((player, name)) = self
            .files
            .borrow()
            .get(&key)
            .and_then(|v| Some((v.player.clone()?, v.name.clone())))
        else {
            return;
        };
        let save: Option<Box<dyn Fn()>> = key.0.map(|_| {
            let weak = Rc::downgrade(self);
            Box::new(move || {
                if let Some(inner) = weak.upgrade() {
                    inner.save(key);
                }
            }) as Box<dyn Fn()>
        });
        clip_view::present(&player, &name, save, &self.root);
    }

    /// The picture, big, with "Salvar".
    fn view_picture(self: &Rc<Self>, key: FileKey, texture: &gdk::Texture) {
        let name = self
            .files
            .borrow()
            .get(&key)
            .map(|v| v.name.clone())
            .unwrap_or_default();
        let picture = gtk::Picture::builder()
            .paintable(texture)
            .content_fit(gtk::ContentFit::ScaleDown)
            .can_shrink(true)
            .alternative_text(name.as_str())
            .vexpand(true)
            .build();
        set_margins(&picture, 0, 12);
        picture.set_margin_bottom(12);
        let header = adw::HeaderBar::new();
        let title = label(&name, &["heading"]);
        title.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        header.set_title_widget(Some(&title));
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);
        toolbar.set_content(Some(&picture));
        let dialog = adw::Dialog::builder()
            .child(&toolbar)
            .content_width(texture.width().clamp(320, 1200))
            .content_height((texture.height() + 60).clamp(240, 900))
            .build();
        if key.0.is_some() {
            let save = text_button("Salvar", true);
            let weak = Rc::downgrade(self);
            save.connect_clicked(move |_| {
                if let Some(inner) = weak.upgrade() {
                    inner.save(key);
                }
            });
            header.pack_end(&save);
        }
        dialog.present(Some(&self.root));
    }

    fn save(self: &Rc<Self>, key: FileKey) {
        let Some((name, data)) = self.files.borrow().get(&key).and_then(|v| {
            let data = v.data.clone()?;
            Some((v.name.clone(), data))
        }) else {
            return;
        };
        let weak = Rc::downgrade(self);
        let window = self.window();
        glib::spawn_future_local(async move {
            let dialog = gtk::FileDialog::builder()
                .title("Salvar arquivo")
                .initial_name(name.as_str())
                .modal(true)
                .build();
            let file = match dialog.save_future(window.as_ref()).await {
                Ok(file) => file,
                Err(err) => {
                    if !err.matches(gtk::DialogError::Dismissed) {
                        tracing::warn!("save dialog: {err}");
                    }
                    return;
                }
            };
            let written = file
                .replace_contents_future(
                    data,
                    None,
                    false,
                    gio::FileCreateFlags::REPLACE_DESTINATION,
                )
                .await;
            let Some(inner) = weak.upgrade() else { return };
            match written {
                Ok(_) => {
                    if let Some(view) = inner.files.borrow().get(&key) {
                        view.status
                            .set_text(&format!("{} · salvo", file_size(view.size)));
                    }
                }
                Err((_, err)) => {
                    tracing::warn!("cannot save {name}: {err}");
                    inner.notice(&format!("Não deu para salvar {name}."));
                }
            }
        });
    }
}

/// A picture (or video) at most [`PICTURE_WIDTH`] × [`PICTURE_HEIGHT`], its
/// aspect kept: the frame gives it its width and height (narrower if the
/// chat is). The size never comes from the picture itself, or the list
/// would hand it all its spare height.
pub(crate) fn preview(paintable: &gdk::Paintable, name: &str) -> adw::Clamp {
    let picture = gtk::Picture::builder()
        .paintable(paintable)
        .content_fit(gtk::ContentFit::Contain)
        .can_shrink(true)
        .alternative_text(name)
        .build();
    let frame = adw::Clamp::builder()
        .child(&picture)
        .orientation(gtk::Orientation::Horizontal)
        .build();
    fit_preview(&frame, paintable);
    // A video knows its size only once its first frame is decoded.
    let weak = frame.downgrade();
    paintable.connect_invalidate_size(move |paintable| {
        if let Some(frame) = weak.upgrade() {
            fit_preview(&frame, paintable);
        }
    });
    frame
}

fn fit_preview(frame: &adw::Clamp, paintable: &gdk::Paintable) {
    let (width, height) = match (paintable.intrinsic_width(), paintable.intrinsic_height()) {
        (w, h) if w > 0 && h > 0 => (f64::from(w), f64::from(h)),
        // A video before its first frame: room for 16:9.
        _ => (PICTURE_WIDTH, PICTURE_WIDTH * 9.0 / 16.0),
    };
    let scale = (PICTURE_WIDTH / width)
        .min(PICTURE_HEIGHT / height)
        .min(1.0);
    let fitted_width = (width * scale).round().max(1.0) as i32;
    frame.set_maximum_size(fitted_width);
    frame.set_tightening_threshold(fitted_width);
    // The height too: GTK 4.14 gives a video's picture no height for its
    // width. In a narrower chat the picture shrinks inside it.
    if let Some(picture) = frame.child() {
        picture.set_height_request((height * scale).round().max(1.0) as i32);
    }
}

/// `text` as Pango markup: everything escaped, the `links` (ranges of
/// [`find_links`]) as `<a>`.
fn linked_markup(text: &str, links: &[Range<usize>]) -> String {
    let mut markup = String::new();
    let mut at = 0;
    for link in links {
        markup.push_str(&glib::markup_escape_text(&text[at..link.start]));
        let url = glib::markup_escape_text(&text[link.clone()]);
        markup.push_str(&format!("<a href=\"{url}\" title=\"{url}\">{url}</a>"));
        at = link.end;
    }
    markup.push_str(&glib::markup_escape_text(&text[at..]));
    markup
}

/// Clicking a link in `label` opens it in the browser (only `http(s)`).
fn opens_links(label: &gtk::Label) {
    label.connect_activate_link(|label, uri| {
        open_link(uri, label.root().and_downcast::<gtk::Window>().as_ref());
        glib::Propagation::Stop
    });
}

/// Opens an `http(s)` link in the browser; anything else is ignored.
fn open_link(uri: &str, window: Option<&gtk::Window>) {
    if !is_link(uri) {
        return;
    }
    gtk::UriLauncher::new(uri).launch(window, gio::Cancellable::NONE, |result| {
        if let Err(err) = result {
            tracing::warn!("cannot open a link: {err}");
        }
    });
}

/// "21:05".
fn now() -> String {
    glib::DateTime::now_local()
        .ok()
        .and_then(|now| now.format("%H:%M").ok())
        .map(|t| t.to_string())
        .unwrap_or_default()
}

/// A link's preview: site, title (a link too), description and picture.
fn link_card(preview: &LinkPreview) -> adw::Clamp {
    let card = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .css_classes(["harmony-link-preview"])
        .build();
    if !preview.site.is_empty() {
        card.append(&label(&preview.site, &["harmony-muted", "harmony-small"]));
    }
    if !preview.title.is_empty() {
        let title = paragraph("", &["harmony-link-title"]);
        let url = glib::markup_escape_text(&preview.url);
        title.set_markup(&format!(
            "<a href=\"{url}\" title=\"{url}\">{}</a>",
            glib::markup_escape_text(&preview.title)
        ));
        opens_links(&title);
        card.append(&title);
    }
    if !preview.description.is_empty() {
        let description = paragraph(&preview.description, &["harmony-muted", "harmony-small"]);
        description.set_lines(3);
        description.set_ellipsize(gtk::pango::EllipsizeMode::End);
        card.append(&description);
    }
    if let Some(data) = &preview.image
        && image_info(data).is_some_and(|i| i.fits())
    {
        match gdk::Texture::from_bytes(data) {
            Ok(texture) => {
                let picture = self::preview(texture.upcast_ref(), &preview.title);
                picture.set_margin_top(4);
                picture.set_halign(gtk::Align::Start);
                card.append(&picture);
            }
            Err(err) => tracing::debug!("link preview picture: {err}"),
        }
    }
    adw::Clamp::builder()
        .child(&card)
        .maximum_size(LINK_CARD_WIDTH)
        .tightening_threshold(LINK_CARD_WIDTH)
        .halign(gtk::Align::Start)
        .build()
}

/// Tells the panel when the chat is looked at again: it shows, and its
/// window is the one in use.
fn watch_reading(inner: &Rc<Inner>) {
    let looked = |weak: Weak<Inner>| {
        move || {
            if let Some(inner) = weak.upgrade().filter(|inner| inner.reading()) {
                inner.looked();
            }
        }
    };
    let shown = looked(Rc::downgrade(inner));
    inner.root.connect_map(move |_| shown());
    let weak = Rc::downgrade(inner);
    inner.root.connect_realize(move |_| {
        let Some(inner) = weak.upgrade() else { return };
        let Some(window) = inner.window() else { return };
        let active = looked(weak.clone());
        let handler = window.connect_is_active_notify(move |_| active());
        *inner.active_handler.borrow_mut() = Some((window.downgrade(), handler));
    });
    let weak = Rc::downgrade(inner);
    inner.root.connect_unrealize(move |_| {
        let handler = weak.upgrade().and_then(|i| i.active_handler.take());
        if let Some((window, handler)) = handler
            && let Some(window) = window.upgrade()
        {
            window.disconnect(handler);
        }
    });
}

/// Keeps the view at the bottom while `stick` holds, as content grows (a
/// picture takes its size only once decoded) or the view shrinks. Scrolling
/// up lets go; coming back to the bottom holds again.
fn stick_to_bottom(adjustment: &gtk::Adjustment, stick: &Rc<Cell<bool>>) {
    let last = Cell::new(0.0);
    let held = stick.clone();
    adjustment.connect_value_changed(move |a| {
        let value = a.value();
        if value + a.page_size() >= a.upper() - 8.0 {
            held.set(true);
        } else if value < last.get() {
            held.set(false);
        }
        last.set(value);
    });
    let follow = {
        let stick = stick.clone();
        move |a: &gtk::Adjustment| {
            if stick.get() {
                // This runs during layout: a value set now is not drawn.
                let a = a.clone();
                glib::idle_add_local_once(move || a.set_value(a.upper() - a.page_size()));
            }
        }
    };
    adjustment.connect_upper_notify(follow.clone());
    adjustment.connect_page_size_notify(follow);
}

/// The attach button: chooses files and sends them.
async fn pick_files(weak: Weak<Inner>) {
    let Some(window) = weak.upgrade().and_then(|inner| inner.window()) else {
        return;
    };
    let dialog = gtk::FileDialog::builder()
        .title("Enviar arquivo ou imagem")
        .modal(true)
        .build();
    match dialog.open_multiple_future(Some(&window)).await {
        Ok(list) => send_files(weak, list.iter::<gio::File>().flatten().collect()).await,
        Err(err) => {
            if !err.matches(gtk::DialogError::Dismissed) {
                tracing::warn!("open dialog: {err}");
            }
        }
    }
}

/// Reads each file and sends it; too big ones are refused before reading.
async fn send_files(weak: Weak<Inner>, files: Vec<gio::File>) {
    for file in files {
        let info = file
            .query_info_future(
                "standard::size,standard::display-name,standard::type",
                gio::FileQueryInfoFlags::NONE,
                glib::Priority::DEFAULT,
            )
            .await;
        let Some(inner) = weak.upgrade() else { return };
        let info = match info {
            Ok(info) => info,
            Err(err) => {
                tracing::warn!("cannot read {}: {err}", file.uri());
                inner.notice("Não deu para ler o arquivo.");
                continue;
            }
        };
        let name = info.display_name().to_string();
        if info.file_type() == gio::FileType::Directory {
            inner.notice(&format!("{name} é uma pasta: envie os arquivos dela."));
            continue;
        }
        if u64::try_from(info.size()).unwrap_or(u64::MAX) > MAX_FILE_BYTES {
            inner.notice(&format!(
                "{name} passa de {} e não foi enviado.",
                file_size(MAX_FILE_BYTES)
            ));
            continue;
        }
        drop(inner);
        let loaded = file.load_bytes_future().await;
        let Some(inner) = weak.upgrade() else { return };
        match loaded {
            Ok((data, _)) => {
                let _ = inner.controls.send(SessionControl::SendFile {
                    name,
                    data,
                    reply_to: inner.take_reply(),
                });
            }
            Err(err) => {
                tracing::warn!("cannot read {name}: {err}");
                inner.notice(&format!("Não deu para ler {name}."));
            }
        }
    }
}

/// Esc in the entry gives up on answering a message.
fn escape_reply(weak: Weak<Inner>) -> gtk::EventControllerKey {
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed(move |_, key, _, _| match weak.upgrade() {
        Some(inner) if key == gdk::Key::Escape && inner.take_reply().is_some() => {
            glib::Propagation::Stop
        }
        _ => glib::Propagation::Proceed,
    });
    keys
}

/// Ctrl+V in the entry with a picture (and no text) on the clipboard sends
/// the picture, as PNG.
fn paste_pictures(weak: Weak<Inner>) -> gtk::EventControllerKey {
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed(move |keys, key, _, state| {
        let paste = state.contains(gdk::ModifierType::CONTROL_MASK)
            && matches!(key, gdk::Key::v | gdk::Key::V);
        let Some(widget) = keys.widget().filter(|_| paste) else {
            return glib::Propagation::Proceed;
        };
        let clipboard = widget.clipboard();
        let formats = clipboard.formats();
        let has_text = formats.contain_mime_type("text/plain")
            || formats.contain_mime_type("text/plain;charset=utf-8");
        if has_text || !formats.contains_type(gdk::Texture::static_type()) {
            return glib::Propagation::Proceed;
        }
        let weak = weak.clone();
        glib::spawn_future_local(async move {
            let texture = clipboard.read_texture_future().await;
            let Some(inner) = weak.upgrade() else { return };
            match texture {
                Ok(Some(texture)) => {
                    let _ = inner.controls.send(SessionControl::SendFile {
                        name: PASTED_NAME.into(),
                        data: texture.save_to_png_bytes(),
                        reply_to: inner.take_reply(),
                    });
                }
                Ok(None) => {}
                Err(err) => {
                    tracing::warn!("cannot paste the picture: {err}");
                    inner.notice("Não deu para colar a imagem.");
                }
            }
        });
        glib::Propagation::Stop
    });
    keys
}

/// Files dropped on the chat are sent.
fn drop_files(weak: Weak<Inner>) -> gtk::DropTarget {
    let target = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
    target.connect_enter(|target, _, _| {
        if let Some(widget) = target.widget() {
            widget.add_css_class("harmony-drop");
        }
        gdk::DragAction::COPY
    });
    target.connect_leave(|target| {
        if let Some(widget) = target.widget() {
            widget.remove_css_class("harmony-drop");
        }
    });
    target.connect_drop(move |target, value, _, _| {
        if let Some(widget) = target.widget() {
            widget.remove_css_class("harmony-drop");
        }
        let Ok(list) = value.get::<gdk::FileList>() else {
            return false;
        };
        let weak = weak.clone();
        glib::spawn_future_local(async move { send_files(weak, list.files()).await });
        true
    });
    target
}

/// The poster's play sign, drawn: icon themes give it in fixed sizes (in
/// Breeze a bigger icon has the same small triangle).
fn play_triangle() -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(22)
        .content_height(22)
        .build();
    area.set_draw_func(|area, cr, width, height| {
        let (w, h) = (f64::from(width), f64::from(height));
        let color = area.color();
        cr.set_source_rgba(
            f64::from(color.red()),
            f64::from(color.green()),
            f64::from(color.blue()),
            f64::from(color.alpha()),
        );
        // Nudged right: a triangle looks centred by its area, not its box.
        cr.move_to(w * 0.28, h * 0.15);
        cr.line_to(w * 0.88, h * 0.5);
        cr.line_to(w * 0.28, h * 0.85);
        cr.close_path();
        let _ = cr.fill();
    });
    area
}
