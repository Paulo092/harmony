//! Small pieces every page uses, in Harmony's look (`data/style.css`).

use std::cell::RefCell;

use adw::prelude::*;
use gtk::gdk;
use harmony_protocol::PeerId;

/// How many `harmony-color-N` classes the stylesheet has.
const PERSON_COLORS: u64 = 5;

/// The accent when none was chosen; `data/style.css` has the same.
pub(crate) const DEFAULT_ACCENT: u32 = 0xff7a1a;
/// Dark text, for light colours (`accent_fg_color`).
const DARK_TEXT: u32 = 0x17181c;
/// Text in a colour reads on the dark surfaces from this luminance up:
/// about 4.5:1 against the window's #1c1d22, the WCAG minimum for text.
const READABLE_LUMINANCE: f64 = 0.23;

thread_local! {
    /// The chosen accent's stylesheet, and the accent it was made for.
    static ACCENT: RefCell<Option<(gtk::CssProvider, Option<u32>)>> = const { RefCell::new(None) };
}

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
    set_accent(crate::settings::sound().accent);
    crate::settings::watch_sound(|settings| {
        set_accent(settings.accent);
        true
    });
}

/// The app's accent colour (`None`: the stylesheet's orange). Only this
/// computer sees it.
fn set_accent(accent: Option<u32>) {
    ACCENT.with_borrow_mut(|current| {
        if current.as_ref().is_some_and(|(_, shown)| *shown == accent) {
            return;
        }
        let provider = match current.take() {
            Some((provider, _)) => provider,
            None => {
                let provider = gtk::CssProvider::new();
                if let Some(display) = gdk::Display::default() {
                    gtk::style_context_add_provider_for_display(
                        &display,
                        &provider,
                        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
                    );
                }
                provider
            }
        };
        provider.load_from_string(&accent.map(accent_css).unwrap_or_default());
        *current = Some((provider, accent));
    });
}

/// The named colours libadwaita and `data/style.css` take the accent from.
/// Named colours, not CSS variables: GTK 4.14 has no variables, and
/// libadwaita 1.10 still derives its own from these (checked 2026-12-14).
fn accent_css(accent: u32) -> String {
    let fg = text_on(accent);
    let text = readable(mix(accent, 0xffffff, 0.2));
    format!(
        "@define-color accent_bg_color #{accent:06x};\n\
         @define-color accent_fg_color #{fg:06x};\n\
         @define-color accent_color #{text:06x};\n"
    )
}

/// `#rrggbb` as a colour.
pub(crate) fn parse_color(text: &str) -> Option<u32> {
    let hex = text.strip_prefix('#')?;
    (hex.len() == 6)
        .then(|| u32::from_str_radix(hex, 16).ok())
        .flatten()
}

pub(crate) fn rgba(color: u32) -> gdk::RGBA {
    let channel = |shift: u32| f32::from(((color >> shift) & 0xff) as u8) / 255.0;
    gdk::RGBA::new(channel(16), channel(8), channel(0), 1.0)
}

pub(crate) fn from_rgba(rgba: &gdk::RGBA) -> u32 {
    let channel = |v: f32| u32::from((v.clamp(0.0, 1.0) * 255.0).round() as u8);
    channel(rgba.red()) << 16 | channel(rgba.green()) << 8 | channel(rgba.blue())
}

/// Relative luminance (WCAG), 0 for black to 1 for white.
fn luminance(color: u32) -> f64 {
    let linear = |shift: u32| {
        let c = f64::from((color >> shift) & 0xff) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(16) + 0.7152 * linear(8) + 0.0722 * linear(0)
}

/// `a` with `amount` (0 to 1) of `b` mixed in.
pub(crate) fn mix(a: u32, b: u32, amount: f64) -> u32 {
    let channel = |shift: u32| {
        let (a, b) = (
            f64::from((a >> shift) & 0xff),
            f64::from((b >> shift) & 0xff),
        );
        ((a + (b - a) * amount).round() as u32).min(255) << shift
    };
    channel(16) | channel(8) | channel(0)
}

/// `color`, lightened as little as needed to read as text on the app's
/// dark surfaces: someone's colour may be almost black.
pub(crate) fn readable(color: u32) -> u32 {
    (0..=20)
        .map(|step| mix(color, 0xffffff, f64::from(step) / 20.0))
        .find(|c| luminance(*c) >= READABLE_LUMINANCE)
        .unwrap_or(0xffffff)
}

/// Dark or white text, whichever reads better on `color`.
pub(crate) fn text_on(color: u32) -> u32 {
    let contrast = |a: f64, b: f64| (a.max(b) + 0.05) / (a.min(b) + 0.05);
    let l = luminance(color);
    if contrast(l, luminance(DARK_TEXT)) >= contrast(l, 1.0) {
        DARK_TEXT
    } else {
        0xffffff
    }
}

/// The colour class of someone in the room; our own colour is the accent,
/// which needs none.
pub(crate) fn person_color(peer: PeerId) -> String {
    format!("harmony-color-{}", peer.0 % PERSON_COLORS)
}

/// The initial shown when someone has no picture.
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

    #[test]
    fn colours() {
        assert_eq!(from_rgba(&rgba(0x3dd68c)), 0x3dd68c);
        assert_eq!(parse_color("#ff7a1a"), Some(0xff7a1a));
        assert_eq!(parse_color("ff7a1a"), None);
        assert_eq!(parse_color("#ff7a1"), None);
        assert_eq!(mix(0x000000, 0xffffff, 0.5), 0x808080);
        // Bright colours stay; dark ones lighten until they read.
        assert_eq!(readable(DEFAULT_ACCENT), DEFAULT_ACCENT);
        assert_eq!(readable(0xffd23f), 0xffd23f);
        for dark in [0x000000, 0x101060, 0x400000, 0x1c1d22] {
            let light = readable(dark);
            assert_ne!(light, dark);
            assert!(luminance(light) >= READABLE_LUMINANCE);
        }
        assert_eq!(text_on(DEFAULT_ACCENT), DARK_TEXT);
        assert_eq!(text_on(0x101060), 0xffffff);
    }
}
