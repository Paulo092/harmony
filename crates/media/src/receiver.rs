//! Viewer pipeline: `webrtcbin` answering the host's offer. Only H.264 video
//! and Opus audio are decoded (fixed chains, no `decodebin`); any other
//! incoming stream is discarded.
//!
//! Video goes to `autovideosink` unless the caller supplies a sink (the
//! desktop app passes `gtk4paintablesink`).
//!
//! Voice (see [`crate::voice`]): the host's connection carries a voice track
//! both ways, and every other viewer gets a voice-only connection. Whoever
//! was in the room first offers it, so a viewer offers to those who join
//! after it and answers those already there.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use gst::prelude::*;
use gst_webrtc::WebRTCSDPType;
use gstreamer as gst;
use gstreamer_webrtc as gst_webrtc;
use harmony_protocol::client::SignalingSender;
use harmony_protocol::{ChatMessage, PeerId, ServerMessage};
use tokio::sync::mpsc::UnboundedSender;

use crate::chat::{Chat, ChatIncoming};
use crate::ice::WebrtcIce;
use crate::util::{discard, make, make_with, remove_bin};
use crate::voice::{Microphone, Voice, is_voice, voice_mline};
use crate::{MediaError, PeerEvents, peer};

const TRANSMISSION_VOLUME: &str = "transmission-volume";

pub struct ReceiverConfig {
    /// `webrtcbin` jitter buffer, 50–100 ms.
    pub latency_ms: u32,
    /// Where decoded video goes; `None` opens an `autovideosink` window.
    pub video_sink: Option<gst::Element>,
    /// Voice chat with the host and the other viewers.
    pub microphone: Microphone,
}

impl Default for ReceiverConfig {
    fn default() -> Self {
        Self {
            latency_ms: 75,
            video_sink: None,
            microphone: Microphone::None,
        }
    }
}

/// A voice-only connection to another viewer.
struct VoicePeer {
    bin: gst::Bin,
    webrtc: gst::Element,
    tee_pad: Option<gst::Pad>,
}

pub struct Receiver {
    pipeline: gst::Pipeline,
    webrtc: gst::Element,
    host: PeerId,
    latency_ms: u32,
    ice: WebrtcIce,
    signaling: SignalingSender,
    events: PeerEvents,
    voice: Arc<Voice>,
    chat: Arc<Chat>,
    voice_peers: HashMap<PeerId, VoicePeer>,
    /// The caller's video sink, handed back by [`Receiver::stop`].
    video_sink: Option<gst::Element>,
}

