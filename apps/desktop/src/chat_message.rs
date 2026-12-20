//! One message of the chat ([`crate::chat_panel`]): what it says, the
//! message it answers quoted above, the reactions below, and the buttons to
//! answer and react, shown while the mouse (or the keyboard focus) is on it.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;
use harmony_protocol::{PeerId, REACTIONS};

use crate::faces::{self, Who};
use crate::widgets::{icon_button, label, person_color};
use crate::window::row;

/// The author's picture in a quote.
const QUOTE_AVATAR: i32 = 16;
/// How much of a message its quotes keep.
const SNIPPET_CHARS: usize = 120;
/// How long a message stays lit after a quote leads to it.
const FLASH: Duration = Duration::from_millis(1200);

/// Puts our reaction (an emoji), or takes it back (`false`).
pub(crate) type React = Rc<dyn Fn(&str, bool)>;

/// What the buttons of a message do.
pub(crate) struct Actions {
    pub reply: Box<dyn Fn()>,
    pub react: React,
}

/// A message in the conversation.
pub(crate) struct Posted {
    pub root: gtk::Overlay,
    pub author: Option<PeerId>,
    /// The author's name then: they may have left since.
    pub name: String,
    pub snippet: String,
    reactions: RefCell<Reactions>,
    pills: gtk::Box,
    react: Option<React>,
}

impl Posted {
    /// `quote` ([`quote`], [`lost_quote`]) goes above `child`. Without
    /// `actions` nobody can point at the message (it has no id).
    pub fn new(
        author: Option<PeerId>,
        name: String,
        snippet: String,
        quote: Option<gtk::Widget>,
        child: &impl IsA<gtk::Widget>,
        actions: Option<Actions>,
    ) -> Rc<Self> {
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .build();
        if let Some(quote) = quote {
            content.append(&quote);
        }
        content.append(child);
        let pills = row(4);
        pills.set_visible(false);
        pills.set_margin_top(4);
        content.append(&pills);
        let root = gtk::Overlay::builder()
            .child(&content)
            .css_classes(["harmony-message"])
            .build();
        let react = actions.map(|actions| {
            root.add_overlay(&buttons(actions.reply, actions.react.clone()));
            actions.react
        });
        Rc::new(Self {
            root,
            author,
            name,
            snippet,
            reactions: RefCell::default(),
            pills,
            react,
        })
    }

    /// `who` (`None`: ourselves), called `name`, reacted or took it back.
    pub fn reacted(&self, who: Option<PeerId>, name: &str, emoji: &str, on: bool) {
        if self.reactions.borrow_mut().set(who, name, emoji, on) {
            self.show_reactions();
        }
    }

    /// `who` left: their reactions stay, and are theirs again if someone of
    /// the same name comes back.
    pub fn left(&self, who: PeerId) {
        self.reactions.borrow_mut().left(who);
    }

    fn show_reactions(&self) {
        while let Some(pill) = self.pills.first_child() {
            self.pills.remove(&pill);
        }
        let reactions = self.reactions.borrow();
        for (emoji, people) in &reactions.0 {
            let ours = people.iter().any(|p| p.who == Reactor::Us);
            let pill = gtk::Button::builder()
                .label(format!("{emoji} {}", people.len()))
                .tooltip_text(names(people))
                .css_classes(["harmony-reaction"])
                .build();
            if ours {
                pill.add_css_class("ours");
            }
            if let Some(react) = self.react.clone() {
                let emoji = emoji.clone();
                pill.connect_clicked(move |_| react(&emoji, !ours));
            }
            self.pills.append(&pill);
        }
        self.pills.set_visible(!reactions.0.is_empty());
    }

    /// Lights the message up for a moment.
    pub fn flash(&self) {
        self.root.add_css_class("harmony-flash");
        let root = self.root.downgrade();
        glib::timeout_add_local_once(FLASH, move || {
            if let Some(root) = root.upgrade() {
                root.remove_css_class("harmony-flash");
            }
        });
    }
}

/// "Responder" and "Reagir", over the message's top right corner. Always
/// there, only transparent: that way the keyboard reaches them too.
fn buttons(reply: Box<dyn Fn()>, react: React) -> gtk::Box {
    let bar = row(0);
    bar.add_css_class("harmony-message-actions");
    bar.set_halign(gtk::Align::End);
    bar.set_valign(gtk::Align::Start);
    let answer = icon_button("mail-reply-sender-symbolic", "Responder");
    answer.connect_clicked(move |_| reply());
    let smile = gtk::Button::builder()
        .label("🙂")
        .tooltip_text("Reagir")
        .css_classes(["flat"])
        .build();
    let weak = bar.downgrade();
    smile.connect_clicked(move |button| {
        if let Some(bar) = weak.upgrade() {
            choose_reaction(button, &bar, react.clone());
        }
    });
    bar.append(&answer);
    bar.append(&smile);
    bar
}

