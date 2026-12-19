//! "Galeria da sala": the pictures, videos, files and links that went
//! through the chat since we came in, newest first. It only shows what the
//! chat panel holds ([`crate::chat_panel`]); nothing is stored.

use std::rc::Rc;

use adw::prelude::*;
use gtk::gdk;

use crate::room_page::panel_dialog;
use crate::widgets::{icon_button, label, paragraph, text_button};
use crate::window::{row, set_margins};

const WIDTH: i32 = 680;
const HEIGHT: i32 = 560;
/// Size of a picture in the grid.
const THUMB_WIDTH: i32 = 148;
const THUMB_HEIGHT: i32 = 108;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Picture,
    Video,
    File,
    Link,
}

impl Kind {
    const ALL: [Self; 4] = [Self::Picture, Self::Video, Self::File, Self::Link];

    fn title(self) -> &'static str {
        match self {
            Self::Picture => "Imagens",
            Self::Video => "Vídeos",
            Self::File => "Arquivos",
            Self::Link => "Links",
        }
    }

    fn nothing(self) -> &'static str {
        match self {
            Self::Picture => "Nenhuma imagem no chat ainda.",
            Self::Video => "Nenhum vídeo no chat ainda.",
            Self::File => "Nenhum outro arquivo no chat ainda.",
            Self::Link => "Nenhum link no chat ainda.",
        }
    }
}

