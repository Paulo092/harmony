//! Sharing the screen: the transmission is encoded once and shared through
//! `tee`s after the payloaders; per watcher a bin holds only queues and a
//! send-only `webrtcbin` (a connection of its own, apart from the mesh).
//!
//! ```text
//! video src → (portal: square pixels) → videorate → videoscale
//!           → videoconvert → caps → valve → queue
//!           → h264 enc → rtph264pay → tee ─┬→ watcher bin
//! audio src → audioconvert → audioresample → caps → valve → queue
//!           → opusenc → rtpopuspay → tee ──┘
//! watcher bin: queue (video RTP) ─┐
//!              queue (audio RTP) ─┴→ webrtcbin (both sendonly)
//! ```
//!
//! One encoder for everyone: the cost of sharing does not grow with the
//! watchers, and no encoder is torn down while the transmission runs
//! (destroying one NVENC session while another encoded crashed the NVIDIA
//! driver). The valves stop the encoders while nobody watches. Each
//! watcher's `webrtcbin` measures their network (`rtpgccbwe`), and the
//! video rate follows the weakest (see [`crate::rate`]).

use std::collections::HashMap;
use std::os::fd::RawFd;

use gst::prelude::*;
use gst_webrtc::{WebRTCRTPTransceiver, WebRTCRTPTransceiverDirection, WebRTCSDPType};
use gstreamer as gst;
use gstreamer_webrtc as gst_webrtc;
use harmony_protocol::client::SignalingSender;
use harmony_protocol::{PeerId, ServerMessage};

use crate::encoder::H264Encoder;
use crate::ice::WebrtcIce;
use crate::peer::Route;
use crate::rate::{RateControl, twcc_caps_field};
use crate::util::{capsfilter, discard, make, make_with, remove_bin};
use crate::{MediaError, PeerEvents, peer};

const VIDEO_PT: u32 = 96;
const AUDIO_PT: u32 = 97;

#[derive(Debug, Clone, Copy)]
pub enum VideoSource {
    /// ScreenCast portal stream (`harmony_capture::PortalCapture`). `size`
    /// is the stream's size as the portal reports it, if it does.
    Portal {
        fd: RawFd,
        node_id: u32,
        size: Option<(i32, i32)>,
    },
    /// X11 without portal (`ximagesrc`).
    X11,
    /// Moving test pattern, for development.
    Test,
    /// Noise, which no encoder can compress: always the full rate, for
    /// network tests (the rate following the network, [`crate::rate`]).
    TestNoise,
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
    /// Video bitrate (the same stream goes to every watcher).
    pub bitrate_kbps: u32,
}

struct Watcher {
    bin: gst::Bin,
    webrtc: gst::Element,
    tee_pads: Vec<gst::Pad>,
}

/// An encoded stream shared by all watchers.
struct Shared {
    /// After the payloader: one pad per watcher.
    tee: gst::Element,
    /// Closed (dropping) while nobody watches.
    valve: gst::Element,
    encoder: gst::Element,
}

/// Where the watchers' connections are set up: the signaling connection
/// and our id in the room (which names our transmission), both new after a
/// reconnect.
pub struct SenderLink {
    pub me: PeerId,
    pub ice: WebrtcIce,
    pub signaling: SignalingSender,
    pub events: PeerEvents,
}

pub struct Sender {
    pipeline: gst::Pipeline,
    video: Shared,
    audio: Option<Shared>,
    link: SenderLink,
    watchers: HashMap<PeerId, Watcher>,
    rate: RateControl,
}

impl Sender {
    pub fn new(config: &SenderConfig, link: SenderLink) -> Result<Self, MediaError> {
        let pipeline = gst::Pipeline::with_name("harmony-send");
        // A capture source could otherwise become the clock: the portal's
        // only advances on damage, PipeWire's only while sound plays.
        pipeline.use_clock(Some(&gst::SystemClock::obtain()));
        let video = build_video(&pipeline, config)?;
        let audio = build_audio(&pipeline, &config.audio)?;
        let rate = RateControl::new(&video.encoder, config.bitrate_kbps);
        Ok(Self {
            pipeline,
            video,
            audio,
            link,
            watchers: HashMap::new(),
            rate,
        })
    }

    pub fn pipeline(&self) -> &gst::Pipeline {
        &self.pipeline
    }

