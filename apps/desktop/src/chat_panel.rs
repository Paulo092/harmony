//! The room's text chat: messages (plain text, never markup) and an entry.
//! Nothing is kept after the session; who joins later does not see earlier
//! messages.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use gtk::glib;
use harmony_media::session::{ChatEvent, SessionControl};
use harmony_protocol::{MAX_TEXT_CHARS, PeerId};
use tokio::sync::mpsc::UnboundedSender;

use crate::widgets::{avatar, icon_button, label, paragraph, person_color};
use crate::window::{row, set_margins};

const AVATAR: i32 = 40;
/// Messages from the same person within this time share one header.
const GROUP_WINDOW: Duration = Duration::from_secs(5 * 60);

/// The last message shown, while the next one may still join its group.
struct Group {
    /// `None`: ourselves.
    author: Option<PeerId>,
    started: Instant,
    texts: gtk::Box,
}

#[derive(Clone)]
pub struct ChatPanel {
    pub root: gtk::Box,
    /// Shown while there are no messages; the room page fills it in.
    pub placeholder: gtk::Box,
    own_name: Rc<str>,
    list: gtk::ListBox,
    scroller: gtk::ScrolledWindow,
    entry: gtk::Entry,
    names: Rc<RefCell<HashMap<PeerId, String>>>,
    group: Rc<RefCell<Option<Group>>>,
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
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&list)
            .build();

        let entry = gtk::Entry::builder()
            .placeholder_text("Conversar na sala")
            .max_length(i32::try_from(MAX_TEXT_CHARS).unwrap_or(i32::MAX))
            .hexpand(true)
            .build();
        entry.update_property(&[gtk::accessible::Property::Label("Mensagem")]);
        let send = icon_button("document-send-symbolic", "Enviar");
        let compose = row(4);
        compose.add_css_class("harmony-compose");
        compose.append(&entry);
        compose.append(&send);
        compose.set_margin_start(16);
        compose.set_margin_end(16);
        compose.set_margin_bottom(16);

        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["harmony-chat"])
            .build();
        root.append(&scroller);
        root.append(&compose);

        let submit = {
            let entry = entry.clone();
            move || {
                let text = entry.text();
                if !text.trim().is_empty() {
                    let _ = controls.send(SessionControl::SendChat(text.to_string()));
                    entry.set_text("");
                }
            }
        };
        entry.connect_activate({
            let submit = submit.clone();
            move |_| submit()
        });
        send.connect_clicked(move |_| submit());
        Self {
            root,
            placeholder,
            own_name: own_name.into(),
            list,
            scroller,
            entry,
            names: Rc::default(),
            group: Rc::default(),
        }
    }

    pub fn focus_entry(&self) {
        self.entry.grab_focus();
    }

    /// Someone arrived; says so in the chat the first time.
    pub fn joined(&self, peer: PeerId, name: &str) {
        let known = self
            .names
            .borrow_mut()
            .insert(peer, name.to_owned())
            .is_some();
        if !known {
            self.notice(&format!("{name} entrou na sala"));
        }
    }

    /// Names someone without announcing them (e.g. whoever we joined).
    pub fn set_name(&self, peer: PeerId, name: &str) {
        self.names.borrow_mut().insert(peer, name.to_owned());
    }

    pub fn left(&self, peer: PeerId) {
        let name = self.names.borrow_mut().remove(&peer);
        if let Some(name) = name {
            self.notice(&format!("{name} saiu da sala"));
        }
    }

    pub fn update(&self, event: &ChatEvent) {
        match event {
            ChatEvent::Sent { text, delivered } => {
                let note = (*delivered == 0).then_some("Ninguém conectado recebeu");
                self.message(None, text, note);
            }
            ChatEvent::Rejected { reason } => self.notice(reason),
            ChatEvent::Received { from, text } => self.message(Some(*from), text, None),
        }
    }

    fn message(&self, author: Option<PeerId>, text: &str, note: Option<&str>) {
        let body = paragraph(text, &[]);
        body.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        body.set_selectable(true);
        let texts = self
            .group
            .borrow()
            .as_ref()
            .filter(|g| g.author == author && g.started.elapsed() < GROUP_WINDOW)
            .map(|g| g.texts.clone());
        let texts = texts.unwrap_or_else(|| self.start_group(author));
        texts.append(&body);
        if let Some(note) = note {
            texts.append(&label(note, &["harmony-warn", "harmony-small"]));
        }
        self.follow();
    }

    /// A new block with avatar, name and time; returns where the texts go.
    fn start_group(&self, author: Option<PeerId>) -> gtk::Box {
        let name = match author {
            None => self.own_name.to_string(),
            Some(peer) => self
                .names
                .borrow()
                .get(&peer)
                .cloned()
                .unwrap_or_else(|| "Alguém".into()),
        };
        let time = glib::DateTime::now_local()
            .ok()
            .and_then(|now| now.format("%H:%M").ok())
            .map(|t| t.to_string())
            .unwrap_or_default();
        let name_label = label(&name, &["harmony-author"]);
        if let Some(peer) = author {
            name_label.add_css_class(&person_color(peer));
        }
        let header = row(8);
        header.append(&name_label);
        let time = label(&time, &["harmony-muted", "harmony-small"]);
        time.set_valign(gtk::Align::Baseline);
        header.append(&time);

        let texts = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(3)
            .hexpand(true)
            .build();
        texts.append(&header);
        let picture = avatar(&name, author, AVATAR);
        picture.set_valign(gtk::Align::Start);
        let block = row(14);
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

    fn notice(&self, text: &str) {
        let notice = paragraph(text, &["harmony-muted", "harmony-small"]);
        notice.set_margin_start(AVATAR + 14);
        notice.set_margin_top(4);
        notice.set_margin_bottom(4);
        self.append(&notice);
        self.group.borrow_mut().take();
        self.follow();
    }

    fn append(&self, child: &impl IsA<gtk::Widget>) {
        let row = gtk::ListBoxRow::builder()
            .activatable(false)
            .focusable(false)
            .child(child)
            .build();
        // The hint sits in the middle; messages pile up from the bottom.
        self.list.set_valign(gtk::Align::End);
        self.list.append(&row);
    }

    /// Follows the conversation once the new text has its size.
    fn follow(&self) {
        let adjustment = self.scroller.vadjustment();
        glib::idle_add_local_once(move || {
            adjustment.set_value(adjustment.upper() - adjustment.page_size());
        });
    }
}
