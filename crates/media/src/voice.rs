//! Voice chat, shared by the host and viewer pipelines.
//!
//! ```text
//! mic → audioconvert → audioresample → S16LE 48k mono → webrtcdsp → (voice changer)
//!     → volume (mute) → level (own speaking) → opusenc (voice) → tee
//!     → per peer: queue → rtpopuspay → webrtcbin
//!
//! per peer: webrtcbin → rtpopusdepay → opusdec → level → volume ─┐
//! silence (keeps the mixer running) ─────────────────────────────┴→ audiomixer
//!     → webrtcechoprobe → pipewiresink (media.role=Communication, harmony.stream=voice)
//! ```
//!
//! The voice changer ([`crate::voice_fx`]) is no element: it changes the
//! samples on their way into the mute, after the echo cancellation, which
//! needs the voice as it came in.
//!
//! Voice has its own m-line (payload [`VOICE_PT`]) in every connection, so it
//! never mixes with the system audio track. Received voices play on their
//! own PipeWire node, marked with `harmony.stream=voice`, which the
//! `audio-patchbay` never links into a transmission.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use gst::glib;
use gst::prelude::*;
use gst_webrtc::{WebRTCRTPTransceiver, WebRTCRTPTransceiverDirection};
use gstreamer as gst;
use gstreamer_webrtc as gst_webrtc;
use harmony_protocol::PeerId;

use crate::MediaError;
use crate::util::{capsfilter, make, make_with};
use crate::voice_fx::VoiceFx;

/// RTP payload type of the voice track; the system audio uses another, so
/// the receiving side tells them apart.
pub const VOICE_PT: u32 = 98;

const RAW_VOICE: &str = "audio/x-raw,format=S16LE,layout=interleaved,rate=48000,channels=1";
const MUTE_NAME: &str = "voice-mute";
const OWN_LEVEL_NAME: &str = "voice-level-self";
const LEVEL_PREFIX: &str = "voice-level-";

/// Above this RMS (dBFS) someone counts as speaking.
const SPEAKING_DB: f64 = -45.0;
/// Quiet `level` intervals (100 ms each) before "stopped speaking".
const QUIET_INTERVALS: u32 = 4;

/// Whether the microphone gets echo cancellation (and noise suppression,
/// gain control): the `webrtcdsp` plugin, which some distributions lack
/// (Ubuntu 24.04, and so the AppImage). Without it voice still works.
pub fn echo_cancellation() -> bool {
    gst::ElementFactory::find("webrtcdsp").is_some()
        && gst::ElementFactory::find("webrtcechoprobe").is_some()
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Microphone {
    /// Listen only.
    None,
    /// The system's default input.
    #[default]
    Default,
    /// A PipeWire source by `node.name`.
    Target(String),
    /// Quiet test tone, for development.
    Test,
}

/// Whose voice a level or event is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Speaker {
    Me,
    Peer(PeerId),
}

struct Playback {
    elements: Vec<gst::Element>,
    mixer_pad: gst::Pad,
}

/// The voice part of a pipeline: microphone, the output for received voices
/// and their volumes.
pub(crate) struct Voice {
    pipeline: gst::Pipeline,
    mic_tee: Option<gst::Element>,
    mixer: gst::Element,
    playbacks: Mutex<HashMap<PeerId, Playback>>,
    volumes: Mutex<HashMap<PeerId, f64>>,
    fx: VoiceFx,
}

impl Voice {
    pub(crate) fn new(
        pipeline: &gst::Pipeline,
        microphone: &Microphone,
    ) -> Result<Self, MediaError> {
        // GStreamer would pick the voice `pipewiresink` as the pipeline
        // clock, and that clock only advances while sound plays: the live
        // sources (screen, microphone) then wait forever. `pipewiresink`
        // has no `provide-clock` switch, so pin the system clock.
        pipeline.use_clock(Some(&gst::SystemClock::obtain()));
        // webrtcdsp finds its probe by name, process-wide.
        static PROBES: AtomicUsize = AtomicUsize::new(0);
        let probe_name = format!(
            "harmony-echoprobe-{}",
            PROBES.fetch_add(1, Ordering::Relaxed)
        );

        let mixer = build_output(pipeline, &probe_name)?;
        let fx = VoiceFx::default();
        let mic_tee = build_microphone(pipeline, microphone, &probe_name, &fx)?;
        Ok(Self {
            pipeline: pipeline.clone(),
            mic_tee,
            mixer,
            playbacks: Mutex::default(),
            volumes: Mutex::default(),
            fx,
        })
    }

