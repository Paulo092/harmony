//! Watching someone's transmission: a pipeline with one `webrtcbin`
//! answering the sharer's offer (a connection of its own, apart from the
//! mesh). Only H.264 video and Opus audio are decoded (fixed chains, no
//! `decodebin`); any other incoming stream is discarded.
//!
//! Video goes to `autovideosink` unless the caller supplies a sink (the
//! desktop app passes `gtk4paintablesink`).

use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use gst::prelude::*;
use gst_webrtc::WebRTCSDPType;
use gstreamer as gst;
use gstreamer_webrtc as gst_webrtc;
use harmony_protocol::client::SignalingSender;
use harmony_protocol::{PeerId, ServerMessage};

use crate::ice::WebrtcIce;
use crate::peer::Route;
use crate::rate::{TWCC_URI, twcc_caps_field};
use crate::util::{make, make_with};
use crate::{MediaError, PeerEvents, peer};

const TRANSMISSION_VOLUME: &str = "transmission-volume";

/// `webrtcbin` jitter buffer: room for a lost video packet to be asked for
/// again (NACK) and arrive before its frame is due.
pub const DEFAULT_LATENCY_MS: u32 = 150;

pub struct ReceiverConfig {
    /// `webrtcbin` jitter buffer, about 150 ms.
    pub latency_ms: u32,
    /// Where decoded video goes; `None` opens an `autovideosink` window.
    pub video_sink: Option<gst::Element>,
    /// The transmission's audio, 0.0–2.0.
    pub volume: f64,
}

impl Default for ReceiverConfig {
    fn default() -> Self {
        Self {
            latency_ms: DEFAULT_LATENCY_MS,
            video_sink: None,
            volume: 1.0,
        }
    }
}

pub struct Receiver {
    pipeline: gst::Pipeline,
    webrtc: gst::Element,
    sharer: PeerId,
    signaling: SignalingSender,
    /// The caller's video sink, handed back by [`Receiver::stop`].
    video_sink: Option<gst::Element>,
    /// The sharer's offer has TWCC (from 1.2): only then does our answer.
    twcc_offered: Arc<AtomicBool>,
}

impl Receiver {
    /// Gets ready for `sharer`'s offer (it comes after we send `watch`).
    pub fn new(
        sharer: PeerId,
        ice: &WebrtcIce,
        config: &ReceiverConfig,
        signaling: SignalingSender,
        events: PeerEvents,
    ) -> Result<Self, MediaError> {
        let pipeline = gst::Pipeline::with_name(&format!("harmony-watch-{sharer}"));
        // The transmission's `pipewiresink` would otherwise become the clock,
        // and it only advances while sound plays.
        pipeline.use_clock(Some(&gst::SystemClock::obtain()));
        let twcc_offered = Arc::new(AtomicBool::new(false));
        let webrtc = make_webrtcbin(config.latency_ms, ice, twcc_offered.clone())?;
        pipeline.add(&webrtc)?;
        let route = Route {
            peer: sharer,
            stream: Some(sharer),
        };
        peer::connect_ice(&webrtc, route, signaling.clone(), events);

        let weak = pipeline.downgrade();
        // Taken by the first video stream; later ones fall back to autovideosink.
        let video_sink = Mutex::new(config.video_sink.clone());
        let volume = config.volume;
        webrtc.connect_pad_added(move |_, pad| {
            let Some(pipeline) = weak.upgrade() else {
                return;
            };
            if let Err(err) = decode_stream(&pipeline, pad, &video_sink, volume) {
                tracing::error!("cannot play incoming stream: {err}");
            }
        });

        Ok(Self {
            pipeline,
            webrtc,
            sharer,
            signaling,
            video_sink: config.video_sink.clone(),
            twcc_offered,
        })
    }

    pub fn pipeline(&self) -> &gst::Pipeline {
        &self.pipeline
    }

    pub fn start(&self) -> Result<(), MediaError> {
        self.pipeline.set_state(gst::State::Playing)?;
        Ok(())
    }

    /// Stops the pipeline and takes the caller's video sink out of it, so
    /// the same sink (and the window showing it) can serve a new receiver.
    pub fn stop(&self) {
        let _ = self.pipeline.set_state(gst::State::Null);
        if let Some(sink) = &self.video_sink {
            let ours = sink
                .parent()
                .is_some_and(|parent| &parent == self.pipeline.upcast_ref::<gst::Object>());
            // Removing also unlinks it from the decoder chain.
            if ours && let Err(err) = self.pipeline.remove(sink) {
                tracing::warn!("cannot take the video sink back: {err}");
            }
        }
    }

