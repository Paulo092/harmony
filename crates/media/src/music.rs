//! Background music: one track played over and over, from memory.
//!
//! ```text
//! appsrc (the track's bytes) → playbin → pulsesink (harmony.stream=music)
//! ```
//!
//! Read like the chat's videos ([`crate::clip`]). Just before the track
//! ends, `playbin` is handed the same track again ("about-to-finish"), and
//! plays it on with no gap. Through `pulsesink`, not `pipewiresink`, for the
//! same reason as the videos: it sits paused for long. Marked
//! `harmony.stream`, so it never ends up in a transmission.

use std::sync::Arc;

use gst::glib;
use gst::prelude::*;
use gstreamer as gst;

use crate::MediaError;
use crate::clip::{audio_sink, feed};
use crate::util::make_with;

/// A track that loops; starts paused, see [`Music::play`].
pub struct Music {
    playbin: gst::Element,
}

impl Music {
    /// `data`: a whole file `playbin` can play (Opus in WebM, for one).
    /// `volume`: 0.0 to 1.0. Watch [`Music::bus`] for errors (a missing
    /// decoder, no sound server).
    pub fn new(data: glib::Bytes, volume: f64) -> Result<Self, MediaError> {
        let playbin = make_with("playbin", &[("uri", "appsrc://")])?;
        playbin.set_property_from_str("flags", "audio+soft-volume");
        playbin.set_property("volume", volume.clamp(0.0, 1.0));
        playbin.set_property("audio-sink", &audio_sink("harmony-music", "music")?);
        let data = Arc::new(data);
        playbin.connect("source-setup", false, move |values| {
            let source = values.get(1)?.get::<gst::Element>().ok()?;
            feed(&source, data.clone());
            None
        });
        // Again, with no gap: a new `appsrc://` source, fed from the start.
        playbin.connect("about-to-finish", false, |values| {
            let playbin = values.first()?.get::<gst::Element>().ok()?;
            playbin.set_property("uri", "appsrc://");
            None
        });
        playbin.set_state(gst::State::Paused)?;
        Ok(Self { playbin })
    }

    pub fn bus(&self) -> Option<gst::Bus> {
        self.playbin.bus()
    }

    /// 0.0 to 1.0, linear.
    pub fn set_volume(&self, volume: f64) {
        self.playbin.set_property("volume", volume.clamp(0.0, 1.0));
    }

    pub fn play(&self) {
        let _ = self.playbin.set_state(gst::State::Playing);
    }

    pub fn pause(&self) {
        let _ = self.playbin.set_state(gst::State::Paused);
    }

    /// Back to the start, should the loop ever end (an end of stream on
    /// the bus).
    pub fn rewind(&self) {
        let _ = self.playbin.seek_simple(
            gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT,
            gst::ClockTime::ZERO,
        );
    }
}

impl Drop for Music {
    fn drop(&mut self) {
        let _ = self.playbin.set_state(gst::State::Null);
    }
}