    pub(crate) fn has_microphone(&self) -> bool {
        self.mic_tee.is_some()
    }

    /// The voice changer on our microphone.
    pub(crate) fn fx(&self) -> &VoiceFx {
        &self.fx
    }

    pub(crate) fn set_muted(&self, muted: bool) {
        self.fx.set_muted(muted);
        if let Some(volume) = self.pipeline.by_name(MUTE_NAME) {
            volume.set_property("mute", muted);
        }
    }

    /// 0.0–2.0 (1.0 is unchanged). Remembered for peers not playing yet.
    pub(crate) fn set_volume(&self, peer: PeerId, volume: f64) {
        let volume = volume.clamp(0.0, 2.0);
        if let Ok(mut volumes) = self.volumes.lock() {
            volumes.insert(peer, volume);
        }
        if let Some(element) = self.pipeline.by_name(&volume_name(peer)) {
            element.set_property("volume", volume);
        }
    }

    /// Adds the voice m-line to a connection we offer: send and receive
    /// with a microphone, receive only without one. `container` is the bin
    /// holding `webrtc`. Returns the sending chain's input, to be fed with
    /// [`Self::feed`] once `container` is playing.
    pub(crate) fn offer_track(
        &self,
        container: &gst::Bin,
        webrtc: &gst::Element,
    ) -> Result<Option<gst::Pad>, MediaError> {
        if self.mic_tee.is_none() {
            let caps: gst::Caps = rtp_caps()
                .parse()
                .map_err(|_| glib::bool_error!("invalid voice caps"))?;
            webrtc.emit_by_name::<WebRTCRTPTransceiver>(
                "add-transceiver",
                &[&WebRTCRTPTransceiverDirection::Recvonly, &caps],
            );
            return Ok(None);
        }
        let sink = webrtc
            .request_pad_simple("sink_%u")
            .ok_or_else(|| glib::bool_error!("webrtcbin refused a voice pad"))?;
        self.send_chain(container, &sink).map(Some)
    }

    /// For a connection someone else offered, once its remote description
    /// is set: send on the voice m-line `mline` (see [`voice_mline`]).
    /// Without a microphone the answer stays receive-only. `container` must
    /// be playing; returns the microphone tee pad, to release later.
    pub(crate) fn answer_track(
        &self,
        container: &gst::Bin,
        webrtc: &gst::Element,
        mline: u32,
    ) -> Result<Option<gst::Pad>, MediaError> {
        if self.mic_tee.is_none() {
            return Ok(None);
        }
        // GStreamer 1.26+ creates the offer's transceivers when the remote
        // description is set; 1.24 (Ubuntu 24.04, the AppImage) only when
        // the answer is created. There, asking for `sink_<mline>` creates a
        // sendrecv transceiver on that m-line, which the answer then uses.
        if let Some(transceiver) = transceiver_at(webrtc, mline) {
            transceiver.set_property("direction", WebRTCRTPTransceiverDirection::Sendrecv);
        }
        // Asking for `sink_<mline>` attaches the pad to that transceiver.
        let sink = webrtc
            .request_pad_simple(&format!("sink_{mline}"))
            .ok_or_else(|| glib::bool_error!("webrtcbin refused voice pad sink_{mline}"))?;
        let input = self.send_chain(container, &sink)?;
        self.feed(&input)
    }

