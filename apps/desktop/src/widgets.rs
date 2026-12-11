//! Small pieces every page uses, in Harmony's look (`data/style.css`).

use adw::prelude::*;
use harmony_protocol::PeerId;

/// How many `harmony-color-N` classes the stylesheet has.
const PERSON_COLORS: u64 = 5;

/// Loads the stylesheet; the look is dark only. Once GTK is up.
pub(crate) fn load_style() {
    adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);
    let Some(display) = gtk::gdk::Display::default() else {
        return;
    };
    let provider = gtk::CssProvider::new();
    provider.load_from_string(include_str!("../data/style.css"));
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}

/// The colour class of someone in the room; our own colour is the accent,
/// which needs none.
pub(crate) fn person_color(peer: PeerId) -> String {
    format!("harmony-color-{}", peer.0 % PERSON_COLORS)
}

/// A round avatar with the name's initial. `peer`: `None` for ourselves.
pub(crate) fn avatar(name: &str, peer: Option<PeerId>, size: i32) -> gtk::Label {
    let avatar = gtk::Label::builder()
        .label(initial(name))
        .width_request(size)
        .height_request(size)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .css_classes(["harmony-avatar"])
        .build();
    if let Some(peer) = peer {
        avatar.add_css_class(&person_color(peer));
    }
    avatar
}

pub(crate) fn initial(name: &str) -> String {
    name.trim()
        .chars()
        .next()
        .map_or_else(|| "?".into(), |c| c.to_uppercase().collect())
}

/// A left-aligned label that never reads markup and shortens with "…".
pub(crate) fn label(text: &str, classes: &[&str]) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(classes)
        .build()
}

/// Like [`label`], but long text continues on the next line.
pub(crate) fn paragraph(text: &str, classes: &[&str]) -> gtk::Label {
    let label = label(text, classes);
    label.set_ellipsize(gtk::pango::EllipsizeMode::None);
    label.set_wrap(true);
    label
}

/// A small heading over a field or list.
pub(crate) fn section(text: &str) -> gtk::Label {
    label(&text.to_uppercase(), &["harmony-section"])
}

/// The red "AO VIVO" tag.
pub(crate) fn live_badge() -> gtk::Label {
    let badge = label("AO VIVO", &["harmony-live"]);
    badge.set_valign(gtk::Align::Center);
    badge.set_ellipsize(gtk::pango::EllipsizeMode::None);
    badge
}

/// The app's text button; `suggested` is the orange one.
pub(crate) fn text_button(text: &str, suggested: bool) -> gtk::Button {
    let button = gtk::Button::builder()
        .label(text)
        .css_classes(["harmony-button"])
        .build();
    if suggested {
        button.add_css_class("suggested-action");
    }
    button
}

/// A flat button with only an icon; `tooltip` also names it for screen
/// readers.
pub(crate) fn icon_button(icon: &str, tooltip: &str) -> gtk::Button {
    gtk::Button::builder()
        .icon_name(icon)
        .tooltip_text(tooltip)
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_of_a_name() {
        assert_eq!(initial("lia"), "L");
        assert_eq!(initial("  élida"), "É");
        assert_eq!(initial(""), "?");
    }
}