impl Receiver {
    pub fn new(
        host: PeerId,
        ice: &WebrtcIce,
        config: &ReceiverConfig,
        signaling: SignalingSender,
        events: PeerEvents,
        chat: UnboundedSender<ChatIncoming>,
    ) -> Result<Self, MediaError> {
        let pipeline = gst::Pipeline::with_name("harmony-recv");
        let webrtc = make_webrtcbin(config.latency_ms, ice)?;
        pipeline.add(&webrtc)?;
        peer::connect_ice(&webrtc, host, signaling.clone(), events.clone());
        // The host offers, and opens the chat channel.
        let chat = Chat::new(chat);
        chat.accept(host, &webrtc);
        let voice = Arc::new(Voice::new(&pipeline, &config.microphone)?);

        let weak = pipeline.downgrade();
        // Taken by the first video stream; later ones fall back to autovideosink.
        let video_sink = Mutex::new(config.video_sink.clone());
        // Weak: the closure lives inside the pipeline, which `Voice` holds.
        let host_voice = Arc::downgrade(&voice);
        webrtc.connect_pad_added(move |_, pad| {
            let Some(pipeline) = weak.upgrade() else {
                return;
            };
            let Some(host_voice) = host_voice.upgrade() else {
                return;
            };
            if let Err(err) = decode_stream(&pipeline, pad, &video_sink, &host_voice, host) {
                tracing::error!("cannot play incoming stream: {err}");
            }
        });

        Ok(Self {
            pipeline,
            webrtc,
            host,
            latency_ms: config.latency_ms,
            ice: ice.clone(),
            signaling,
            events,
            voice,
            chat,
            voice_peers: HashMap::new(),
            video_sink: config.video_sink.clone(),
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

    /// Sends a chat message to everyone connected; returns how many got it.
    pub fn send_chat(&self, message: &ChatMessage) -> usize {
        self.chat.send(message)
    }

    pub fn has_microphone(&self) -> bool {
        self.voice.has_microphone()
    }

    pub fn set_muted(&self, muted: bool) {
        self.voice.set_muted(muted);
    }

    /// Someone's voice volume, 0.0–2.0.
    pub fn set_volume(&self, peer: PeerId, volume: f64) {
        self.voice.set_volume(peer, volume);
    }

    /// The transmission's audio volume, 0.0–2.0.
    pub fn set_transmission_volume(&self, volume: f64) {
        if let Some(element) = self.pipeline.by_name(TRANSMISSION_VOLUME) {
            element.set_property("volume", volume.clamp(0.0, 2.0));
        }
    }

    /// Answers the host's offer, sets up voice with the other viewers and
    /// applies everyone's candidates.
    pub fn handle(&mut self, msg: &ServerMessage) -> Result<(), MediaError> {
        match msg {
            ServerMessage::Offer { from, sdp } if *from == self.host => {
                peer::set_remote_and_wait(&self.webrtc, WebRTCSDPType::Offer, sdp)?;
                if let Some(mline) = voice_mline(sdp) {
                    let container = self.pipeline.upcast_ref::<gst::Bin>();
                    if let Err(err) = self.voice.answer_track(container, &self.webrtc, mline) {
                        tracing::warn!("cannot send voice to the host: {err}");
                    }
                }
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
            } => {
                let webrtc = if *from == self.host {
                    Some(&self.webrtc)
                } else {
                    self.voice_peers.get(from).map(|p| &p.webrtc)
                };
                if let Some(webrtc) = webrtc {
                    peer::add_candidate(webrtc, *sdp_m_line_index, candidate);
                }
                Ok(())
            }
            // A viewer who joined after us: we offer.
            ServerMessage::PeerJoined { peer_id, name } => {
                tracing::info!(peer = %peer_id, name, "voice: viewer joined");
                self.add_voice_peer(*peer_id, true)
            }
            // A viewer who was here before us offers.
            ServerMessage::Offer { from, sdp } => {
                if !self.voice_peers.contains_key(from) {
                    self.add_voice_peer(*from, false)?;
                }
                let Some(voice_peer) = self.voice_peers.get_mut(from) else {
                    return Ok(());
                };
                peer::set_remote_and_wait(&voice_peer.webrtc, WebRTCSDPType::Offer, sdp)?;
                if let Some(mline) = voice_mline(sdp) {
                    match self
                        .voice
                        .answer_track(&voice_peer.bin, &voice_peer.webrtc, mline)
                    {
                        Ok(tee_pad) => voice_peer.tee_pad = tee_pad,
                        Err(err) => tracing::warn!(peer = %from, "cannot send voice: {err}"),
                    }
                }
                peer::create_description(
                    &voice_peer.webrtc,
                    WebRTCSDPType::Answer,
                    *from,
                    self.signaling.clone(),
                );
                Ok(())
            }
            ServerMessage::Answer { from, sdp } => {
                if let Some(voice_peer) = self.voice_peers.get(from) {
                    peer::set_remote(&voice_peer.webrtc, WebRTCSDPType::Answer, sdp)?;
                }
                Ok(())
            }
            ServerMessage::PeerLeft { peer_id, .. } => {
                self.remove_voice_peer(*peer_id);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn add_voice_peer(&mut self, peer_id: PeerId, offer: bool) -> Result<(), MediaError> {
        if peer_id == self.host {
            return Ok(());
        }
        self.remove_voice_peer(peer_id);
        let bin = gst::Bin::with_name(&format!("voice-peer-{peer_id}"));
        let webrtc = make_webrtcbin(self.latency_ms, &self.ice)?;
        bin.add(&webrtc)?;

        let voice = Arc::downgrade(&self.voice);
        let weak_bin = bin.downgrade();
        webrtc.connect_pad_added(move |_, pad| {
            if pad.direction() != gst::PadDirection::Src {
                return;
            }
            let caps = pad.current_caps().unwrap_or_else(|| pad.query_caps(None));
            let result = if is_voice(&caps) {
                match voice.upgrade() {
                    Some(voice) => voice.play(peer_id, pad),
                    None => Ok(()),
                }
            } else {
                tracing::warn!(%caps, "discarding unexpected stream from a viewer");
                match weak_bin.upgrade() {
                    Some(bin) => discard(&bin, pad),
                    None => Ok(()),
                }
            };
            if let Err(err) = result {
                tracing::error!(peer = %peer_id, "cannot play voice: {err}");
            }
        });
        peer::connect_ice(
            &webrtc,
            peer_id,
            self.signaling.clone(),
            self.events.clone(),
        );

        let input = if offer {
            // Listen first: without a microphone, opening the chat channel
            // asks for the offer right away. And open it before the bin
            // starts, so the offer includes it.
            peer::offer_on_negotiation(&webrtc, peer_id, self.signaling.clone());
            self.chat.open(peer_id, &webrtc);
            self.voice.offer_track(&bin, &webrtc)?
        } else {
            self.chat.accept(peer_id, &webrtc);
            None
        };
        self.pipeline.add(&bin)?;
        bin.sync_state_with_parent()?;
        let tee_pad = match input {
            Some(input) => self.voice.feed(&input)?,
            None => None,
        };
        self.voice_peers.insert(
            peer_id,
            VoicePeer {
                bin,
                webrtc,
                tee_pad,
            },
        );
        Ok(())
    }

    /// Ends the voice connection with another viewer (left, or its direct
    /// connection failed).
    pub fn remove_voice_peer(&mut self, peer_id: PeerId) {
        let Some(voice_peer) = self.voice_peers.remove(&peer_id) else {
            return;
        };
        self.voice.stop(peer_id);
        self.chat.remove(peer_id);
        remove_bin(voice_peer.bin, voice_peer.tee_pad.into_iter().collect());
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.stop();
    }
}

fn make_webrtcbin(latency_ms: u32, ice: &WebrtcIce) -> Result<gst::Element, MediaError> {
    let webrtc = make_with(
        "webrtcbin",
        &[
            ("bundle-policy", "max-bundle"),
            ("latency", &latency_ms.to_string()),
        ],
    )?;
    ice.apply(&webrtc);
    Ok(webrtc)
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
    voice: &Voice,
    host: PeerId,
) -> Result<(), MediaError> {
    if pad.direction() != gst::PadDirection::Src {
        return Ok(());
    }
    let caps = pad.current_caps().unwrap_or_else(|| pad.query_caps(None));
    if is_voice(&caps) {
        return voice.play(host, pad);
    }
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
                {
                    let volume = make("volume")?;
                    volume.set_property("name", TRANSMISSION_VOLUME);
                    volume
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