    /// queue → rtpopuspay → `webrtc_sink`, inside `container`.
    fn send_chain(
        &self,
        container: &gst::Bin,
        webrtc_sink: &gst::Pad,
    ) -> Result<gst::Pad, MediaError> {
        let chain = [
            make_with(
                "queue",
                &[
                    ("leaky", "downstream"),
                    ("max-size-buffers", "8"),
                    ("max-size-bytes", "0"),
                    ("max-size-time", "0"),
                ],
            )?,
            make_with(
                "rtpopuspay",
                &[("pt", &VOICE_PT.to_string()), ("dtx", "true")],
            )?,
            capsfilter(&rtp_caps())?,
        ];
        container.add_many(&chain)?;
        gst::Element::link_many(&chain)?;
        let (Some(first), Some(last)) = (chain.first(), chain.last()) else {
            return Err(glib::bool_error!("empty voice chain").into());
        };
        last.static_pad("src")
            .ok_or_else(|| glib::bool_error!("capsfilter has no src pad"))?
            .link(webrtc_sink)?;
        for element in &chain {
            element.sync_state_with_parent()?;
        }
        first
            .static_pad("sink")
            .ok_or_else(|| glib::bool_error!("queue has no sink pad").into())
    }

    /// Feeds the microphone into a sending chain. Only once the chain is
    /// playing: a flushing branch would stop the shared microphone.
    pub(crate) fn feed(&self, input: &gst::Pad) -> Result<Option<gst::Pad>, MediaError> {
        let Some(tee) = &self.mic_tee else {
            return Ok(None);
        };
        let tee_pad = tee
            .request_pad_simple("src_%u")
            .ok_or_else(|| glib::bool_error!("tee refused a new pad"))?;
        tee_pad.link_maybe_ghosting(input)?;
        Ok(Some(tee_pad))
    }

    /// Plays a peer's incoming voice (a `webrtcbin` src pad).
    pub(crate) fn play(&self, peer: PeerId, pad: &gst::Pad) -> Result<(), MediaError> {
        tracing::info!(%peer, "playing incoming voice");
        let volume = self
            .volumes
            .lock()
            .ok()
            .and_then(|v| v.get(&peer).copied())
            .unwrap_or(1.0);
        let chain = vec![
            make("rtpopusdepay")?,
            make_with("opusdec", &[("plc", "true"), ("use-inband-fec", "true")])?,
            make("audioconvert")?,
            make("audioresample")?,
            capsfilter(RAW_VOICE)?,
            make_with(
                "level",
                &[("interval", "100000000"), ("post-messages", "true")],
            )?,
            make_with("volume", &[("volume", &volume.to_string())])?,
        ];
        if let Some(level) = chain.get(5) {
            level.set_property("name", level_name(Speaker::Peer(peer)));
        }
        if let Some(volume) = chain.last() {
            volume.set_property("name", volume_name(peer));
        }
        // A peer whose connection was rebuilt replaces its old playback.
        self.stop(peer);

        self.pipeline.add_many(&chain)?;
        gst::Element::link_many(&chain)?;
        let mixer_pad = self
            .mixer
            .request_pad_simple("sink_%u")
            .ok_or_else(|| glib::bool_error!("audiomixer refused a new pad"))?;
        let (Some(first), Some(last)) = (chain.first(), chain.last()) else {
            return Ok(());
        };
        last.static_pad("src")
            .ok_or_else(|| glib::bool_error!("volume has no src pad"))?
            .link(&mixer_pad)?;
        for element in &chain {
            element.sync_state_with_parent()?;
        }
        let sink = first
            .static_pad("sink")
            .ok_or_else(|| glib::bool_error!("depayloader has no sink pad"))?;
        pad.link_maybe_ghosting(&sink)?;
        if let Ok(mut playbacks) = self.playbacks.lock() {
            playbacks.insert(
                peer,
                Playback {
                    elements: chain,
                    mixer_pad,
                },
            );
        }
        Ok(())
    }

