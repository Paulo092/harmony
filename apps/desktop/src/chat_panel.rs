//! The room's text chat as a side panel next to a page's content: messages
//! (plain text, never markup) and an entry. Nothing is kept after the
//! session; who joins later does not see earlier messages.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use harmony_media::session::{ChatEvent, SessionControl};
use harmony_protocol::{MAX_TEXT_CHARS, PeerId};
use tokio::sync::mpsc::UnboundedSender;

#[derive(Clone)]
pub struct ChatPanel {
    /// The page's content with the chat beside it; put this in the page.
    pub split: adw::OverlaySplitView,
    /// Shows and hides the chat; goes in the header bar.
    pub toggle: gtk::ToggleButton,
    list: gtk::ListBox,
    scroller: gtk::ScrolledWindow,
    names: Rc<RefCell<HashMap<PeerId, String>>>,
    unread: Rc<Cell<u32>>,
}

impl ChatPanel {
    pub fn new(
        content: &impl IsA<gtk::Widget>,
        controls: UnboundedSender<SessionControl>,
        shown: bool,
    ) -> Self {
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["navigation-sidebar"])
            .build();
        list.set_placeholder(Some(
            &gtk::Label::builder()
                .label("Nenhuma mensagem ainda.\nAs mensagens vão direto para quem está na sala e não ficam guardadas.")
                .wrap(true)
                .justify(gtk::Justification::Center)
                .margin_top(24)
                .margin_start(12)
                .margin_end(12)
                .css_classes(["dim-label"])
                .build(),
        ));
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&list)
            .build();

        let entry = gtk::Entry::builder()
            .placeholder_text("Mensagem para a sala")
            .max_length(i32::try_from(MAX_TEXT_CHARS).unwrap_or(i32::MAX))
            .hexpand(true)
            .build();
        let send = gtk::Button::builder().label("Enviar").build();
        let input = gtk::Box::builder()
            .spacing(6)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(6)
            .margin_end(6)
            .build();
        input.append(&entry);
        input.append(&send);

        let sidebar = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .build();
        sidebar.append(&scroller);
        sidebar.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        sidebar.append(&input);

        let split = adw::OverlaySplitView::builder()
            .content(content)
            .sidebar(&sidebar)
            .sidebar_position(gtk::PackType::End)
            .min_sidebar_width(260.0)
            .max_sidebar_width(360.0)
            .show_sidebar(shown)
            .build();
        let toggle = gtk::ToggleButton::builder()
            .label("Chat")
            .tooltip_text("Mostrar ou esconder o chat da sala")
            .active(shown)
            .build();
        toggle
            .bind_property("active", &split, "show-sidebar")
            .bidirectional()
            .sync_create()
            .build();

        let panel = Self {
            split,
            toggle,
            list,
            scroller,
            names: Rc::default(),
            unread: Rc::default(),
        };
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
        panel.toggle.connect_active_notify({
            let panel = panel.clone();
            let entry = entry.clone();
            move |toggle| {
                if toggle.is_active() {
                    panel.unread.set(0);
                    panel.show_unread();
                    entry.grab_focus();
                }
            }
        });
        panel
    }

    /// Someone is in the room; says so in the chat the first time.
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
                self.message("Você", text, note);
            }
            ChatEvent::Rejected { reason } => self.notice(reason),
            ChatEvent::Received { from, text } => {
                let name = self
                    .names
                    .borrow()
                    .get(from)
                    .cloned()
                    .unwrap_or_else(|| "Alguém".into());
                self.message(&name, text, None);
                if !self.toggle.is_active() {
                    self.unread.set(self.unread.get() + 1);
                    self.show_unread();
                }
            }
        }
    }

    fn message(&self, author: &str, text: &str, note: Option<&str>) {
        let time = glib::DateTime::now_local()
            .ok()
            .and_then(|now| now.format("%H:%M").ok())
            .map(|t| t.to_string())
            .unwrap_or_default();
        let header = gtk::Box::builder().spacing(6).build();
        header.append(
            &gtk::Label::builder()
                .label(author)
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .css_classes(["heading"])
                .build(),
        );
        header.append(
            &gtk::Label::builder()
                .label(&time)
                .css_classes(["dim-label", "caption"])
                .build(),
        );
        let body = gtk::Label::builder()
            .label(text)
            .use_markup(false)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .xalign(0.0)
            .selectable(true)
            .build();
        let row = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .margin_top(4)
            .margin_bottom(4)
            .build();
        row.append(&header);
        row.append(&body);
        if let Some(note) = note {
            row.append(
                &gtk::Label::builder()
                    .label(note)
                    .xalign(0.0)
                    .css_classes(["dim-label", "caption"])
                    .build(),
            );
        }
        self.append(&row);
    }

    fn notice(&self, text: &str) {
        let label = gtk::Label::builder()
            .label(text)
            .wrap(true)
            .justify(gtk::Justification::Center)
            .margin_top(2)
            .margin_bottom(2)
            .css_classes(["dim-label", "caption"])
            .build();
        self.append(&label);
    }

    fn append(&self, child: &impl IsA<gtk::Widget>) {
        let row = gtk::ListBoxRow::builder()
            .activatable(false)
            .child(child)
            .build();
        self.list.append(&row);
        // Follow the conversation once the new row has its size.
        let adjustment = self.scroller.vadjustment();
        glib::idle_add_local_once(move || {
            adjustment.set_value(adjustment.upper() - adjustment.page_size());
        });
    }

    fn show_unread(&self) {
        match self.unread.get() {
            0 => {
                self.toggle.set_label("Chat");
                self.toggle.remove_css_class("suggested-action");
            }
            n => {
                self.toggle.set_label(&format!("Chat ({n})"));
                self.toggle.add_css_class("suggested-action");
            }
        }
    }
}