fn choose_reaction(button: &gtk::Button, bar: &gtk::Box, react: React) {
    let choices = row(2);
    let popover = gtk::Popover::builder()
        .child(&choices)
        .css_classes(["harmony-react"])
        .build();
    for emoji in REACTIONS {
        let choice = gtk::Button::builder()
            .label(emoji)
            .css_classes(["flat"])
            .build();
        let react = react.clone();
        let weak = popover.downgrade();
        choice.connect_clicked(move |_| {
            react(emoji, true);
            if let Some(popover) = weak.upgrade() {
                popover.popdown();
            }
        });
        choices.append(&choice);
    }
    popover.set_parent(button);
    // The message stays lit, with its buttons, while the choice is open.
    let message = bar.parent();
    if let Some(message) = &message {
        message.add_css_class("open");
    }
    let weak = message.map(|message| message.downgrade());
    popover.connect_closed(move |popover| {
        if let Some(message) = weak.as_ref().and_then(|weak| weak.upgrade()) {
            message.remove_css_class("open");
        }
        let popover = popover.clone();
        glib::idle_add_local_once(move || popover.unparent());
    });
    popover.popup();
}

/// The quote of `original`, above its answer; clicking it calls `show`.
pub(crate) fn quote(original: &Posted, show: impl Fn() + 'static) -> gtk::Widget {
    let author = label(&original.name, &["harmony-author"]);
    author.set_ellipsize(gtk::pango::EllipsizeMode::None);
    if let Some(peer) = original.author {
        author.add_css_class(&person_color(peer));
    }
    faces::tint_name(Who::from(original.author), &author);
    let line = row(6);
    line.append(&arrow());
    let picture = faces::avatar(Who::from(original.author), &original.name, QUOTE_AVATAR);
    picture.add_css_class("harmony-quote-avatar");
    line.append(&picture);
    line.append(&author);
    line.append(&label(&original.snippet, &["harmony-muted"]));
    let button = gtk::Button::builder()
        .child(&line)
        .tooltip_text("Ir para a mensagem")
        .halign(gtk::Align::Start)
        .css_classes(["flat", "harmony-quote"])
        .build();
    button.connect_clicked(move |_| show());
    button.upcast()
}

/// In the quote's place when we do not have the message it answers.
pub(crate) fn lost_quote() -> gtk::Widget {
    let line = row(6);
    line.add_css_class("harmony-quote");
    line.append(&arrow());
    line.append(&label(
        "Resposta a uma mensagem que você não recebeu",
        &["harmony-muted"],
    ));
    line.upcast()
}

/// The arrow that starts a quote, up from the answer and to the right, thin
/// at the tail and thicker towards the head (like "➦"). Drawn: that character changes with the font, and icon themes
/// only have thin arrows.
fn arrow() -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(17)
        .content_height(14)
        .valign(gtk::Align::Center)
        .css_classes(["harmony-quote-arrow"])
        .build();
    area.set_draw_func(|area, cr, width, height| {
        let color = area.color();
        cr.set_source_rgba(
            f64::from(color.red()),
            f64::from(color.green()),
            f64::from(color.blue()),
            f64::from(color.alpha()),
        );
        // The line around it rounds the corners.
        let line = 1.2;
        cr.set_line_join(gtk::cairo::LineJoin::Round);
        cr.set_line_width(line);
        let x = |part: f64| line / 2.0 + part * (f64::from(width) - line);
        let y = |part: f64| line / 2.0 + part * (f64::from(height) - line);
        // The head, then under the bend to the pointed tail and back over it.
        cr.move_to(x(0.62), y(0.0));
        cr.line_to(x(1.0), y(0.44));
        cr.line_to(x(0.62), y(0.88));
        cr.line_to(x(0.62), y(0.63));
        cr.curve_to(x(0.36), y(0.62), x(0.16), y(0.74), x(0.0), y(1.0));
        cr.curve_to(x(0.07), y(0.56), x(0.28), y(0.28), x(0.62), y(0.23));
        cr.close_path();
        let _ = cr.fill_preserve();
        let _ = cr.stroke();
    });
    area
}

/// The start of a text on one line, for quotes.
pub(crate) fn snippet(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut start: String = line.chars().take(SNIPPET_CHARS).collect();
    if start.len() < line.len() {
        start.push('…');
    }
    start
}

