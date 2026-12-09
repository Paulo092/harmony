//! H.264 encoder selection: `vah264enc` → `nvcudah264enc` → `nvh264enc` →
//! `x264enc`, all set for low latency, constant bitrate, GOP of 2 s and no
//! B-frames.
//!
//! Two NVIDIA elements because GStreamer changed them: up to 1.24 (Ubuntu
//! 24.04, the AppImage) `nvh264enc` only has the legacy presets, which
//! current drivers reject ("Selected preset not supported"), and the modern
//! encoder is `nvcudah264enc`; newer GStreamer (1.28 on Arch) has only
//! `nvh264enc`, with the modern presets. The trial encode picks the one that
//! works.

use std::time::Duration;

use gst::prelude::*;
use gstreamer as gst;

use crate::MediaError;
use crate::util::{capsfilter, make, make_with};

/// How long a trial encode may take (hardware encoders open the device).
const TRIAL_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum H264Encoder {
    Va,
    /// `nvcudah264enc` (GStreamer up to 1.24).
    NvidiaCuda,
    Nvidia,
    X264,
}

impl H264Encoder {
    const ORDER: [Self; 4] = [Self::Va, Self::NvidiaCuda, Self::Nvidia, Self::X264];

    /// First encoder that really encodes here, with our settings. A plugin
    /// being installed is not enough: the device may be missing, or the
    /// driver may refuse a setting (an older NVIDIA driver rejects the `p1`
    /// preset: "Selected preset not supported"). Blocks for a trial encode
    /// of a few frames per candidate, up to [`TRIAL_TIMEOUT`] each.
    pub fn detect() -> Result<Self, MediaError> {
        Self::ORDER
            .into_iter()
            .filter(|e| gst::ElementFactory::find(e.factory_name()).is_some())
            .find(|e| match e.trial() {
                Ok(()) => true,
                Err(reason) => {
                    tracing::warn!(encoder = e.factory_name(), "encoder unusable: {reason}");
                    false
                }
            })
            .ok_or(MediaError::NoH264Encoder)
    }

    /// Encodes a few small test frames with the real settings.
    fn trial(self) -> Result<(), String> {
        let pipeline = gst::Pipeline::with_name(&format!("trial-{}", self.factory_name()));
        let elements = [
            make_with("videotestsrc", &[("num-buffers", "10")]).map_err(|e| e.to_string())?,
            capsfilter("video/x-raw,width=640,height=360,framerate=30/1")
                .map_err(|e| e.to_string())?,
            make("videoconvert").map_err(|e| e.to_string())?,
            self.make(2000, 30).map_err(|e| e.to_string())?,
            make("fakesink").map_err(|e| e.to_string())?,
        ];
        pipeline.add_many(&elements).map_err(|e| e.to_string())?;
        gst::Element::link_many(&elements).map_err(|e| e.to_string())?;
        let Some(bus) = pipeline.bus() else {
            return Err("no bus".into());
        };
        let result = match pipeline.set_state(gst::State::Playing) {
            Err(err) => Err(err.to_string()),
            Ok(_) => match bus.timed_pop_filtered(
                gst::ClockTime::from_mseconds(TRIAL_TIMEOUT.as_millis() as u64),
                &[gst::MessageType::Eos, gst::MessageType::Error],
            ) {
                Some(msg) => match msg.view() {
                    gst::MessageView::Error(err) => Err(err.error().to_string()
                        + &err.debug().map(|d| format!(" ({d})")).unwrap_or_default()),
                    _ => Ok(()),
                },
                None => Err("no output in time".into()),
            },
        };
        let _ = pipeline.set_state(gst::State::Null);
        result
    }

    pub fn from_factory_name(name: &str) -> Option<Self> {
        Self::ORDER.into_iter().find(|e| e.factory_name() == name)
    }

    pub fn factory_name(self) -> &'static str {
        match self {
            Self::Va => "vah264enc",
            Self::NvidiaCuda => "nvcudah264enc",
            Self::Nvidia => "nvh264enc",
            Self::X264 => "x264enc",
        }
    }

    pub fn make(self, bitrate_kbps: u32, fps: u32) -> Result<gst::Element, MediaError> {
        let bitrate = bitrate_kbps.to_string();
        let gop = (fps * 2).to_string();
        let props: &[(&str, &str)] = match self {
            Self::Va => &[
                ("rate-control", "cbr"),
                ("bitrate", &bitrate),
                ("key-int-max", &gop),
                ("b-frames", "0"),
                ("target-usage", "7"),
            ],
            // Same settings, older property names.
            Self::NvidiaCuda => &[
                ("preset", "p1"),
                ("tune", "ultra-low-latency"),
                ("rate-control", "cbr"),
                ("bitrate", &bitrate),
                ("gop-size", &gop),
                ("b-frames", "0"),
                ("zero-reorder-delay", "true"),
            ],
            Self::Nvidia => &[
                ("preset", "p1"),
                ("tune", "ultra-low-latency"),
                ("rc-mode", "cbr"),
                ("bitrate", &bitrate),
                ("gop-size", &gop),
                ("bframes", "0"),
                ("zerolatency", "true"),
            ],
            Self::X264 => &[
                ("tune", "zerolatency"),
                ("speed-preset", "veryfast"),
                ("bitrate", &bitrate),
                ("key-int-max", &gop),
                ("bframes", "0"),
            ],
        };
        make_with(self.factory_name(), props)
    }
}
