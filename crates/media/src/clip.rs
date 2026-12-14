//! Videos sent in the chat, played back in the app straight from memory:
//! `playbin` reads them through an `appsrc` in random-access mode (it asks
//! for any part, so seeking works), and nothing is written to disk.
//!
//! ```text
//! appsrc (the file's bytes) → playbin ─→ video sink (the caller's)
//!                                      └→ pulsesink (harmony.stream=clip)
//! ```
//!
//! The sound is marked `harmony.stream`, like the voices, so it never ends
//! up in a transmission. It goes through `pulsesink` (PipeWire's Pulse
//! server), not `pipewiresink`: a clip sits paused for long, and a paused
//! `pipewiresink` stalls the PipeWire loop every `pipewiresink` of the
//! process shares, voices and interface sounds included.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use gst::glib;
use gst::prelude::*;
use gstreamer as gst;

use crate::MediaError;
use crate::util::{make, make_with};

/// Bytes handed to `appsrc` when it does not say how many it wants.
const BLOCK: usize = 64 * 1024;

/// ISO base media brands of pictures and sound only: not videos.
const NOT_VIDEO_BRANDS: [&[u8; 4]; 8] = [
    b"avif", b"avis", b"heic", b"heix", b"mif1", b"msf1", b"M4A ", b"M4B ",
];

/// Whether `bytes` look like a video Harmony plays: MP4/MOV (ISO base media)
/// or WebM/Matroska, told by their first bytes.
pub fn is_video(bytes: &[u8]) -> bool {
    if bytes.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
        return true;
    }
    match (bytes.get(4..8), bytes.get(8..12)) {
        (Some(b"ftyp"), Some(brand)) => !NOT_VIDEO_BRANDS.iter().any(|b| &b[..] == brand),
        _ => false,
    }
}

/// One video, ready to play (paused on its first frame once prerolled).
pub struct Clip {
    playbin: gst::Element,
}

impl Clip {
    /// Plays `data` with the video on `video_sink`. Starts paused: the first
    /// frame shows once it is decoded. Watch [`Clip::bus`] for the end and
    /// for errors (e.g. a missing decoder).
    pub fn new(data: glib::Bytes, video_sink: &gst::Element) -> Result<Self, MediaError> {
        let playbin = make_with("playbin", &[("uri", "appsrc://")])?;
        // No subtitles, no visualisations.
        playbin.set_property_from_str("flags", "video+audio+soft-volume");
        playbin.set_property("video-sink", video_sink);
        playbin.set_property("audio-sink", &audio_sink("harmony-clip", "clip")?);
        let data = Arc::new(data);
        playbin.connect("source-setup", false, move |values| {
            let source = values.get(1)?.get::<gst::Element>().ok()?;
            feed(&source, data.clone());
            None
        });
        playbin.set_state(gst::State::Paused)?;
        Ok(Self { playbin })
    }

    pub fn bus(&self) -> Option<gst::Bus> {
        self.playbin.bus()
    }

    pub fn play(&self) {
        let _ = self.playbin.set_state(gst::State::Playing);
    }

    pub fn pause(&self) {
        let _ = self.playbin.set_state(gst::State::Paused);
    }

    pub fn seek(&self, to: Duration) {
        let to = gst::ClockTime::from_nseconds(u64::try_from(to.as_nanos()).unwrap_or(u64::MAX));
        if let Err(err) = self
            .playbin
            .seek_simple(gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT, to)
        {
            tracing::debug!("clip seek refused: {err}");
        }
    }

    pub fn position(&self) -> Option<Duration> {
        self.playbin
            .query_position::<gst::ClockTime>()
            .map(|t| Duration::from_nanos(t.nseconds()))
    }

    pub fn duration(&self) -> Option<Duration> {
        self.playbin
            .query_duration::<gst::ClockTime>()
            .map(|t| Duration::from_nanos(t.nseconds()))
    }

    pub fn set_muted(&self, muted: bool) {
        self.playbin.set_property("mute", muted);
    }

    /// 0.0 to 1.0, linear.
    pub fn set_volume(&self, volume: f64) {
        self.playbin.set_property("volume", volume.clamp(0.0, 1.0));
    }
}

impl Drop for Clip {
    fn drop(&mut self) {
        let _ = self.playbin.set_state(gst::State::Null);
    }
}

/// Where a clip's (or the music's) sound goes, as `media.name`, marked
/// `harmony.stream=stream`; without `pulsesink`, nowhere (a video still
/// plays).
pub(crate) fn audio_sink(name: &str, stream: &str) -> Result<gst::Element, MediaError> {
    match make("pulsesink") {
        Ok(sink) => {
            sink.set_property_from_str(
                "stream-properties",
                &format!(
                    "props,media.name={name},application.name=Harmony,harmony.stream={stream}"
                ),
            );
            Ok(sink)
        }
        Err(_) => {
            tracing::warn!("no pulsesink: {name} plays without sound");
            make_with("fakesink", &[("sync", "true")])
        }
    }
}

/// Serves `data` to `playbin`'s `appsrc`, any part it asks for.
pub(crate) fn feed(source: &gst::Element, data: Arc<glib::Bytes>) {
    source.set_property_from_str("stream-type", "random-access");
    source.set_property_from_str("format", "bytes");
    source.set_property("size", i64::try_from(data.len()).unwrap_or(i64::MAX));
    let offset = Arc::new(Mutex::new(0usize));
    let at = offset.clone();
    source.connect("seek-data", false, move |values| {
        let to = values.get(1)?.get::<u64>().ok()?;
        let ok = usize::try_from(to).is_ok_and(|to| {
            at.lock().is_ok_and(|mut at| {
                *at = to;
                true
            })
        });
        Some(ok.to_value())
    });
    source.connect("need-data", false, move |values| {
        let source = values.first()?.get::<gst::Element>().ok()?;
        let wanted = values.get(1)?.get::<u32>().ok()?;
        let mut at = offset.lock().ok()?;
        if *at >= data.len() {
            let _ = source.emit_by_name::<gst::FlowReturn>("end-of-stream", &[]);
            return None;
        }
        // Exactly what was asked for: in random-access mode a shorter buffer
        // reads as the end of the file (a 1080p key frame is well over 64 KB).
        let size = match wanted {
            0 | u32::MAX => BLOCK,
            n => usize::try_from(n).unwrap_or(BLOCK),
        };
        let end = (*at + size).min(data.len());
        let mut buffer = gst::Buffer::from_mut_slice(data[*at..end].to_vec());
        if let Some(buffer) = buffer.get_mut() {
            buffer.set_offset(*at as u64);
        }
        *at = end;
        drop(at);
        let _ = source.emit_by_name::<gst::FlowReturn>("push-buffer", &[&buffer]);
        None
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_videos_by_their_first_bytes() {
        assert!(is_video(b"\0\0\0\x20ftypisom\0\0\x02\0"));
        assert!(is_video(b"\0\0\0\x14ftypqt  \0\0\0\0"));
        assert!(is_video(&[0x1a, 0x45, 0xdf, 0xa3, 0x9f]));
        assert!(!is_video(b"\0\0\0\x1cftypavif\0\0\0\0"));
        assert!(!is_video(b"\0\0\0\x1cftypM4A \0\0\0\0"));
        assert!(!is_video(b"\x89PNG\r\n\x1a\n"));
        assert!(!is_video(b"\0\0\0\x20ftyp"));
    }
}
