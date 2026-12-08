//! Host pipeline: the transmission is encoded once and shared through `tee`s
//! after the payloaders; per viewer a bin holds only queues and `webrtcbin`.
//!
//! ```text
//! video src → videorate → videoscale → videoconvert → caps → valve → queue
//!           → h264 enc → rtph264pay → tee ─┬→ viewer bin
//! audio src → audioconvert → audioresample → caps → valve → queue
//!           → opusenc → rtpopuspay → tee ──┤
//! microphone (crate::voice) ─────────────→ tee ─┘
//! viewer bin: queue (video RTP) ─┐ (sendonly)
//!             queue (audio RTP) ─┤ (sendonly)
//!             queue → rtpopuspay (voice) ─┴→ webrtcbin (voice: sendrecv)
//! ```
//!
//! One encoder for everyone: the cost of sharing does not grow with the
//! viewers, and no encoder is torn down while the transmission runs
//! (destroying one NVENC session while another encoded crashed the NVIDIA
//! driver). The valves stop the encoders while nobody watches.

use std::collections::HashMap;
use std::os::fd::RawFd;
use std::sync::Arc;

use gst::prelude::*;
use gst_webrtc::{WebRTCRTPTransceiver, WebRTCRTPTransceiverDirection, WebRTCSDPType};
use gstreamer as gst;
use gstreamer_webrtc as gst_webrtc;
use harmony_protocol::client::SignalingSender;
use harmony_protocol::{ChatMessage, IceServer, PeerId, ServerMessage};
use tokio::sync::mpsc::UnboundedSender;

use crate::chat::{Chat, ChatIncoming};
use crate::encoder::H264Encoder;
use crate::ice::WebrtcIce;
use crate::util::{capsfilter, discard, make, make_with, remove_bin};
use crate::voice::{Microphone, Voice, is_voice};
use crate::{MediaError, PeerEvents, peer};

const VIDEO_PT: u32 = 96;
const AUDIO_PT: u32 = 97;

#[derive(Debug, Clone, Copy)]
pub enum VideoSource {
    /// ScreenCast portal stream (`harmony_capture::PortalCapture`).
    Portal { fd: RawFd, node_id: u32 },
    /// X11 without portal (`ximagesrc`).
    X11,
    /// Moving test pattern, for development.
    Test,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioSource {
    None,
    /// A PipeWire source by name: the `audio-patchbay` virtual node
    /// (`harmony-share`). See [`crate::system_audio`].
    Node {
        target: String,
    },
    /// Monitor of the default sink: everything on the speakers, Harmony's
    /// own playback included. Fallback when the patchbay is unavailable.
    SinkMonitor,
    /// Sine tone, for development.
    Test,
}

#[derive(Debug, Clone)]
pub struct SenderConfig {
    pub video: VideoSource,
    pub audio: AudioSource,
    pub encoder: H264Encoder,
    pub max_width: u32,
    pub max_height: u32,
    pub fps: u32,
    /// Video bitrate (the same stream goes to every viewer).
    pub bitrate_kbps: u32,
    /// Voice chat with the viewers.
    pub microphone: Microphone,
}

struct Viewer {
    bin: gst::Bin,
    webrtc: gst::Element,
    tee_pads: Vec<gst::Pad>,
}

/// An encoded stream shared by all viewers.
struct Shared {
    /// After the payloader: one pad per viewer.
    tee: gst::Element,
    /// Closed (dropping) while there is no viewer.
    valve: gst::Element,
    encoder: gst::Element,
}

pub struct Sender {
    pipeline: gst::Pipeline,
    video: Shared,
    audio: Option<Shared>,
    voice: Arc<Voice>,
    chat: Arc<Chat>,
    ice: WebrtcIce,
    signaling: SignalingSender,
    events: PeerEvents,
    viewers: HashMap<PeerId, Viewer>,
}

impl Sender {
    pub fn new(
        config: SenderConfig,
        signaling: SignalingSender,
        events: PeerEvents,
        chat: UnboundedSender<ChatIncoming>,
    ) -> Result<Self, MediaError> {
        let pipeline = gst::Pipeline::with_name("harmony-send");
        let video = build_video(&pipeline, &config)?;
        let audio = build_audio(&pipeline, &config.audio)?;
        let voice = Arc::new(Voice::new(&pipeline, &config.microphone)?);
        Ok(Self {
            pipeline,
            video,
            audio,
            voice,
            chat: Chat::new(chat),
            ice: WebrtcIce::default(),
            signaling,
            events,
            viewers: HashMap::new(),
        })
    }

