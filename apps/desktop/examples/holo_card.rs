//! The collectible card (`src/card.rs`) on its own, to look at it while
//! changing it: our own profile as a card, with the pattern and number
//! picked here. Not part of the app.
//!
//! `cargo run -p harmony-desktop --example holo_card`
//!
//! Uses our own profile from `$XDG_CONFIG_HOME/harmony/profile/` (picture,
//! background, colour) when there is one. `HOLO_CARD_SHOTS=<dir>` saves a
//! few pictures there and quits.

// Not everything of the app's card is used here.
#[allow(dead_code)]
#[path = "../src/card.rs"]
mod card;

/// What `card.rs` takes from the app's `widgets.rs` (which needs the rest
/// of the app).
mod widgets {
    use gtk::gdk;

    pub(crate) const DEFAULT_ACCENT: u32 = 0xff7a1a;

    pub(crate) fn rgba(color: u32) -> gdk::RGBA {
        let channel = |shift: u32| f32::from(((color >> shift) & 0xff) as u8) / 255.0;
        gdk::RGBA::new(channel(16), channel(8), channel(0), 1.0)
    }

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

    pub(crate) fn text_on(color: u32) -> u32 {
        let c = |shift: u32| f64::from((color >> shift) & 0xff) / 255.0;
        if 0.2126 * c(16) + 0.7152 * c(8) + 0.0722 * c(0) > 0.55 {
            0x17181c
        } else {
            0xffffff
        }
    }
}

use std::path::PathBuf;
use std::time::Duration;

use adw::prelude::*;
use card::{HoloCard, Look};
use gtk::{gdk, glib, graphene};
use harmony_protocol::Holo;

fn profile_dir() -> PathBuf {
    glib::user_config_dir().join("harmony").join("profile")
}

fn picture(name: &str) -> Option<gdk::Paintable> {
    gdk::Texture::from_filename(profile_dir().join(name))
        .ok()
        .map(|t| t.upcast())
}

fn profile_color() -> Option<u32> {
    let keys = glib::KeyFile::new();
    keys.load_from_file(profile_dir().join("profile.ini"), glib::KeyFileFlags::NONE)
        .ok()?;
    let text = keys.string("profile", "color").ok()?;
    u32::from_str_radix(text.strip_prefix('#')?, 16).ok()
}

fn controls(card: &HoloCard) -> gtk::Box {
    let column = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .width_request(240)
        .valign(gtk::Align::Center)
        .build();
    let heading = |text: &str| {
        let label = gtk::Label::builder().label(text).xalign(0.0).build();
        label.add_css_class("heading");
        label
    };
    let names: Vec<&str> = Holo::ALL.iter().map(|h| card::holo_name(*h)).collect();
    let holo = gtk::DropDown::from_strings(&names);
    holo.connect_selected_notify({
        let card = card.downgrade();
        move |dropdown| {
            if let (Some(card), Some(holo)) =
                (card.upgrade(), Holo::ALL.get(dropdown.selected() as usize))
            {
                card.set_look(Look {
                    holo: *holo,
                    ..card.look()
                });
            }
        }
    });
    column.append(&heading("Holográfico"));
    column.append(&holo);
    let number = gtk::SpinButton::with_range(0.0, 999.0, 1.0);
    number.set_value(7.0);
    number.connect_value_changed({
        let card = card.downgrade();
        move |spin| {
            if let Some(card) = card.upgrade() {
                card.set_look(Look {
                    number: u16::try_from(spin.value_as_int()).ok(),
                    ..card.look()
                });
            }
        }
    });
    column.append(&heading("Número"));
    column.append(&number);
    // The button of the room's profile, which shows the card large.
    let look = card.look();
    let view = card::view_button(look.holo, look.color, {
        let card = card.downgrade();
        move || card.upgrade().map(|c| c.look())
    });
    view.set_margin_top(12);
    column.append(&view);
    column
}