    /// After joining the room again: new connections go through `link`
    /// (the old ones went with [`Self::drop_watchers`]; watchers ask again).
    pub fn relink(&mut self, link: SenderLink) {
        self.drop_watchers();
        self.link = link;
    }

    /// Closes every watcher's connection (we left the room).
    pub fn drop_watchers(&mut self) {
        for peer in self.watchers.keys().copied().collect::<Vec<_>>() {
            self.remove_watcher(peer);
        }
    }

    pub fn start(&self) -> Result<(), MediaError> {
        self.pipeline.set_state(gst::State::Playing)?;
        Ok(())
    }

    pub fn stop(&self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }

    pub fn watcher_count(&self) -> usize {
        self.watchers.len()
    }

    pub fn is_watched_by(&self, peer: PeerId) -> bool {
        self.watchers.contains_key(&peer)
    }

    /// Asks the video encoder for a key frame, so a watcher that just
    /// connected gets a picture without waiting for the next GOP. Watchers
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
        let idle = self.watchers.is_empty();
        for shared in std::iter::once(&self.video).chain(self.audio.as_ref()) {
            shared.valve.set_property("drop", idle);
        }
    }

    /// Applies the watchers' answers and candidates (the ones for our
    /// transmission's connections).
    pub fn handle(&mut self, msg: &ServerMessage) -> Result<(), MediaError> {
        let me = Some(self.link.me);
        match msg {
            ServerMessage::Answer { from, sdp, stream } if *stream == me => {
                match self.watchers.get(from) {
                    Some(watcher) => peer::set_remote(&watcher.webrtc, WebRTCSDPType::Answer, sdp),
                    None => Ok(()),
                }
            }
            ServerMessage::Candidate {
                from,
                candidate,
                sdp_m_line_index,
                stream,
                ..
            } if *stream == me => {
                if let Some(watcher) = self.watchers.get(from) {
                    peer::add_candidate(&watcher.webrtc, *sdp_m_line_index, candidate);
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Someone asked to watch: opens a connection to them and offers.
    pub fn add_watcher(&mut self, peer_id: PeerId) -> Result<(), MediaError> {
        self.remove_watcher(peer_id);
        tracing::info!(peer = %peer_id, "starts watching");
        let route = Route {
            peer: peer_id,
            stream: Some(self.link.me),
        };
        let bin = gst::Bin::with_name(&format!("watcher-{peer_id}"));
        let webrtc = make_with("webrtcbin", &[("bundle-policy", "max-bundle")])?;
        self.link.ice.apply(&webrtc);
        // Their network's estimate, on the way out (before the RTP
        // session, which feeds it the watcher's TWCC reports).
        let rate = self.rate.clone();
        webrtc.connect("request-aux-sender", false, move |_| {
            Some(rate.estimator(peer_id).to_value())
        });
        bin.add(&webrtc)?;

        add_branch(&bin, &webrtc, &[rtp_queue()?], "video")?;
        if self.audio.is_some() {
            add_branch(&bin, &webrtc, &[rtp_queue()?], "audio")?;
        }

        // Nothing is expected back on this connection.
        let weak_bin = bin.downgrade();
        webrtc.connect_pad_added(move |_, pad| {
            if pad.direction() != gst::PadDirection::Src {
                return;
            }
            tracing::warn!(peer = %peer_id, "discarding unexpected stream from a watcher");
            if let Some(bin) = weak_bin.upgrade()
                && let Err(err) = discard(&bin, pad)
            {
                tracing::warn!("{err}");
            }
        });

        peer::connect_ice(
            &webrtc,
            route,
            self.link.signaling.clone(),
            self.link.events.clone(),
        );
        peer::offer_on_negotiation(&webrtc, route, self.link.signaling.clone());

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

        self.watchers.insert(
            peer_id,
            Watcher {
                bin,
                webrtc,
                tee_pads,
            },
        );
        self.update_valves();
        Ok(())
    }

    /// Stops sending to someone (stopped watching, left, or the connection
    /// failed).
    pub fn remove_watcher(&mut self, peer_id: PeerId) {
        let Some(watcher) = self.watchers.remove(&peer_id) else {
            return;
        };
        tracing::info!(peer = %peer_id, "stops watching");
        self.rate.forget(peer_id);
        remove_bin(watcher.bin, watcher.tee_pads);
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
        VideoSource::Portal { fd, node_id, .. } => make_with(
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
        VideoSource::TestNoise => {
            make_with("videotestsrc", &[("is-live", "true"), ("pattern", "snow")])?
        }
    };
    src.set_property("name", SCREEN_SOURCE);
    let caps = capsfilter(&format!(
        "video/x-raw,format=NV12,width=[2,{}],height=[2,{}],pixel-aspect-ratio=1/1,framerate={}/1",
        config.max_width, config.max_height, config.fps
    ))?;
    let valve = closed_valve()?;
    let encoder = config.encoder.make(config.bitrate_kbps, config.fps)?;
    let tee = make_with("tee", &[("allow-not-linked", "true")])?;
    let mut chain = vec![src];
    if let VideoSource::Portal { size, .. } = config.video {
        chain.push(capsfilter(&capture_caps(size))?);
    }
    chain.extend([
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
            "application/x-rtp,media=video,encoding-name=H264,clock-rate=90000,payload={VIDEO_PT}{}",
            twcc_caps_field()
        ))?,
        tee.clone(),
    ]);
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
             maxaveragebitrate=(string)128000{}",
            twcc_caps_field()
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

/// Starts closed: nothing is encoded until the first watcher. Caps and other
/// sticky events still pass, so the stream is described from the start.
fn closed_valve() -> Result<gst::Element, MediaError> {
    make_with(
        "valve",
        &[("drop", "true"), ("drop-mode", "forward-sticky-events")],
    )
}

/// Per watcher, after the shared encoder: keeps a slow connection from
/// stalling the others. Measured in time because it holds RTP packets (a key
/// frame alone is dozens of them).
/// Name of the element that captures the screen in the sharing pipeline:
/// an error or end from it means the capture is over, usually because the
/// person stopped it from the system (GNOME's "stop sharing" in the top
/// bar removes the portal's stream: "stream error: target not found").
pub const SCREEN_SOURCE: &str = "screen";

/// What the screen capture may negotiate with the compositor.
///
/// Square pixels: the compositor does not report a pixel aspect ratio, and
/// when the picture has to be scaled videoscale accepts any, so pipewiresrc
/// picked the smallest, 1/2147483647 ("Error calculating the output scaled
/// size - integer overflow").
///
/// At least the screen's own size: videoscale passes the output's size
/// limit upstream as the first preference, so pipewiresrc offered the
/// compositor "at most 1280×720" for a bigger screen. GNOME 46 (mutter
/// 46.2) then crashed copying the whole screen into a buffer of that size,
/// taking the session with it. Scaling happens here, never in the
/// compositor. "At least", not "exactly": with fractional scaling the
/// stream may be bigger than the size the portal reports.
fn capture_caps(size: Option<(i32, i32)>) -> String {
    let mut caps = String::from("video/x-raw,pixel-aspect-ratio=1/1");
    if let Some((width, height)) = size.filter(|&(w, h)| w > 0 && h > 0) {
        caps.push_str(&format!(
            ",width=[{width},{MAX_SIDE}],height=[{height},{MAX_SIDE}]"
        ));
    }
    caps
}

/// Largest screen side we accept from the compositor.
const MAX_SIDE: i32 = 16384;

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
    let transceiver = sink.property::<WebRTCRTPTransceiver>("transceiver");
    transceiver.set_property("direction", WebRTCRTPTransceiverDirection::Sendonly);
    // Video: resend packets a watcher reports lost (NACK, over RTX). Audio
    // relies on Opus FEC instead.
    if name == "video" {
        transceiver.set_property("do-nack", true);
    }

    let target = first
        .static_pad("sink")
        .ok_or_else(|| gst::glib::bool_error!("{} has no sink pad", first.name()))?;
    let ghost = gst::GhostPad::builder_with_target(&target)?
        .name(name)
        .build();
    bin.add_pad(&ghost)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_never_asks_for_less_than_the_screen() {
        assert_eq!(capture_caps(None), "video/x-raw,pixel-aspect-ratio=1/1");
        assert_eq!(
            capture_caps(Some((0, 0))),
            "video/x-raw,pixel-aspect-ratio=1/1"
        );
        assert_eq!(
            capture_caps(Some((2560, 1440))),
            "video/x-raw,pixel-aspect-ratio=1/1,width=[2560,16384],height=[1440,16384]"
        );
    }
}