    pub fn pipeline(&self) -> &gst::Pipeline {
        &self.pipeline
    }

    /// ICE servers received in `joined`; used for viewers added afterwards.
    pub fn set_ice_servers(&mut self, servers: &[IceServer]) {
        self.ice = WebrtcIce::from_servers(servers);
    }

    pub fn start(&self) -> Result<(), MediaError> {
        self.pipeline.set_state(gst::State::Playing)?;
        Ok(())
    }

    pub fn stop(&self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }

    pub fn viewer_count(&self) -> usize {
        self.viewers.len()
    }

    pub fn has_microphone(&self) -> bool {
        self.voice.has_microphone()
    }

    pub fn set_muted(&self, muted: bool) {
        self.voice.set_muted(muted);
    }

    /// A viewer's voice volume, 0.0–2.0.
    pub fn set_volume(&self, peer: PeerId, volume: f64) {
        self.voice.set_volume(peer, volume);
    }

    /// Sends a chat message to every viewer; returns how many got it.
    pub fn send_chat(&self, message: &ChatMessage) -> usize {
        self.chat.send(message)
    }

    /// Asks the video encoder for a key frame, so a viewer that just
    /// connected gets a picture without waiting for the next GOP. Viewers
    /// also ask by themselves (RTCP PLI); this saves a round trip.
    pub fn request_keyframe(&self) {
        let event = gst::event::CustomUpstream::new(
            gst::Structure::builder("GstForceKeyUnit")
                .field("all-headers", true)
                .build(),
        );
        if !self.video.encoder.send_event(event) {
            tracing::debug!("the encoder ignored the key frame request");
        }
    }

    /// Opens the encoders' valves while someone watches.
    fn update_valves(&self) {
        let idle = self.viewers.is_empty();
        for shared in std::iter::once(&self.video).chain(self.audio.as_ref()) {
            shared.valve.set_property("drop", idle);
        }
    }

