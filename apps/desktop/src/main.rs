//! Harmony desktop app: a room with voice, chat and shared screens.
//!
//! `harmony [invite link]` opens the window; with a link it fills it in on
//! the home page (the room opens on "Entrar", never by itself). `harmony --check` lists the
//! GStreamer elements found (diagnostics, also for the AppImage).
//! `HARMONY_DEV=1` (or F1 in the window) turns on developer mode ([`dev_mode`]).

mod appimage;
mod card;
mod chat_gallery;
mod chat_message;
mod chat_panel;
mod clip_view;
mod collection;
mod collection_view;
mod faces;
mod games;
mod link_preview;
mod listening;
mod logfile;
mod notify;
mod playing;
mod profile;
mod relay;
mod room;
mod room_page;
mod settings;
mod share;
mod sounds;
mod tips;
mod voice_changer;
mod voice_panel;
mod widgets;
mod window;

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use adw::prelude::*;
use anyhow::Context;
use gtk::{gio, glib};

const APP_ID: &str = "io.github.harmony.Harmony";
/// The app icon (SVG), embedded for the home page and the AppImage menu entry.
pub(crate) const APP_ICON: &[u8] = include_bytes!("../data/io.github.harmony.Harmony.svg");

static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

/// Developer mode: shows what only helps to test the app, such as the
/// room's link on this machine and the app's log. On from the start with `HARMONY_DEV=1`;
/// F1 turns it on and off (until the app closes).
pub(crate) fn dev_mode() -> bool {
    dev_flag().load(Ordering::Relaxed)
}

/// Turns developer mode on or off; returns the new state.
pub(crate) fn toggle_dev_mode() -> bool {
    !dev_flag().fetch_xor(true, Ordering::Relaxed)
}

fn dev_flag() -> &'static AtomicBool {
    static DEV: OnceLock<AtomicBool> = OnceLock::new();
    DEV.get_or_init(|| {
        let on = std::env::var_os("HARMONY_DEV").is_some_and(|v| !v.is_empty() && v != "0");
        AtomicBool::new(on)
    })
}

/// Tokio runtime for signaling, the portal and the helper processes; GTK
/// keeps the main thread. Set in `main` before any window exists.
fn runtime() -> &'static tokio::runtime::Runtime {
    RUNTIME
        .get()
        .unwrap_or_else(|| unreachable!("the runtime is created at startup"))
}

fn main() -> anyhow::Result<glib::ExitCode> {
    // The program's name is also the window's X11 class (WM_CLASS), and
    // GNOME looks for the menu entry by it first: from an AppImage it was
    // "AppRun.wrapped", and the window got a generic icon. Set before GTK
    // starts. The name the sound server shows stays "Harmony".
    glib::set_prgname(Some(APP_ID));
    glib::set_application_name("Harmony");
    logfile::init();
    harmony_media::init()?;
    if std::env::args().nth(1).as_deref() == Some("--check") {
        let ok = harmony_media::check::report();
        return Ok(glib::ExitCode::from(if ok { 0 } else { 1 }));
    }
    gstgtk4::plugin_register_static().context("cannot register gtk4paintablesink")?;
    appimage::integrate();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("cannot start the tokio runtime")?;
    let _ = RUNTIME.set(runtime);

    let link = std::env::args().nth(1);
    let app = adw::Application::builder()
        .application_id(APP_ID)
        // Several windows may run at once (e.g. host and viewer on one machine).
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_startup(|_| {
        widgets::load_style();
        // Our own face, everywhere it shows.
        profile::current();
        // The window's own icon (on X11, `_NET_WM_ICON`), found in the icon
        // theme: installed by the packages, inside the AppImage. GNOME shows
        // it when it cannot tell which menu entry a window belongs to.
        gtk::Window::set_default_icon_name(APP_ID);
    });
    app.connect_activate(move |app| window::build(app, link.clone()));
    // The link was read above; GApplication must not parse it as a file.
    Ok(app.run_with_args(&[] as &[&str]))
}
