//! H.264 encoder selection: `vah264enc` → `nvh264enc` → `x264enc`, all set
//! for low latency, constant bitrate, GOP of 2 s and no B-frames.

use gstreamer as gst;

use crate::MediaError;
use crate::util::make_with;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum H264Encoder {
    Va,
    Nvidia,
    X264,
}

impl H264Encoder {
    const ORDER: [Self; 3] = [Self::Va, Self::Nvidia, Self::X264];

    /// First encoder whose plugin is installed. Note that a present factory
    /// does not guarantee a working device; `make` surfaces that at runtime.
    pub fn detect() -> Result<Self, MediaError> {
        Self::ORDER
            .into_iter()
            .find(|e| gst::ElementFactory::find(e.factory_name()).is_some())
            .ok_or(MediaError::NoH264Encoder)
    }

    pub fn from_factory_name(name: &str) -> Option<Self> {
        Self::ORDER.into_iter().find(|e| e.factory_name() == name)
    }

    pub fn factory_name(self) -> &'static str {
        match self {
            Self::Va => "vah264enc",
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