    /// Stops playing a peer's voice (connection gone).
    pub(crate) fn stop(&self, peer: PeerId) {
        let Some(playback) = self.playbacks.lock().ok().and_then(|mut p| p.remove(&peer)) else {
            return;
        };
        // Swallow whatever the connection still sends: an unlinked pad would
        // make webrtcbin fail with "not-linked".
        let upstream = playback
            .elements
            .first()
            .and_then(|e| e.static_pad("sink"))
            .and_then(|sink| sink.peer());
        if let Some(upstream) = upstream {
            upstream.add_probe(gst::PadProbeType::DATA_DOWNSTREAM, |_, _| {
                gst::PadProbeReturn::Drop
            });
        }
        // Detach from the mixer before stopping the chain. A buffer may be
        // waiting inside the mixer (it falls behind after the process was
        // frozen, e.g. by a suspend), holding the chain's streaming thread;
        // setting the chain to NULL first would wait for it, for minutes.
        // Releasing the pad flushes it, which lets that thread go; the drop
        // probe keeps anything still on its way from hitting an unlinked pad.
        if let Some(out) = playback.elements.last().and_then(|e| e.static_pad("src")) {
            out.add_probe(gst::PadProbeType::DATA_DOWNSTREAM, |_, _| {
                gst::PadProbeReturn::Drop
            });
        }
        self.mixer.release_request_pad(&playback.mixer_pad);
        for element in &playback.elements {
            let _ = element.set_state(gst::State::Null);
        }
        let _ = self.pipeline.remove_many(&playback.elements);
    }
}

/// The transceiver on m-line `mline`. Not `get-transceiver(mline)`: that
/// counts transceivers, and the chat's data channel takes an m-line without
/// being one.
fn transceiver_at(webrtc: &gst::Element, mline: u32) -> Option<WebRTCRTPTransceiver> {
    (0..)
        .map_while(|index: i32| {
            webrtc.emit_by_name::<Option<WebRTCRTPTransceiver>>("get-transceiver", &[&index])
        })
        .find(|t| t.property::<u32>("mlineindex") == mline)
}

/// Which m-line of an SDP carries voice (payload [`VOICE_PT`]).
pub(crate) fn voice_mline(sdp: &str) -> Option<u32> {
    let mut mline: Option<u32> = None;
    let rtpmap = format!("a=rtpmap:{VOICE_PT} ");
    for line in sdp.lines() {
        if line.starts_with("m=") {
            mline = Some(mline.map_or(0, |m| m + 1));
        } else if line.starts_with(&rtpmap) && line.to_ascii_uppercase().contains("OPUS/") {
            return mline;
        }
    }
    None
}

/// Whether an incoming RTP stream is a voice track.
pub(crate) fn is_voice(caps: &gst::CapsRef) -> bool {
    caps.structure(0).is_some_and(|s| {
        s.get::<i32>("payload").ok() == i32::try_from(VOICE_PT).ok()
            && s.get::<&str>("encoding-name")
                .is_ok_and(|e| e.eq_ignore_ascii_case("OPUS"))
    })
}

fn rtp_caps() -> String {
    format!("application/x-rtp,media=audio,encoding-name=OPUS,clock-rate=48000,payload={VOICE_PT}")
}

fn volume_name(peer: PeerId) -> String {
    format!("voice-volume-{peer}")
}

fn level_name(speaker: Speaker) -> String {
    match speaker {
        Speaker::Me => OWN_LEVEL_NAME.into(),
        Speaker::Peer(peer) => format!("{LEVEL_PREFIX}{peer}"),
    }
}

