//! The video rate follows the network. Per watcher, `rtpgccbwe` (Google
//! Congestion Control, from gst-plugins-rs, linked into the app) estimates
//! what their connection carries, from the transport-wide congestion
//! control feedback (TWCC) the watcher sends back; the shared encoder
//! follows the lowest estimate, between [`MIN_VIDEO_KBPS`] and the rate
//! the transmission was started with.
//!
//! Nothing new in the protocol: TWCC is negotiated in the SDP. A watcher
//! that sends no feedback (no TWCC in its answer) never lowers the rate,
//! as before.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use gst::prelude::*;
use gstreamer as gst;
use harmony_protocol::PeerId;

/// The RTP header extension TWCC numbers packets with.
pub(crate) const TWCC_URI: &str =
    "http://www.ietf.org/id/draft-holmer-rmcat-transport-wide-cc-extensions-01";
/// Its id in our SDP: the same for audio and video (one bundled transport).
pub(crate) const TWCC_ID: u32 = 1;

/// Lowest video rate: below it a screen is unreadable anyway.
pub const MIN_VIDEO_KBPS: u32 = 500;
/// What the estimate must leave for the transmission's audio (Opus at
/// 128 kbit/s, with headers).
const AUDIO_KBPS: u32 = 150;
/// Share of the rest for the encoder: room for headers and resent packets
/// (RTX).
const VIDEO_SHARE: f64 = 0.9;
/// Smaller changes do not reconfigure the encoder.
const MIN_CHANGE: f64 = 0.08;

/// Caps fields that make a payloader number its packets for TWCC (its
/// `auto-header-extension`) and `webrtcbin` offer the extension.
pub(crate) fn twcc_caps_field() -> String {
    format!(",extmap-{TWCC_ID}=(string)\"{TWCC_URI}\"")
}

/// Sets the shared video encoder's rate from the watchers' estimates.
#[derive(Clone)]
pub(crate) struct RateControl {
    state: Arc<Mutex<State>>,
}

struct State {
    encoder: gst::Element,
    /// The rate the transmission started with: never above it.
    max_kbps: u32,
    /// The encoder takes a new rate while running.
    adjustable: bool,
    /// Per watcher, what the connection carries (kbit/s, everything).
    estimates: HashMap<PeerId, u32>,
    current_kbps: u32,
}

impl RateControl {
    pub(crate) fn new(encoder: &gst::Element, max_kbps: u32) -> Self {
        let adjustable = encoder.find_property("bitrate").is_some_and(|p| {
            p.value_type() == u32::static_type()
                && p.flags().contains(gst::PARAM_FLAG_MUTABLE_PLAYING)
        });
        if !adjustable {
            tracing::warn!(
                encoder = %encoder.name(),
                "the encoder cannot change its rate while running: fixed video rate"
            );
        }
        Self {
            state: Arc::new(Mutex::new(State {
                encoder: encoder.clone(),
                max_kbps,
                adjustable,
                estimates: HashMap::new(),
                current_kbps: max_kbps,
            })),
        }
    }

    /// The congestion controller for `peer`'s connection, for
    /// `webrtcbin`'s `request-aux-sender`. `None` without `rtpgccbwe` (or
    /// with an encoder that cannot follow it).
    pub(crate) fn estimator(&self, peer: PeerId) -> Option<gst::Element> {
        let max_kbps = {
            let state = self.state.lock().ok()?;
            if !state.adjustable {
                return None;
            }
            state.max_kbps
        };
        let total = |video: u32| (f64::from(video) / VIDEO_SHARE) as u32 + AUDIO_KBPS;
        let estimator = gst::ElementFactory::make("rtpgccbwe")
            .name(format!("rate-{peer}"))
            .property("min-bitrate", total(MIN_VIDEO_KBPS) * 1000)
            .property("max-bitrate", total(max_kbps) * 1000)
            // Starts where a fixed rate was: lowers it when the network
            // cannot keep up.
            .property("estimated-bitrate", total(max_kbps) * 1000)
            .property_from_str("estimator", "linear-regression")
            .build();
        let estimator = match estimator {
            Ok(estimator) => estimator,
            Err(err) => {
                tracing::warn!("no congestion control, fixed video rate: {err}");
                return None;
            }
        };
        tracing::debug!(peer = %peer, "congestion control on");
        let this = self.clone();
        estimator.connect_notify(Some("estimated-bitrate"), move |estimator, _| {
            let bps = estimator.property::<u32>("estimated-bitrate");
            this.estimate(peer, bps / 1000);
        });
        Some(estimator)
    }

    /// `peer` stopped watching: their connection no longer holds the rate.
    pub(crate) fn forget(&self, peer: PeerId) {
        if let Ok(mut state) = self.state.lock()
            && state.estimates.remove(&peer).is_some()
        {
            state.apply();
        }
    }

    fn estimate(&self, peer: PeerId, kbps: u32) {
        if let Ok(mut state) = self.state.lock() {
            tracing::debug!(peer = %peer, kbps, "network estimate");
            state.estimates.insert(peer, kbps);
            state.apply();
        }
    }
}

impl State {
    fn apply(&mut self) {
        let target = video_rate(self.estimates.values().copied().min(), self.max_kbps);
        let change = (f64::from(target) - f64::from(self.current_kbps)).abs()
            / f64::from(self.current_kbps.max(1));
        // Back to the top exactly, however small the step.
        if change < MIN_CHANGE && target != self.max_kbps {
            return;
        }
        if target == self.current_kbps {
            return;
        }
        tracing::info!(
            from = self.current_kbps,
            to = target,
            "video rate follows the network (kbit/s)"
        );
        self.encoder.set_property("bitrate", target);
        self.current_kbps = target;
    }
}

/// The encoder's rate for the lowest watcher's estimate (`None`: nobody
/// measured yet).
fn video_rate(lowest_kbps: Option<u32>, max_kbps: u32) -> u32 {
    let Some(lowest) = lowest_kbps else {
        return max_kbps;
    };
    let video = (f64::from(lowest.saturating_sub(AUDIO_KBPS)) * VIDEO_SHARE) as u32;
    video.clamp(MIN_VIDEO_KBPS.min(max_kbps), max_kbps)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rate_follows_the_lowest_estimate_within_bounds() {
        assert_eq!(video_rate(None, 4000), 4000);
        // Plenty of room: the configured rate.
        assert_eq!(video_rate(Some(20_000), 4000), 4000);
        // 2 Mbit/s: minus audio, minus headroom.
        assert_eq!(video_rate(Some(2000), 4000), 1665);
        // A very weak link still gets a picture.
        assert_eq!(video_rate(Some(300), 4000), MIN_VIDEO_KBPS);
        assert_eq!(video_rate(Some(0), 4000), MIN_VIDEO_KBPS);
    }

    #[test]
    fn twcc_goes_in_the_caps() {
        assert_eq!(
            twcc_caps_field(),
            ",extmap-1=(string)\"http://www.ietf.org/id/draft-holmer-rmcat-transport-wide-cc-extensions-01\""
        );
    }
}
