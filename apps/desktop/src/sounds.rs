//! Interface sounds, built into the binary (`data/sounds/`). The folder also
//! holds sounds for features that do not exist yet (mentions, join
//! requests, saved clips, transmission sound on/off); they get a variant
//! here when those arrive. Also the home page's music ([`HomeMusic`]),
//! when the build found one in `data/music/` (see `build.rs`).

use std::cell::{Cell, RefCell};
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
    /// Someone's card came into the collection.
    CardKept,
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
            // Made for saved clips, which do not exist yet.
            Self::CardKept => include_bytes!("../data/sounds/clip_saved.wav"),
        }
    }
}

/// Plays `sound`; a failure (no `wavparse`, no PipeWire) only logs.
pub(crate) fn play(sound: Sound) {
    let volume = crate::settings::gain(crate::settings::sound().interface);
    if let Err(err) = harmony_media::sound::play(sound.wav(), volume) {
        tracing::warn!(?sound, "cannot play an interface sound: {err}");
    }
}

// The home page's music, if the build found one (`build.rs`): Opus in WebM,
// so it needs only the plugins the chat's videos already use.
include!(concat!(env!("OUT_DIR"), "/home_music.rs"));

/// Whether the app has music for the home page.
pub(crate) fn has_home_music() -> bool {
    HOME_MUSIC.is_some()
}
/// At full slider: in the background, well under the interface sounds.
const MUSIC_VOLUME: f64 = 0.3;

/// Music in a loop while the home page shows, unless turned off in "Sons"
/// ([`crate::settings`]). Paused, not restarted, while away.
pub(crate) struct HomeMusic {
    music: RefCell<Option<Music>>,
    watch: RefCell<Option<gst::bus::BusWatchGuard>>,
    showing: Cell<bool>,
    /// It failed once (no decoder, no sound server): not tried again.
    broken: Cell<bool>,
}

impl HomeMusic {
    pub(crate) fn new() -> Rc<Self> {
        let music = Rc::new(Self {
            music: RefCell::default(),
            watch: RefCell::default(),
            showing: Cell::new(false),
            broken: Cell::new(false),
        });
        let weak = Rc::downgrade(&music);
        crate::settings::watch_sound(move |_| {
            let Some(music) = weak.upgrade() else {
                return false;
            };
            if let Some(playing) = music.music.borrow().as_ref() {
                playing.set_volume(volume());
            }
            music.update();
            true
        });
        music
    }

    /// The home page shows (`true`) or is gone (`false`).
    pub(crate) fn set_showing(self: &Rc<Self>, showing: bool) {
        self.showing.set(showing);
        self.update();
    }

    fn update(self: &Rc<Self>) {
        if self.showing.get() && crate::settings::sound().music_on {
            self.start();
        } else if let Some(music) = self.music.borrow().as_ref() {
            music.pause();
        }
    }

    fn start(self: &Rc<Self>) {
        if self.broken.get() || HOME_MUSIC.is_none() {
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
        let track = HOME_MUSIC.ok_or_else(|| anyhow::anyhow!("no music built in"))?;
        let music = Music::new(glib::Bytes::from_static(track), volume())?;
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

/// The music's volume as set in "Sons".
fn volume() -> f64 {
    MUSIC_VOLUME * crate::settings::gain(crate::settings::sound().music)
}