// ------------------------------------------------------------ reactions ----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reactor {
    Us,
    Peer(PeerId),
    /// Left the room.
    Gone,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Person {
    who: Reactor,
    name: String,
}

/// Who reacted with what, in the order each emoji first came.
#[derive(Debug, Default)]
struct Reactions(Vec<(String, Vec<Person>)>);

impl Reactions {
    /// Whether anything changed.
    fn set(&mut self, who: Option<PeerId>, name: &str, emoji: &str, on: bool) -> bool {
        let who = who.map_or(Reactor::Us, Reactor::Peer);
        let at = self.0.iter().position(|(e, _)| e == emoji);
        if !on {
            let Some(at) = at else { return false };
            let people = &mut self.0[at].1;
            let Some(person) = find(people, who, name) else {
                return false;
            };
            people.remove(person);
            if people.is_empty() {
                self.0.remove(at);
            }
            return true;
        }
        let at = at.unwrap_or_else(|| {
            self.0.push((emoji.to_owned(), Vec::new()));
            self.0.len() - 1
        });
        let people = &mut self.0[at].1;
        let person = Person {
            who,
            name: name.to_owned(),
        };
        match find(people, who, name) {
            Some(at) if people[at] == person => return false,
            Some(at) => people[at] = person,
            None => people.push(person),
        }
        true
    }

    fn left(&mut self, peer: PeerId) {
        for person in self.0.iter_mut().flat_map(|(_, people)| people) {
            if person.who == Reactor::Peer(peer) {
                person.who = Reactor::Gone;
            }
        }
    }
}

/// `who` among `people`. Coming back to the room gives a new id: then the
/// name tells.
fn find(people: &[Person], who: Reactor, name: &str) -> Option<usize> {
    people.iter().position(|p| p.who == who).or_else(|| {
        people
            .iter()
            .position(|p| p.who == Reactor::Gone && p.name == name)
    })
}

fn names(people: &[Person]) -> String {
    let names: Vec<&str> = people
        .iter()
        .map(|p| match p.who {
            Reactor::Us => "Você",
            _ => p.name.as_str(),
        })
        .collect();
    match names.split_last() {
        Some((last, [])) => (*last).to_owned(),
        Some((last, rest)) => format!("{} e {last}", rest.join(", ")),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippets_fit_one_line() {
        assert_eq!(snippet("  oi,\n\ttudo  bem? "), "oi, tudo bem?");
        let long = snippet(&"é".repeat(200));
        assert_eq!(long.chars().count(), SNIPPET_CHARS + 1);
        assert!(long.ends_with('…'));
        assert!(!snippet(&"é".repeat(SNIPPET_CHARS)).ends_with('…'));
    }

    #[test]
    fn reactions_count_each_person_once() {
        let (ana, beto) = (PeerId(1), PeerId(2));
        let mut reactions = Reactions::default();
        assert!(reactions.set(Some(ana), "Ana", "👍", true));
        assert!(!reactions.set(Some(ana), "Ana", "👍", true));
        assert!(reactions.set(None, "Eu", "👍", true));
        assert!(reactions.set(Some(beto), "Beto", "🔥", true));
        assert!(reactions.set(Some(beto), "Beto", "👍", true));
        assert_eq!(names(&reactions.0[0].1), "Ana, Você e Beto");
        assert_eq!(names(&reactions.0[1].1), "Beto");

        // Taken back: the last one takes the emoji away.
        assert!(reactions.set(Some(beto), "Beto", "🔥", false));
        assert!(!reactions.set(Some(beto), "Beto", "🔥", false));
        assert_eq!(reactions.0.len(), 1);
        assert_eq!(names(&reactions.0[0].1), "Ana, Você e Beto");
    }

    #[test]
    fn reactions_survive_a_reconnection() {
        let mut reactions = Reactions::default();
        reactions.set(Some(PeerId(1)), "Ana", "👍", true);
        // Another Ana, while the first is here, is someone else.
        reactions.set(Some(PeerId(2)), "Ana", "👍", true);
        assert_eq!(reactions.0[0].1.len(), 2);
        reactions.left(PeerId(1));
        assert_eq!(reactions.0[0].1.len(), 2);
        // Back with a new id: the same reaction, hers to take back.
        assert!(reactions.set(Some(PeerId(3)), "Ana", "👍", true));
        assert_eq!(reactions.0[0].1.len(), 2);
        assert!(reactions.set(Some(PeerId(3)), "Ana", "👍", false));
        assert_eq!(reactions.0[0].1.len(), 1);
    }
}