/// Received voices: silence + one input per peer → mixer → echo probe → the
/// app's own PipeWire output node.
fn build_output(pipeline: &gst::Pipeline, probe_name: &str) -> Result<gst::Element, MediaError> {
    let mixer = make("audiomixer")?;
    let silence = [
        make_with("audiotestsrc", &[("is-live", "true"), ("wave", "silence")])?,
        capsfilter(RAW_VOICE)?,
    ];
    let mut output = vec![mixer.clone(), capsfilter(RAW_VOICE)?];
    // The reference webrtcdsp subtracts from the microphone. Both come from
    // the `webrtcdsp` plugin, which some distributions lack (Ubuntu 24.04):
    // then voice works without echo cancellation.
    match make("webrtcechoprobe") {
        Ok(probe) => {
            probe.set_property("name", probe_name);
            output.push(probe);
        }
        Err(err) => tracing::warn!("no echo cancellation for the voices: {err}"),
    }
    output.extend([
        make("audioconvert")?,
        make_with(
            "pipewiresink",
            &[(
                "stream-properties",
                "props,media.role=Communication,media.name=harmony-voice,harmony.stream=voice",
            )],
        )?,
    ]);
    // Development: send the voices to another PipeWire sink (a null sink
    // keeps test tones off the speakers).
    if let (Some(sink), Ok(target)) = (output.last(), std::env::var("HARMONY_VOICE_OUTPUT")) {
        sink.set_property("target-object", target);
    }
    pipeline.add_many(&silence)?;
    pipeline.add_many(&output)?;
    gst::Element::link_many(&silence)?;
    gst::Element::link_many(&output)?;
    if let Some(last) = silence.last() {
        last.link(&mixer)?;
    }
    Ok(mixer)
}

fn build_microphone(
    pipeline: &gst::Pipeline,
    microphone: &Microphone,
    probe_name: &str,
    fx: &VoiceFx,
) -> Result<Option<gst::Element>, MediaError> {
    let src = match microphone {
        Microphone::None => return Ok(None),
        Microphone::Default | Microphone::Target(_) => {
            let src = make_with(
                "pipewiresrc",
                &[
                    (
                        "stream-properties",
                        "props,media.role=Communication,media.name=harmony-microphone",
                    ),
                    ("do-timestamp", "true"),
                    ("provide-clock", "false"),
                ],
            )?;
            if let Microphone::Target(target) = microphone {
                src.set_property("target-object", target);
            }
            src
        }
        Microphone::Test => make_with(
            "audiotestsrc",
            &[("is-live", "true"), ("freq", "660"), ("volume", "0.02")],
        )?,
    };
    // Mixed with silence: without a microphone (none plugged in, unplugged
    // mid-call, or PipeWire not linking it) the voice track still carries
    // data, and webrtcbin, which waits for caps on every track before it
    // negotiates, still sets the connection up.
    let input = [
        src,
        make("audioconvert")?,
        make("audioresample")?,
        capsfilter(RAW_VOICE)?,
    ];
    let silence = [
        make_with("audiotestsrc", &[("is-live", "true"), ("wave", "silence")])?,
        capsfilter(RAW_VOICE)?,
    ];
    let mixer = make("audiomixer")?;
    pipeline.add(&mixer)?;
    pipeline.add_many(&input)?;
    pipeline.add_many(&silence)?;
    gst::Element::link_many(&input)?;
    gst::Element::link_many(&silence)?;
    for branch in [&input[..], &silence[..]] {
        if let Some(last) = branch.last() {
            last.link(&mixer)?;
        }
    }
    let mut chain = vec![mixer, capsfilter(RAW_VOICE)?];
    match make_with(
        "webrtcdsp",
        &[
            ("probe", probe_name),
            ("echo-cancel", "true"),
            ("noise-suppression", "true"),
            ("gain-control", "true"),
        ],
    ) {
        Ok(dsp) => chain.push(dsp),
        Err(err) => tracing::warn!("no echo cancellation for the microphone: {err}"),
    }
    let mute = make("volume")?;
    mute.set_property("name", MUTE_NAME);
    if let Some(pad) = mute.static_pad("sink") {
        fx.attach(&pad);
    }
    let level = make_with(
        "level",
        &[("interval", "100000000"), ("post-messages", "true")],
    )?;
    level.set_property("name", OWN_LEVEL_NAME);
    let tee = make_with("tee", &[("allow-not-linked", "true")])?;
    chain.extend([
        mute,
        level,
        make_with(
            "opusenc",
            &[
                ("bitrate", "32000"),
                ("audio-type", "voice"),
                ("frame-size", "20"),
                ("inband-fec", "true"),
                ("packet-loss-percentage", "5"),
                ("dtx", "true"),
            ],
        )?,
        tee.clone(),
    ]);
    // The mixer (first) is already in the pipeline.
    pipeline.add_many(chain.get(1..).unwrap_or_default())?;
    gst::Element::link_many(&chain)?;
    Ok(Some(tee))
}