    /// Reacts to room events and to the viewers' answers and candidates.
    pub fn handle(&mut self, msg: &ServerMessage) -> Result<(), MediaError> {
        match msg {
            ServerMessage::PeerJoined { peer_id, name } => {
                tracing::info!(peer = %peer_id, name, "viewer joined");
                self.add_viewer(*peer_id)
            }
            ServerMessage::PeerLeft { peer_id, name } => {
                tracing::info!(peer = %peer_id, name, "viewer left");
                self.remove_viewer(*peer_id);
                Ok(())
            }
            ServerMessage::Answer { from, sdp } => match self.viewers.get(from) {
                Some(viewer) => peer::set_remote(&viewer.webrtc, WebRTCSDPType::Answer, sdp),
                None => Ok(()),
            },
            ServerMessage::Candidate {
                from,
                candidate,
                sdp_m_line_index,
                ..
            } => {
                if let Some(viewer) = self.viewers.get(from) {
                    peer::add_candidate(&viewer.webrtc, *sdp_m_line_index, candidate);
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn add_viewer(&mut self, peer_id: PeerId) -> Result<(), MediaError> {
        let bin = gst::Bin::with_name(&format!("viewer-{peer_id}"));
        let webrtc = make_with("webrtcbin", &[("bundle-policy", "max-bundle")])?;
        self.ice.apply(&webrtc);
        bin.add(&webrtc)?;

        add_branch(&bin, &webrtc, &[rtp_queue()?], "video")?;
        if self.audio.is_some() {
            add_branch(&bin, &webrtc, &[rtp_queue()?], "audio")?;
        }

        let voice_input = self.voice.offer_track(&bin, &webrtc)?;
        // The viewer's voice; nothing else is expected from a viewer.
        // Weak: the closure lives inside the pipeline, which `Voice` holds.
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
                tracing::error!(peer = %peer_id, "cannot play incoming stream: {err}");
            }
        });

        peer::connect_ice(
            &webrtc,
            peer_id,
            self.signaling.clone(),
            self.events.clone(),
        );
        peer::offer_on_negotiation(&webrtc, peer_id, self.signaling.clone());
        // After the offer handler (opening may ask for the offer at once)
        // and before the media has caps, so the first offer includes it.
        self.chat.open(peer_id, &webrtc);

        self.pipeline.add(&bin)?;
        // Bring the bin up before data arrives so the tee never pushes into a
        // flushing pad.
        bin.sync_state_with_parent()?;

        let mut tee_pads = Vec::new();
        let tees = [
            (Some(&self.video.tee), "video"),
            (self.audio.as_ref().map(|a| &a.tee), "audio"),
        ];
        for (tee, ghost) in tees {
            let (Some(tee), Some(ghost)) = (tee, bin.static_pad(ghost)) else {
                continue;
            };
            let tee_pad = tee
                .request_pad_simple("src_%u")
                .ok_or_else(|| gst::glib::bool_error!("tee refused a new pad"))?;
            tee_pad.link(&ghost)?;
            tee_pads.push(tee_pad);
        }
        if let Some(input) = voice_input {
            tee_pads.extend(self.voice.feed(&input)?);
        }

        self.viewers.insert(
            peer_id,
            Viewer {
                bin,
                webrtc,
                tee_pads,
            },
        );
        self.update_valves();
        Ok(())
    }

    /// Drops a viewer whose connection failed, without waiting for the
    /// signaling server's `peer-left` (which may never come).
    pub fn remove_viewer(&mut self, peer_id: PeerId) {
        let Some(viewer) = self.viewers.remove(&peer_id) else {
            return;
        };
        self.voice.stop(peer_id);
        self.chat.remove(peer_id);
        remove_bin(viewer.bin, viewer.tee_pads);
        self.update_valves();
    }
}

impl Drop for Sender {
    fn drop(&mut self) {
        self.stop();
    }
}

fn build_video(pipeline: &gst::Pipeline, config: &SenderConfig) -> Result<Shared, MediaError> {
    let src = match config.video {
        VideoSource::Portal { fd, node_id } => make_with(
            "pipewiresrc",
            &[
                ("fd", &fd.to_string()),
                ("path", &node_id.to_string()),
                ("do-timestamp", "true"),
                // The portal only sends frames on damage; repeat the last one.
                ("keepalive-time", "1000"),
                // The screencast stream's clock only advances when the
                // compositor delivers a frame (on damage). As the pipeline
                // clock it stalled the whole pipeline: KWin 6.8 then sent
                // one frame every ~2 s. Use the system clock instead.
                ("provide-clock", "false"),
            ],
        )?,
        VideoSource::X11 => make_with(
            "ximagesrc",
            &[("use-damage", "false"), ("show-pointer", "true")],
        )?,
        VideoSource::Test => {
            make_with("videotestsrc", &[("is-live", "true"), ("pattern", "ball")])?
        }
    };
    let caps = capsfilter(&format!(
        "video/x-raw,format=NV12,width=[2,{}],height=[2,{}],pixel-aspect-ratio=1/1,framerate={}/1",
        config.max_width, config.max_height, config.fps
    ))?;
    let valve = closed_valve()?;
    let encoder = config.encoder.make(config.bitrate_kbps, config.fps)?;
    let tee = make_with("tee", &[("allow-not-linked", "true")])?;
    let chain = [
        src,
        make("videorate")?,
        make("videoscale")?,
        make("videoconvert")?,
        caps,
        valve.clone(),
        leaky_queue()?,
        encoder.clone(),
        capsfilter("video/x-h264,profile=constrained-baseline,stream-format=byte-stream")?,
        make_with(
            "rtph264pay",
            &[
                ("config-interval", "-1"),
                ("aggregate-mode", "zero-latency"),
                ("pt", &VIDEO_PT.to_string()),
            ],
        )?,
        capsfilter(&format!(
            "application/x-rtp,media=video,encoding-name=H264,clock-rate=90000,payload={VIDEO_PT}"
        ))?,
        tee.clone(),
    ];
    pipeline.add_many(&chain)?;
    gst::Element::link_many(&chain)?;
    Ok(Shared {
        tee,
        valve,
        encoder,
    })
}

fn build_audio(
    pipeline: &gst::Pipeline,
    source: &AudioSource,
) -> Result<Option<Shared>, MediaError> {
    let src = match source {
        AudioSource::None => return Ok(None),
        AudioSource::Node { target } => make_with(
            "pipewiresrc",
            &[
                ("target-object", target.as_str()),
                ("stream-properties", "props,media.name=harmony-system-audio"),
                ("do-timestamp", "true"),
            ],
        )?,
        AudioSource::SinkMonitor => make_with(
            "pipewiresrc",
            &[
                (
                    "stream-properties",
                    "props,stream.capture.sink=true,media.name=harmony-system-audio",
                ),
                ("do-timestamp", "true"),
            ],
        )?,
        AudioSource::Test => make_with(
            "audiotestsrc",
            &[("is-live", "true"), ("freq", "440"), ("volume", "0.1")],
        )?,
    };
    let valve = closed_valve()?;
    let encoder = make_with(
        "opusenc",
        &[
            ("bitrate", "128000"),
            ("audio-type", "generic"),
            ("frame-size", "20"),
            ("inband-fec", "true"),
            // FEC only kicks in when the encoder expects losses.
            ("packet-loss-percentage", "5"),
            ("dtx", "false"),
        ],
    )?;
    let tee = make_with("tee", &[("allow-not-linked", "true")])?;
    let chain = [
        src,
        make("audioconvert")?,
        make("audioresample")?,
        capsfilter("audio/x-raw,rate=48000,channels=2")?,
        valve.clone(),
        leaky_queue()?,
        encoder.clone(),
        make_with("rtpopuspay", &[("pt", &AUDIO_PT.to_string())])?,
        // Extra fields end up in the SDP fmtp line.
        capsfilter(&format!(
            "application/x-rtp,media=audio,encoding-name=OPUS,clock-rate=48000,payload={AUDIO_PT},\
             encoding-params=(string)2,stereo=(string)1,sprop-stereo=(string)1,\
             maxaveragebitrate=(string)128000"
        ))?,
        tee.clone(),
    ];
    pipeline.add_many(&chain)?;
    gst::Element::link_many(&chain)?;
    Ok(Some(Shared {
        tee,
        valve,
        encoder,
    }))
}

/// Starts closed: nothing is encoded until the first viewer. Caps and other
/// sticky events still pass, so the stream is described from the start.
fn closed_valve() -> Result<gst::Element, MediaError> {
    make_with(
        "valve",
        &[("drop", "true"), ("drop-mode", "forward-sticky-events")],
    )
}

/// Per viewer, after the shared encoder: keeps a slow connection from
/// stalling the others. Measured in time because it holds RTP packets (a key
/// frame alone is dozens of them).
fn rtp_queue() -> Result<gst::Element, MediaError> {
    make_with(
        "queue",
        &[
            ("leaky", "downstream"),
            ("max-size-buffers", "0"),
            ("max-size-bytes", "0"),
            ("max-size-time", "300000000"),
        ],
    )
}

/// Before an encoder: keeps a slow encoder from stalling the capture.
fn leaky_queue() -> Result<gst::Element, MediaError> {
    make_with(
        "queue",
        &[
            ("leaky", "downstream"),
            ("max-size-buffers", "4"),
            ("max-size-bytes", "0"),
            ("max-size-time", "0"),
        ],
    )
}

/// Adds `chain` to `bin`, links it into a new sendonly `webrtcbin` pad and
/// exposes its input as ghost pad `name`.
fn add_branch(
    bin: &gst::Bin,
    webrtc: &gst::Element,
    chain: &[gst::Element],
    name: &str,
) -> Result<(), MediaError> {
    bin.add_many(chain)?;
    gst::Element::link_many(chain)?;
    let (Some(first), Some(last)) = (chain.first(), chain.last()) else {
        return Ok(());
    };
    let src = last
        .static_pad("src")
        .ok_or_else(|| gst::glib::bool_error!("{} has no src pad", last.name()))?;
    let sink = webrtc
        .request_pad_simple("sink_%u")
        .ok_or_else(|| gst::glib::bool_error!("webrtcbin refused a new pad"))?;
    src.link(&sink)?;
    sink.property::<WebRTCRTPTransceiver>("transceiver")
        .set_property("direction", WebRTCRTPTransceiverDirection::Sendonly);

    let target = first
        .static_pad("sink")
        .ok_or_else(|| gst::glib::bool_error!("{} has no sink pad", first.name()))?;
    let ghost = gst::GhostPad::builder_with_target(&target)?
        .name(name)
        .build();
    bin.add_pad(&ghost)?;
    Ok(())
}
