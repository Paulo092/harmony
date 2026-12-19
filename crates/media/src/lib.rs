//! GStreamer pipelines for Harmony: the room's mesh (voice + chat with
//! everyone, [`mesh`]), sharing the screen ([`sender`], one `webrtcbin` per
//! watcher) and watching someone's transmission ([`receiver`]).

pub mod chat;
pub mod check;
pub mod clip;
pub mod encoder;
pub mod game;
pub mod ice;
pub mod mesh;
pub mod mixer;
pub mod music;
mod peer;
mod pitch;
pub mod profile;
pub mod rate;
pub mod receiver;
pub mod sender;
pub mod session;
pub mod sound;
pub mod system_audio;
mod util;
pub mod voice;
pub mod voice_fx;

pub use gstreamer as gst;
use harmony_protocol::{PeerId, Stream};

/// State of the direct connection to a peer, as ICE reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerLink {
    Connected,
    /// Temporarily unreachable; ICE may still recover.
    Disconnected,
    /// Gone for good.
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeerEvent {
    pub peer: PeerId,
    /// Which connection with `peer`: the mesh (`None`) or a transmission
    /// (see [`harmony_protocol::Stream`]).
    pub stream: Stream,
    pub link: PeerLink,
}

/// Where pipelines report [`PeerEvent`]s. The binaries use them to keep
/// running after the signaling server goes away: media is direct, so the
/// session only ends when the peer connection itself ends.
pub type PeerEvents = tokio::sync::mpsc::UnboundedSender<PeerEvent>;

#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    #[error("GStreamer could not be initialised: {0}")]
    Init(#[from] gst::glib::Error),
    #[error("missing GStreamer element `{0}` (install the plugin that provides it)")]
    MissingElement(String),
    #[error("no working H.264 encoder (tried vah264enc, nvcudah264enc, nvh264enc, x264enc)")]
    NoH264Encoder,
    #[error("no H.264 decoder found (tried vah264dec, nvh264dec, avdec_h264)")]
    NoH264Decoder,
    #[error("GStreamer: {0}")]
    Gst(#[from] gst::glib::BoolError),
    #[error("pipeline state change failed: {0}")]
    State(#[from] gst::StateChangeError),
    #[error("could not link pads: {0}")]
    Link(#[from] gst::PadLinkError),
    #[error("invalid SDP from peer")]
    InvalidSdp,
}

pub fn init() -> Result<(), MediaError> {
    gst::init()?;
    // `rtpgccbwe`, for the video rate (`rate`). Without it the rate stays
    // fixed, as before; a system copy of the same plugin also does.
    if let Err(err) = gstrsrtp::plugin_register_static() {
        tracing::warn!("cannot register the Rust RTP plugin: {err}");
    }
    receiver::preload_decoder();
    Ok(())
}
