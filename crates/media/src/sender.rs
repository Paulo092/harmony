//! Host pipeline: one capture branch shared through a `tee`, and per viewer a
//! bin with its own H.264 encoder, Opus encoder and `webrtcbin`.
//!
//! ```text
//! video src → videorate → videoscale → videoconvert → caps → tee ─┬→ viewer bin
//! audio src → audioconvert → audioresample → caps ──────→ tee ─┘
//! viewer bin: queue → h264 enc → rtph264pay ─┐
//!             queue → opusenc → rtpopuspay ──┴→ webrtcbin (sendonly)
//! ```

use std::collections::HashMap;
use std::os::fd::RawFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use gst::prelude::*;
use gst_webrtc::{WebRTCRTPTransceiver, WebRTCRTPTransceiverDirection, WebRTCSDPType};
use gstreamer as gst;
use gstreamer_webrtc as gst_webrtc;
use telap2p_protocol::client::SignalingSender;
use telap2p_protocol::{IceServer, PeerId, ServerMessage};

use crate::encoder::H264Encoder;
use crate::ice::WebrtcIce;
use crate::util::{capsfilter, make, make_with};
use crate::{MediaError, PeerEvents, peer};

const VIDEO_PT: u32 = 96;
const AUDIO_PT: u32 = 97;

#[derive(Debug, Clone, Copy)]
pub enum VideoSource {
    /// ScreenCast portal stream (`telap2p_capture::PortalCapture`).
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
    /// (`telap2p-share`). See [`crate::system_audio`].
    Node {
        target: String,
    },
    /// Monitor of the default sink: everything on the speakers, TelaP2P's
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
    /// Video bitrate per viewer.
    pub bitrate_kbps: u32,
}

struct Viewer {
    bin: gst::Bin,
    webrtc: gst::Element,
    tee_pads: Vec<gst::Pad>,
}

pub struct Sender {
    pipeline: gst::Pipeline,
    video_tee: gst::Element,
    audio_tee: Option<gst::Element>,
    config: SenderConfig,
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
    ) -> Result<Self, MediaError> {
        let pipeline = gst::Pipeline::with_name("telap2p-send");
        let video_tee = build_video(&pipeline, &config)?;
        let audio_tee = build_audio(&pipeline, &config.audio)?;
        Ok(Self {
            pipeline,
            video_tee,
            audio_tee,
            config,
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

        let video = [
            leaky_queue()?,
            self.config
                .encoder
                .make(self.config.bitrate_kbps, self.config.fps)?,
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
        ];
        add_branch(&bin, &webrtc, &video, "video")?;

        if self.audio_tee.is_some() {
            let audio = [
                leaky_queue()?,
                make_with(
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
                )?,
                make_with("rtpopuspay", &[("pt", &AUDIO_PT.to_string())])?,
                // Extra fields end up in the SDP fmtp line.
                capsfilter(&format!(
                    "application/x-rtp,media=audio,encoding-name=OPUS,clock-rate=48000,payload={AUDIO_PT},\
                     encoding-params=(string)2,stereo=(string)1,sprop-stereo=(string)1,\
                     maxaveragebitrate=(string)128000"
                ))?,
            ];
            add_branch(&bin, &webrtc, &audio, "audio")?;
        }

        peer::connect_ice(
            &webrtc,
            peer_id,
            self.signaling.clone(),
            self.events.clone(),
        );
        peer::offer_on_negotiation(&webrtc, peer_id, self.signaling.clone());

        self.pipeline.add(&bin)?;
        // Bring the bin up before data arrives so the tee never pushes into a
        // flushing pad.
        bin.sync_state_with_parent()?;

        let mut tee_pads = Vec::new();
        let tees = [
            (Some(&self.video_tee), "video"),
            (self.audio_tee.as_ref(), "audio"),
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

        self.viewers.insert(
            peer_id,
            Viewer {
                bin,
                webrtc,
                tee_pads,
            },
        );
        Ok(())
    }

    /// Drops a viewer whose connection failed, without waiting for the
    /// signaling server's `peer-left` (which may never come).
    pub fn remove_viewer(&mut self, peer_id: PeerId) {
        let Some(viewer) = self.viewers.remove(&peer_id) else {
            return;
        };
        // Unlink each tee pad once it is idle, then shut the bin down off the
        // streaming thread.
        let remaining = Arc::new(AtomicUsize::new(viewer.tee_pads.len()));
        for tee_pad in viewer.tee_pads {
            let bin = viewer.bin.clone();
            let remaining = remaining.clone();
            tee_pad.add_probe(gst::PadProbeType::IDLE, move |pad, _| {
                if let Some(peer) = pad.peer() {
                    let _ = pad.unlink(&peer);
                }
                if let Some(tee) = pad.parent_element() {
                    tee.release_request_pad(pad);
                }
                if remaining.fetch_sub(1, Ordering::SeqCst) == 1 {
                    bin.call_async(|bin| {
                        let _ = bin.set_state(gst::State::Null);
                        if let Some(parent) = bin.parent().and_downcast::<gst::Bin>() {
                            let _ = parent.remove(bin);
                        }
                    });
                }
                gst::PadProbeReturn::Remove
            });
        }
    }
}

impl Drop for Sender {
    fn drop(&mut self) {
        self.stop();
    }
}

fn build_video(
    pipeline: &gst::Pipeline,
    config: &SenderConfig,
) -> Result<gst::Element, MediaError> {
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
    let tee = make_with("tee", &[("allow-not-linked", "true")])?;
    let chain = [
        src,
        make("videorate")?,
        make("videoscale")?,
        make("videoconvert")?,
        caps,
        tee.clone(),
    ];
    pipeline.add_many(&chain)?;
    gst::Element::link_many(&chain)?;
    Ok(tee)
}

fn build_audio(
    pipeline: &gst::Pipeline,
    source: &AudioSource,
) -> Result<Option<gst::Element>, MediaError> {
    let src = match source {
        AudioSource::None => return Ok(None),
        AudioSource::Node { target } => make_with(
            "pipewiresrc",
            &[
                ("target-object", target.as_str()),
                ("stream-properties", "props,media.name=telap2p-system-audio"),
                ("do-timestamp", "true"),
            ],
        )?,
        AudioSource::SinkMonitor => make_with(
            "pipewiresrc",
            &[
                (
                    "stream-properties",
                    "props,stream.capture.sink=true,media.name=telap2p-system-audio",
                ),
                ("do-timestamp", "true"),
            ],
        )?,
        AudioSource::Test => make_with(
            "audiotestsrc",
            &[("is-live", "true"), ("freq", "440"), ("volume", "0.1")],
        )?,
    };
    let tee = make_with("tee", &[("allow-not-linked", "true")])?;
    let chain = [
        src,
        make("audioconvert")?,
        make("audioresample")?,
        capsfilter("audio/x-raw,rate=48000,channels=2")?,
        tee.clone(),
    ];
    pipeline.add_many(&chain)?;
    gst::Element::link_many(&chain)?;
    Ok(Some(tee))
}

/// Keeps a slow viewer from stalling the shared capture.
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