/// Pictures of the card at a few angles and shines, for a look without a
/// screen; then quits.
fn take_shots(window: &adw::ApplicationWindow, card: &HoloCard, dir: PathBuf) {
    let (window, card) = (window.clone(), card.clone());
    // Made now: a widget's picture is empty the moment it is made.
    let whole = gtk::WidgetPaintable::new(window.content().as_ref());
    glib::timeout_add_local_once(Duration::from_millis(1500), move || {
        let shots = [
            ("1-arco-iris-parado", Holo::Rainbow, (0.0, 0.0)),
            ("2-arco-iris-inclinado", Holo::Rainbow, (0.8, -0.6)),
            ("3-brilhos", Holo::Sparkles, (-0.7, 0.4)),
            ("4-linhas", Holo::Lines, (0.6, 0.6)),
            ("5-estrelas", Holo::Stars, (-0.5, -0.7)),
            ("6-nenhum", Holo::None, (0.7, 0.2)),
        ];
        let renderer = card.native().and_then(|n| n.renderer());
        for (name, holo, tilt) in shots {
            card.set_look(Look {
                holo,
                ..card.look()
            });
            let snapshot = gtk::Snapshot::new();
            card.draw_tilted(&snapshot, tilt);
            let (Some(node), Some(renderer)) = (snapshot.to_node(), renderer.as_ref()) else {
                eprintln!("{name}: nothing to save");
                continue;
            };
            let viewport = graphene::Rect::new(0.0, 0.0, card.width() as f32, card.height() as f32);
            let texture = renderer.render_texture(&node, Some(&viewport));
            let path = dir.join(format!("{name}.png"));
            if let Err(err) = texture.save_to_png(&path) {
                eprintln!("{}: {err}", path.display());
            }
        }
        // The whole window, then with the card shown large.
        let save_window = {
            let window = window.clone();
            move |name: &str| {
                let paintable = &whole;
                let (w, h) = (window.width(), window.height());
                let snapshot = gtk::Snapshot::new();
                paintable.snapshot(&snapshot, f64::from(w), f64::from(h));
                let (Some(node), Some(renderer)) = (snapshot.to_node(), renderer.as_ref()) else {
                    eprintln!("{name}: nothing to save");
                    return;
                };
                let viewport = graphene::Rect::new(0.0, 0.0, w as f32, h as f32);
                let path = dir.join(format!("{name}.png"));
                if let Err(err) = renderer
                    .render_texture(&node, Some(&viewport))
                    .save_to_png(&path)
                {
                    eprintln!("{}: {err}", path.display());
                }
            }
        };
        save_window("7-janela");
        let big = card::spotlight(card.look());
        glib::timeout_add_local_once(Duration::from_millis(800), move || {
            save_window("8-destaque");
            // Tilted, as under the mouse.
            if let Some(big) = &big {
                big.draw_tilted(&gtk::Snapshot::new(), (-0.6, -0.7));
                big.queue_draw();
            }
            glib::timeout_add_local_once(Duration::from_millis(300), move || {
                save_window("9-destaque-inclinado");
                window.close();
            });
        });
    });
}

fn main() -> glib::ExitCode {
    let app = adw::Application::builder()
        .application_id("io.github.harmony.HoloCardPreview")
        .build();
    app.connect_activate(|app| {
        adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);
        // The app's style, for the button.
        let css = gtk::CssProvider::new();
        css.load_from_string(include_str!("../data/style.css"));
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &css,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
        let name = glib::real_name().to_string_lossy().into_owned();
        let name = if name.is_empty() || name == "Unknown" {
            glib::user_name().to_string_lossy().into_owned()
        } else {
            name
        };
        let card = HoloCard::new(
            Look {
                name,
                color: profile_color(),
                number: Some(7),
                holo: Holo::Rainbow,
                art: picture("avatar"),
                backdrop: picture("banner"),
                place: Some((3, 12)),
            },
            // `HOLO_CARD_SCALE`: another size (the spotlight's goes to 1.3).
            std::env::var("HOLO_CARD_SCALE")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(1.0),
        );
        let content = gtk::Box::builder()
            .spacing(24)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(24)
            .build();
        content.append(&card);
        content.append(&controls(&card));
        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::new());
        view.set_content(Some(&content));
        let stage = gtk::Overlay::builder().child(&view).build();
        card::set_stage(&stage, &view);
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Cartão colecionável")
            .content(&stage)
            .build();
        window.present();
        if let Some(dir) = std::env::var_os("HOLO_CARD_SHOTS") {
            take_shots(&window, &card, PathBuf::from(dir));
        }
    });
    app.run_with_args::<&str>(&[])
}