    /// The transmission's audio volume, 0.0–2.0.
    pub fn set_volume(&self, volume: f64) {
        if let Some(element) = self.pipeline.by_name(TRANSMISSION_VOLUME) {
            element.set_property("volume", volume.clamp(0.0, 2.0));
        }
    }

    /// Answers the sharer's offer and applies its candidates (the ones for
    /// this transmission's connection).
    pub fn handle(&mut self, msg: &ServerMessage) -> Result<(), MediaError> {
        let ours = Some(self.sharer);
        match msg {
            ServerMessage::Offer { from, sdp, stream }
                if *from == self.sharer && *stream == ours =>
            {
                // Read while the offer is applied (`on-new-transceiver`).
                self.twcc_offered
                    .store(sdp.contains(TWCC_URI), Ordering::Relaxed);
                peer::set_remote_and_wait(&self.webrtc, WebRTCSDPType::Offer, sdp)?;
                peer::create_description(
                    &self.webrtc,
                    WebRTCSDPType::Answer,
                    Route {
                        peer: self.sharer,
                        stream: ours,
                    },
                    self.signaling.clone(),
                );
                Ok(())
            }
            ServerMessage::Candidate {
                from,
                candidate,
                sdp_m_line_index,
                stream,
                ..
            } if *from == self.sharer && *stream == ours => {
                peer::add_candidate(&self.webrtc, *sdp_m_line_index, candidate);
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.stop();
    }
}

fn make_webrtcbin(
    latency_ms: u32,
    ice: &WebrtcIce,
    twcc_offered: Arc<AtomicBool>,
) -> Result<gst::Element, MediaError> {
    let webrtc = make_with(
        "webrtcbin",
        &[
            ("bundle-policy", "max-bundle"),
            ("latency", &latency_ms.to_string()),
        ],
    )?;
    ice.apply(&webrtc);
    // Ask for lost packets again (NACK, retransmitted over RTX) on whatever
    // the sharer offers; it only happens where the offer allows it (video).
    // And take TWCC when offered, so the sharer can measure our network
    // (`rate`): `webrtcbin` only answers the header extensions its codec
    // preferences list. An offer without it (Harmony up to 1.1) gets no
    // preferences: an answer may not add an extension.
    let preferences = gst::Caps::from_str(&format!(
        "application/x-rtp,media=video,encoding-name=H264,clock-rate=90000{twcc};\
         application/x-rtp,media=audio,encoding-name=OPUS,clock-rate=48000{twcc}",
        twcc = twcc_caps_field()
    ))
    .ok();
    webrtc.connect("on-new-transceiver", false, move |args| {
        if let Some(Ok(transceiver)) = args
            .get(1)
            .map(|v| v.get::<gst_webrtc::WebRTCRTPTransceiver>())
        {
            transceiver.set_property("do-nack", true);
            if let Some(preferences) = preferences
                .as_ref()
                .filter(|_| twcc_offered.load(Ordering::Relaxed))
            {
                transceiver.set_property("codec-preferences", preferences);
            }
        }
        None
    });
    Ok(webrtc)
}

/// Video decoders in order of preference, as for the encoder.
const H264_DECODERS: [&str; 3] = ["vah264dec", "nvh264dec", "avdec_h264"];

/// The only incoming streams a watcher decodes. Anything else the sharer
/// negotiates is discarded, so a hostile peer cannot reach a decoder for
/// another format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Incoming {
    H264,
    Opus,
}

impl Incoming {
    fn classify(caps: &gst::CapsRef) -> Option<Self> {
        let s = caps.structure(0)?;
        if s.name() != "application/x-rtp" {
            return None;
        }
        let media = s.get::<&str>("media").ok()?;
        let encoding = s.get::<&str>("encoding-name").ok()?;
        match (media, encoding.to_ascii_uppercase().as_str()) {
            ("video", "H264") => Some(Self::H264),
            ("audio", "OPUS") => Some(Self::Opus),
            _ => None,
        }
    }
}

fn decode_stream(
    pipeline: &gst::Pipeline,
    pad: &gst::Pad,
    video_sink: &Mutex<Option<gst::Element>>,
    volume: f64,
) -> Result<(), MediaError> {
    if pad.direction() != gst::PadDirection::Src {
        return Ok(());
    }
    let caps = pad.current_caps().unwrap_or_else(|| pad.query_caps(None));
    let chain = match Incoming::classify(&caps) {
        Some(Incoming::H264) => {
            tracing::info!("playing incoming H.264 video");
            let sink = match video_sink.lock().ok().and_then(|mut s| s.take()) {
                Some(sink) => sink,
                None => make("autovideosink")?,
            };
            vec![
                // After a loss that retransmission could not fill: ask the
                // sharer for a key frame at once (RTCP PLI) and hold the last
                // good picture until it comes, instead of drawing over it
                // with pieces of older frames.
                make_with(
                    "rtph264depay",
                    &[("request-keyframe", "true"), ("wait-for-keyframe", "true")],
                )?,
                make("h264parse")?,
                make_h264_decoder()?,
                make("queue")?,
                make("videoconvert")?,
                sink,
            ]
        }
        Some(Incoming::Opus) => {
            tracing::info!("playing incoming Opus audio");
            vec![
                make("rtpopusdepay")?,
                make("opusdec")?,
                make("queue")?,
                make("audioconvert")?,
                make("audioresample")?,
                {
                    let element = make("volume")?;
                    element.set_property("name", TRANSMISSION_VOLUME);
                    element.set_property("volume", volume.clamp(0.0, 2.0));
                    element
                },
                // `harmony.stream` keeps this sound out of any transmission
                // (audio-patchbay's OWN_STREAM_KEY), even from another
                // Harmony process on the same machine.
                make_with(
                    "pipewiresink",
                    &[(
                        "stream-properties",
                        "props,media.name=harmony-transmission,harmony.stream=transmission",
                    )],
                )?,
            ]
        }
        None => {
            tracing::warn!(%caps, "discarding incoming stream with an unsupported format");
            vec![make_with(
                "fakesink",
                &[("sync", "false"), ("async", "false")],
            )?]
        }
    };
    pipeline.add_many(&chain)?;
    gst::Element::link_many(&chain)?;
    for element in &chain {
        element.sync_state_with_parent()?;
    }
    let sink = chain
        .first()
        .and_then(|e| e.static_pad("sink"))
        .ok_or_else(|| gst::glib::bool_error!("first element has no sink pad"))?;
    pad.link(&sink)?;
    Ok(())
}

/// Loads the video decoder's plugin now, from the calling thread. Loading
/// it the first time from a streaming thread (when a transmission arrives)
/// crashed the NVIDIA plugin (`nvcodec`, CUDA initialisation) in a process
/// already running other pipelines.
pub(crate) fn preload_decoder() {
    let loaded = H264_DECODERS
        .into_iter()
        .find_map(gst::ElementFactory::find)
        .map(|factory| factory.load());
    match loaded {
        Some(Ok(factory)) => tracing::debug!(decoder = %factory.name(), "decoder plugin loaded"),
        Some(Err(err)) => tracing::warn!("cannot load the video decoder: {err}"),
        None => tracing::warn!("no H.264 decoder installed"),
    }
}

fn make_h264_decoder() -> Result<gst::Element, MediaError> {
    let factory = H264_DECODERS
        .into_iter()
        .find(|name| gst::ElementFactory::find(name).is_some())
        .ok_or(MediaError::NoH264Decoder)?;
    tracing::info!(decoder = factory, "video decoder");
    make(factory)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn classify(caps: &str) -> Option<Incoming> {
        gst::init().expect("gst init");
        let caps: gst::Caps = caps.parse().expect("caps");
        Incoming::classify(&caps)
    }

    #[test]
    fn accepts_only_h264_and_opus() {
        assert_eq!(
            classify("application/x-rtp,media=video,encoding-name=H264,payload=96"),
            Some(Incoming::H264)
        );
        assert_eq!(
            classify("application/x-rtp,media=audio,encoding-name=OPUS,payload=111"),
            Some(Incoming::Opus)
        );
        assert_eq!(
            classify("application/x-rtp,media=video,encoding-name=JPEG2000,payload=98"),
            None
        );
        assert_eq!(
            classify("application/x-rtp,media=video,encoding-name=OPUS,payload=111"),
            None
        );
        assert_eq!(classify("video/x-raw"), None);
    }
}
