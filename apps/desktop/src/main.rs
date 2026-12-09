//! Harmony desktop app (v0.1.2, minimal window): share the screen or watch.
//!
//! `harmony [invite link]` opens the window; with a link it goes straight to
//! "Entrar numa sala" with the link filled in. `harmony --check` lists the
//! GStreamer elements found (diagnostics, also for the AppImage).

mod appimage;
mod chat_panel;
mod relay;
mod room;
mod room_page;
mod share;
mod sounds;
mod voice_panel;
mod window;

use std::sync::OnceLock;

use adw::prelude::*;
use anyhow::Context;
use gtk::{gio, glib};
use tracing_subscriber::EnvFilter;

const APP_ID: &str = "io.github.harmony.Harmony";
/// The app icon (SVG), embedded for the home page and the AppImage menu entry.
pub(crate) const APP_ICON: &[u8] = include_bytes!("../data/io.github.harmony.Harmony.svg");

static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

/// Tokio runtime for signaling, the portal and the helper processes; GTK
/// keeps the main thread. Set in `main` before any window exists.
fn runtime() -> &'static tokio::runtime::Runtime {
    RUNTIME
        .get()
        .unwrap_or_else(|| unreachable!("the runtime is created at startup"))
}

/// Padding inside the room's shelf cards (libadwaita's `.card` has none).
const STYLE: &str = ".harmony-tile { padding: 12px; }";

/// Loads [`STYLE`] once GTK is up.
fn app_style() {
    let Some(display) = gtk::gdk::Display::default() else {
        return;
    };
    let provider = gtk::CssProvider::new();
    provider.load_from_string(STYLE);
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}

fn main() -> anyhow::Result<glib::ExitCode> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();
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
    app.connect_startup(|_| app_style());
    app.connect_activate(move |app| window::build(app, link.clone()));
    // The link was read above; GApplication must not parse it as a file.
    Ok(app.run_with_args(&[] as &[&str]))
}
