//! Interface sounds, built into the binary (`data/sounds/`). The folder also
//! holds sounds for features that do not exist yet (mentions, join
//! requests, saved clips, transmission sound on/off); they get a variant
//! here when those arrive. Also the home page's music ([`HomeMusic`],
//! `data/music/`).

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use gtk::glib;
use harmony_media::gst;
use harmony_media::music::Music;

/// Something worth hearing in the room.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Sound {
    /// We are in the room.
    YouJoined,
    /// Back in the room after the connection dropped.
    Reconnected,
    /// Our connection to the room dropped; reconnecting.
    ConnectionLost,
    PeerJoined,
    PeerLeft,
    Message,
    MicOn,
    MicOff,
    ShareStarted,
    ShareEnded,
}

impl Sound {
    fn wav(self) -> &'static [u8] {
        match self {
            Self::YouJoined => include_bytes!("../data/sounds/you_joined.wav"),
            Self::Reconnected => include_bytes!("../data/sounds/reconnected.wav"),
            Self::ConnectionLost => include_bytes!("../data/sounds/connection_lost.wav"),
            Self::PeerJoined => include_bytes!("../data/sounds/peer_joined.wav"),
            Self::PeerLeft => include_bytes!("../data/sounds/peer_left.wav"),
            Self::Message => include_bytes!("../data/sounds/message.wav"),
            Self::MicOn => include_bytes!("../data/sounds/mic_on.wav"),
            Self::MicOff => include_bytes!("../data/sounds/mic_off.wav"),
            Self::ShareStarted => include_bytes!("../data/sounds/share_started.wav"),
            Self::ShareEnded => include_bytes!("../data/sounds/share_ended.wav"),
        }
    }
}

/// Plays `sound`; a failure (no `wavparse`, no PipeWire) only logs.
pub(crate) fn play(sound: Sound) {
    if let Err(err) = harmony_media::sound::play(sound.wav()) {
        tracing::warn!(?sound, "cannot play an interface sound: {err}");
    }
}

/// The home page's music: Opus in WebM, so it needs only the plugins the
/// chat's videos already use.
const HOME_MUSIC: &[u8] = include_bytes!("../data/music/home.webm");
/// In the background: well under the interface sounds.
const MUSIC_VOLUME: f64 = 0.3;

/// Music in a loop while the home page shows, unless turned off (the
/// choice is kept between runs). Paused, not restarted, while away.
pub(crate) struct HomeMusic {
    music: RefCell<Option<Music>>,
    watch: RefCell<Option<gst::bus::BusWatchGuard>>,
    showing: Cell<bool>,
    muted: Cell<bool>,
    /// It failed once (no decoder, no sound server): not tried again.
    broken: Cell<bool>,
}

impl HomeMusic {
    pub(crate) fn new() -> Rc<Self> {
        Rc::new(Self {
            music: RefCell::default(),
            watch: RefCell::default(),
            showing: Cell::new(false),
            muted: Cell::new(muted_file().is_some_and(|f| f.exists())),
            broken: Cell::new(false),
        })
    }

    pub(crate) fn muted(&self) -> bool {
        self.muted.get()
    }

    pub(crate) fn set_muted(self: &Rc<Self>, muted: bool) {
        self.muted.set(muted);
        if let Some(file) = muted_file() {
            let saved = if muted {
                file.parent()
                    .map_or(Ok(()), std::fs::create_dir_all)
                    .and_then(|()| std::fs::write(&file, b""))
            } else {
                match std::fs::remove_file(&file) {
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
                    other => other,
                }
            };
            if let Err(err) = saved {
                tracing::warn!("cannot keep the music choice: {err}");
            }
        }
        self.update();
    }

    /// The home page shows (`true`) or is gone (`false`).
    pub(crate) fn set_showing(self: &Rc<Self>, showing: bool) {
        self.showing.set(showing);
        self.update();
    }

    fn update(self: &Rc<Self>) {
        if self.showing.get() && !self.muted.get() {
            self.start();
        } else if let Some(music) = self.music.borrow().as_ref() {
            music.pause();
        }
    }

    fn start(self: &Rc<Self>) {
        if self.broken.get() {
            return;
        }
        if self.music.borrow().is_none() {
            match self.open() {
                Ok(music) => *self.music.borrow_mut() = Some(music),
                Err(err) => {
                    tracing::warn!("no music on the home page: {err:#}");
                    self.broken.set(true);
                    return;
                }
            }
        }
        if let Some(music) = self.music.borrow().as_ref() {
            music.play();
        }
    }

    fn open(self: &Rc<Self>) -> anyhow::Result<Music> {
        let music = Music::new(glib::Bytes::from_static(HOME_MUSIC), MUSIC_VOLUME)?;
        let bus = music
            .bus()
            .ok_or_else(|| anyhow::anyhow!("pipeline without a bus"))?;
        let this: Weak<Self> = Rc::downgrade(self);
        let watch = bus.add_watch_local(move |_, msg| {
            let Some(this) = this.upgrade() else {
                return glib::ControlFlow::Break;
            };
            match msg.view() {
                gst::MessageView::Eos(_) => {
                    if let Some(music) = this.music.borrow().as_ref() {
                        music.rewind();
                    }
                }
                gst::MessageView::Error(err) => {
                    tracing::warn!(
                        "the home page's music stopped: {} ({:?})",
                        err.error(),
                        err.debug()
                    );
                    this.broken.set(true);
                    // Not from inside the watch it owns.
                    glib::idle_add_local_once(move || {
                        this.music.borrow_mut().take();
                        this.watch.borrow_mut().take();
                    });
                }
                _ => {}
            }
            glib::ControlFlow::Continue
        })?;
        *self.watch.borrow_mut() = Some(watch);
        Ok(music)
    }
}

/// Exists while the music is off.
fn muted_file() -> Option<PathBuf> {
    let dir = glib::user_config_dir();
    (!dir.as_os_str().is_empty()).then(|| dir.join("harmony").join("home-music-off"))
}