/// A button's label and what it does.
pub(crate) type Action = (&'static str, Box<dyn Fn()>);

/// One thing in the gallery.
pub(crate) struct Item {
    pub kind: Kind,
    pub title: String,
    /// Who sent it, when, its size…
    pub detail: String,
    /// The picture, once it came.
    pub picture: Option<gdk::Texture>,
    /// What clicking the picture, or the button of this label, does.
    pub action: Option<Action>,
    /// Shows its message in the conversation.
    pub go: Box<dyn Fn()>,
}

pub(crate) struct Gallery {
    pub dialog: adw::Dialog,
    stack: gtk::Stack,
    switcher: gtk::StackSwitcher,
    pages: Vec<(Kind, gtk::Box)>,
}

impl Gallery {
    pub fn new() -> Rc<Self> {
        let stack = gtk::Stack::builder()
            .vexpand(true)
            .transition_type(gtk::StackTransitionType::Crossfade)
            .build();
        let pages = Kind::ALL
            .into_iter()
            .map(|kind| {
                let page = gtk::Box::builder()
                    .orientation(gtk::Orientation::Vertical)
                    .spacing(6)
                    .build();
                set_margins(&page, 4, 12);
                let scroller = gtk::ScrolledWindow::builder()
                    .hscrollbar_policy(gtk::PolicyType::Never)
                    .child(&page)
                    .build();
                stack.add_titled(&scroller, Some(kind.title()), kind.title());
                (kind, page)
            })
            .collect();
        let switcher = gtk::StackSwitcher::builder()
            .stack(&stack)
            .halign(gtk::Align::Center)
            .build();
        let note = paragraph(
            "Só o que passou pelo chat desde que você entrou. Nada fica guardado ao sair.",
            &["harmony-muted", "harmony-small"],
        );
        note.set_xalign(0.5);
        note.set_justify(gtk::Justification::Center);
        set_margins(&note, 8, 12);
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .build();
        content.append(&switcher);
        content.append(&stack);
        content.append(&note);
        let dialog = panel_dialog("Galeria da sala", &content);
        dialog.add_css_class("harmony-gallery");
        dialog.set_content_width(WIDTH);
        dialog.set_content_height(HEIGHT);
        Rc::new(Self {
            dialog,
            stack,
            switcher,
            pages,
        })
    }

    /// Shows `items` (newest first) in place of what it showed.
    pub fn fill(&self, items: Vec<Item>) {
        let focus = self.dialog.root().and_then(|root| root.focus());
        if focus.is_some_and(|focus| self.pages.iter().any(|(_, page)| focus.is_ancestor(page))) {
            self.focus_tab();
        }
        for (_, page) in &self.pages {
            while let Some(child) = page.first_child() {
                page.remove(&child);
            }
        }
        let grid = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(true)
            .min_children_per_line(2)
            .max_children_per_line(6)
            .column_spacing(8)
            .row_spacing(8)
            .valign(gtk::Align::Start)
            .build();
        for item in items {
            let Some((_, page)) = self.pages.iter().find(|(kind, _)| *kind == item.kind) else {
                continue;
            };
            if item.kind == Kind::Picture {
                if grid.parent().is_none() {
                    page.append(&grid);
                }
                grid.append(&picture_tile(item));
            } else {
                page.append(&line(item));
            }
        }
        for (kind, page) in &self.pages {
            if page.first_child().is_none() {
                let nothing = label(kind.nothing(), &["harmony-muted"]);
                nothing.set_halign(gtk::Align::Center);
                nothing.set_vexpand(true);
                page.append(&nothing);
            }
        }
    }

    /// Focuses the open page's tab, before the button with the focus goes:
    /// with the focus on nothing, Esc would not close the gallery, and taking
    /// it after the button is gone does not last.
    fn focus_tab(&self) {
        let open = self.stack.visible_child_name();
        let at = Kind::ALL
            .iter()
            .position(|kind| open.as_deref() == Some(kind.title()));
        let tab = self
            .switcher
            .observe_children()
            .item(at.and_then(|at| u32::try_from(at).ok()).unwrap_or(0));
        if let Some(tab) = tab.and_downcast::<gtk::Widget>() {
            tab.grab_focus();
        }
    }
}

fn go_button(go: Box<dyn Fn()>) -> gtk::Button {
    let button = icon_button("go-jump-symbolic", "Ir para a mensagem");
    button.connect_clicked(move |_| go());
    button
}

fn picture_tile(item: Item) -> gtk::FlowBoxChild {
    let shown: gtk::Widget = match &item.picture {
        Some(texture) => gtk::Picture::builder()
            .paintable(texture)
            .content_fit(gtk::ContentFit::Cover)
            .can_shrink(true)
            .alternative_text(item.title.as_str())
            .build()
            .upcast(),
        None => label("ainda não veio", &["harmony-muted", "harmony-small"]).upcast(),
    };
    if item.picture.is_none() {
        shown.set_halign(gtk::Align::Center);
    }
    // Both ways: the picture's own size must not reach the grid.
    let high = adw::Clamp::builder()
        .child(&shown)
        .orientation(gtk::Orientation::Vertical)
        .maximum_size(THUMB_HEIGHT)
        .tightening_threshold(THUMB_HEIGHT)
        .height_request(THUMB_HEIGHT)
        .build();
    let wide = adw::Clamp::builder()
        .child(&high)
        .maximum_size(THUMB_WIDTH)
        .tightening_threshold(THUMB_WIDTH)
        .build();
    let button = gtk::Button::builder()
        .child(&wide)
        .tooltip_text(item.title.as_str())
        .css_classes(["harmony-picture"])
        .overflow(gtk::Overflow::Hidden)
        .build();
    match item.action {
        Some((_, act)) => {
            button.connect_clicked(move |_| act());
        }
        None => button.set_sensitive(false),
    }
    let detail = label(&item.detail, &["harmony-muted", "harmony-small"]);
    detail.set_hexpand(true);
    let caption = row(0);
    caption.append(&detail);
    caption.append(&go_button(item.go));
    let tile = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .width_request(THUMB_WIDTH)
        .halign(gtk::Align::Center)
        .build();
    tile.append(&button);
    tile.append(&caption);
    gtk::FlowBoxChild::builder()
        .child(&tile)
        .focusable(false)
        .build()
}

/// A video, a file or a link: title, detail and its buttons.
fn line(item: Item) -> gtk::Box {
    let title = label(&item.title, &[]);
    title.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    title.set_tooltip_text(Some(&item.title));
    let texts = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .build();
    texts.append(&title);
    texts.append(&label(&item.detail, &["harmony-muted", "harmony-small"]));
    let line = row(8);
    line.add_css_class("harmony-file");
    line.append(&texts);
    if let Some((text, act)) = item.action {
        let button = text_button(text, false);
        button.set_valign(gtk::Align::Center);
        button.connect_clicked(move |_| act());
        line.append(&button);
    }
    line.append(&go_button(item.go));
    line
}