/// Turns `level` messages into "started/stopped speaking" changes, with a
/// short hold so pauses between words do not flicker.
#[derive(Debug, Default)]
pub struct SpeakingTracker {
    state: HashMap<Speaker, (bool, u32)>,
}

impl SpeakingTracker {
    /// Returns `Some((speaker, speaking))` when someone starts or stops.
    /// Forgets everyone; returns who was speaking (now silent).
    pub fn quiet_all(&mut self) -> Vec<Speaker> {
        self.state
            .drain()
            .filter_map(|(who, (speaking, _))| speaking.then_some(who))
            .collect()
    }

    pub fn update(&mut self, msg: &gst::Message) -> Option<(Speaker, bool)> {
        let gst::MessageView::Element(element) = msg.view() else {
            return None;
        };
        let s = element.structure()?;
        if s.name() != "level" {
            return None;
        }
        let name = msg.src()?.name();
        let speaker = if name == OWN_LEVEL_NAME {
            Speaker::Me
        } else {
            Speaker::Peer(PeerId(name.strip_prefix(LEVEL_PREFIX)?.parse().ok()?))
        };
        let rms = s.get::<glib::ValueArray>("rms").ok()?;
        let loudest = rms
            .iter()
            .filter_map(|v| v.get::<f64>().ok())
            .fold(f64::NEG_INFINITY, f64::max);
        self.feed(speaker, loudest)
    }

    fn feed(&mut self, speaker: Speaker, rms_db: f64) -> Option<(Speaker, bool)> {
        let (speaking, quiet) = self.state.entry(speaker).or_insert((false, 0));
        if rms_db > SPEAKING_DB {
            *quiet = 0;
            if !*speaking {
                *speaking = true;
                return Some((speaker, true));
            }
        } else if *speaking {
            *quiet += 1;
            if *quiet >= QUIET_INTERVALS {
                *speaking = false;
                return Some((speaker, false));
            }
        }
        None
    }

    pub fn forget(&mut self, peer: PeerId) {
        self.state.remove(&Speaker::Peer(peer));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_voice_mline() {
        let sdp = "v=0\r\nm=video 9 UDP/TLS/RTP/SAVPF 96\r\na=rtpmap:96 H264/90000\r\n\
                   m=audio 9 UDP/TLS/RTP/SAVPF 97\r\na=rtpmap:97 OPUS/48000/2\r\n\
                   m=audio 9 UDP/TLS/RTP/SAVPF 98\r\na=rtpmap:98 OPUS/48000/2\r\n";
        assert_eq!(voice_mline(sdp), Some(2));
        let mesh = "v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 98\r\na=rtpmap:98 OPUS/48000/2\r\n";
        assert_eq!(voice_mline(mesh), Some(0));
        assert_eq!(
            voice_mline("v=0\r\nm=audio 9 RTP 97\r\na=rtpmap:97 OPUS/48000\r\n"),
            None
        );
    }

    #[test]
    fn speaking_holds_through_short_pauses() {
        let me = Speaker::Me;
        let mut t = SpeakingTracker::default();
        assert_eq!(t.feed(me, -70.0), None);
        assert_eq!(t.feed(me, -20.0), Some((me, true)));
        for _ in 1..QUIET_INTERVALS {
            assert_eq!(t.feed(me, -70.0), None);
        }
        assert_eq!(t.feed(me, -20.0), None);
        for _ in 1..QUIET_INTERVALS {
            assert_eq!(t.feed(me, -70.0), None);
        }
        assert_eq!(t.feed(me, -70.0), Some((me, false)));
    }

    #[test]
    fn recognises_voice_caps() {
        gst::init().expect("gst init");
        let voice: gst::Caps = rtp_caps().parse().expect("caps");
        assert!(is_voice(&voice));
        let system: gst::Caps = "application/x-rtp,media=audio,encoding-name=OPUS,payload=97"
            .parse()
            .expect("caps");
        assert!(!is_voice(&system));
    }
}
