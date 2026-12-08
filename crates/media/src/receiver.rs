//! Viewer pipeline: `webrtcbin` answering the host's offer. Only H.264 video
//! and Opus audio are decoded (fixed chains, no `decodebin`); any other
//! incoming stream is discarded.
//!
//! Video goes to `autovideosink` unless the caller supplies a sink (the
//! desktop app passes `gtk4paintablesink`).

use std::sync::Mutex;

use gst::prelude::*;
use gst_webrtc::WebRTCSDPType;
use gstreamer as gst;
use gstreamer_webrtc as gst_webrtc;
use telap2p_protocol::client::SignalingSender;
use telap2p_protocol::{PeerId, ServerMessage};

use crate::ice::WebrtcIce;
use crate::util::{make, make_with};
use crate::{MediaError, PeerEvents, peer};

pub struct ReceiverConfig {
    /// `webrtcbin` jitter buffer, 50–100 ms.
    pub latency_ms: u32,
    /// Where decoded video goes; `None` opens an `autovideosink` window.
    pub video_sink: Option<gst::Element>,
}

impl Default for ReceiverConfig {
    fn default() -> Self {
        Self {
            latency_ms: 75,
            video_sink: None,
        }
    }
}

pub struct Receiver {
    pipeline: gst::Pipeline,
    webrtc: gst::Element,
    host: PeerId,
    signaling: SignalingSender,
}

impl Receiver {
    pub fn new(
        host: PeerId,
        ice: &WebrtcIce,
        config: &ReceiverConfig,
        signaling: SignalingSender,
        events: PeerEvents,
    ) -> Result<Self, MediaError> {
        let pipeline = gst::Pipeline::with_name("telap2p-recv");
        let webrtc = make_with(
            "webrtcbin",
            &[
                ("bundle-policy", "max-bundle"),
                ("latency", &config.latency_ms.to_string()),
            ],
        )?;
        ice.apply(&webrtc);
        pipeline.add(&webrtc)?;
        peer::connect_ice(&webrtc, host, signaling.clone(), events);

        let weak = pipeline.downgrade();
        // Taken by the first video stream; later ones fall back to autovideosink.
        let video_sink = Mutex::new(config.video_sink.clone());
        webrtc.connect_pad_added(move |_, pad| {
            let Some(pipeline) = weak.upgrade() else {
                return;
            };
            if let Err(err) = decode_stream(&pipeline, pad, &video_sink) {
                tracing::error!("cannot play incoming stream: {err}");
            }
        });

        Ok(Self {
            pipeline,
            webrtc,
            host,
            signaling,
        })
    }

    pub fn pipeline(&self) -> &gst::Pipeline {
        &self.pipeline
    }

    pub fn start(&self) -> Result<(), MediaError> {
        self.pipeline.set_state(gst::State::Playing)?;
        Ok(())
    }

    pub fn stop(&self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }

    /// Answers the host's offer and applies its candidates. Messages from
    /// other peers (voice mesh, v0.3) are ignored for now.
    pub fn handle(&mut self, msg: &ServerMessage) -> Result<(), MediaError> {
        match msg {
            ServerMessage::Offer { from, sdp } if *from == self.host => {
                peer::set_remote(&self.webrtc, WebRTCSDPType::Offer, sdp)?;
                peer::create_description(
                    &self.webrtc,
                    WebRTCSDPType::Answer,
                    self.host,
                    self.signaling.clone(),
                );
                Ok(())
            }
            ServerMessage::Candidate {
                from,
                candidate,
                sdp_m_line_index,
                ..
            } if *from == self.host => {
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

/// Video decoders in order of preference, as for the encoder.
const H264_DECODERS: [&str; 3] = ["vah264dec", "nvh264dec", "avdec_h264"];

/// The only incoming streams the viewer decodes. Anything else the host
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
                make("rtph264depay")?,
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
                // `telap2p.stream` keeps this sound out of any transmission
                // (audio-patchbay's OWN_STREAM_KEY), even from another
                // TelaP2P process on the same machine.
                make_with(
                    "pipewiresink",
                    &[(
                        "stream-properties",
                        "props,media.name=telap2p-transmission,telap2p.stream=transmission",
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
