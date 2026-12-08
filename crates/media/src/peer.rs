//! SDP/ICE plumbing between a `webrtcbin` and the signaling connection.

use gst::glib;
use gst::prelude::*;
use gst_webrtc::{WebRTCICEConnectionState, WebRTCSDPType, WebRTCSessionDescription};
use gstreamer as gst;
use gstreamer_sdp as gst_sdp;
use gstreamer_webrtc as gst_webrtc;
use harmony_protocol::client::SignalingSender;
use harmony_protocol::{ClientMessage, PeerId, Stream};

use crate::{MediaError, PeerEvent, PeerEvents, PeerLink};

/// One connection: who is on the other side, and which of the connections
/// with them (see [`Stream`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Route {
    pub peer: PeerId,
    pub stream: Stream,
}

impl Route {
    pub(crate) fn mesh(peer: PeerId) -> Self {
        Self { peer, stream: None }
    }
}

fn arg<T: for<'a> glib::value::FromValue<'a> + 'static>(
    values: &[glib::Value],
    i: usize,
) -> Option<T> {
    values.get(i).and_then(|v| v.get::<T>().ok())
}

/// Sends local ICE candidates to the other side, logs connection state
/// changes and reports them on `events`.
pub(crate) fn connect_ice(
    webrtc: &gst::Element,
    route: Route,
    signaling: SignalingSender,
    events: PeerEvents,
) {
    let Route { peer, stream } = route;
    webrtc.connect("on-ice-candidate", false, move |values| {
        let (Some(mline), Some(candidate)) = (arg::<u32>(values, 1), arg::<String>(values, 2))
        else {
            return None;
        };
        signaling.send(ClientMessage::Candidate {
            to: peer,
            candidate,
            sdp_mid: None,
            sdp_m_line_index: mline,
            stream,
        });
        None
    });
    webrtc.connect_notify(Some("ice-connection-state"), move |webrtc, _| {
        let state = webrtc.property::<WebRTCICEConnectionState>("ice-connection-state");
        tracing::info!(%peer, ?stream, ?state, "ICE connection state");
        let link = match state {
            WebRTCICEConnectionState::Connected | WebRTCICEConnectionState::Completed => {
                PeerLink::Connected
            }
            WebRTCICEConnectionState::Disconnected => PeerLink::Disconnected,
            WebRTCICEConnectionState::Failed | WebRTCICEConnectionState::Closed => PeerLink::Failed,
            _ => return,
        };
        let _ = events.send(PeerEvent { peer, stream, link });
    });
}

/// Creates an offer on `on-negotiation-needed` and sends it.
pub(crate) fn offer_on_negotiation(
    webrtc: &gst::Element,
    route: Route,
    signaling: SignalingSender,
) {
    webrtc.connect("on-negotiation-needed", false, move |values| {
        if let Some(webrtc) = arg::<gst::Element>(values, 0) {
            create_description(&webrtc, WebRTCSDPType::Offer, route, signaling.clone());
        }
        None
    });
}

/// Runs `create-offer` or `create-answer`, applies the result locally and
/// sends it to the other side.
pub(crate) fn create_description(
    webrtc: &gst::Element,
    kind: WebRTCSDPType,
    route: Route,
    signaling: SignalingSender,
) {
    let Route { peer, stream } = route;
    let (action, field) = match kind {
        WebRTCSDPType::Answer => ("create-answer", "answer"),
        _ => ("create-offer", "offer"),
    };
    let target = webrtc.clone();
    let promise = gst::Promise::with_change_func(move |reply| {
        let desc = match reply {
            Ok(Some(reply)) => reply.get::<WebRTCSessionDescription>(field),
            other => {
                tracing::warn!(%peer, ?other, "{action} produced no reply");
                return;
            }
        };
        let Ok(desc) = desc else {
            tracing::warn!(%peer, "{action} reply has no `{field}`");
            return;
        };
        target.emit_by_name::<()>("set-local-description", &[&desc, &None::<gst::Promise>]);
        match desc.sdp().as_text() {
            Ok(sdp) => {
                tracing::debug!(%peer, "sending {field}:\n{sdp}");
                signaling.send(match kind {
                    WebRTCSDPType::Answer => ClientMessage::Answer {
                        to: peer,
                        sdp,
                        stream,
                    },
                    _ => ClientMessage::Offer {
                        to: peer,
                        sdp,
                        stream,
                    },
                });
            }
            Err(err) => tracing::warn!(%peer, "could not serialise {field}: {err}"),
        }
    });
    webrtc.emit_by_name::<()>(action, &[&None::<gst::Structure>, &promise]);
}

pub(crate) fn set_remote(
    webrtc: &gst::Element,
    kind: WebRTCSDPType,
    sdp: &str,
) -> Result<(), MediaError> {
    let sdp =
        gst_sdp::SDPMessage::parse_buffer(sdp.as_bytes()).map_err(|_| MediaError::InvalidSdp)?;
    let desc = WebRTCSessionDescription::new(kind, sdp);
    webrtc.emit_by_name::<()>("set-remote-description", &[&desc, &None::<gst::Promise>]);
    Ok(())
}

/// Like [`set_remote`], but returns once webrtcbin has applied it (its
/// transceivers then exist).
pub(crate) fn set_remote_and_wait(
    webrtc: &gst::Element,
    kind: WebRTCSDPType,
    sdp: &str,
) -> Result<(), MediaError> {
    let sdp =
        gst_sdp::SDPMessage::parse_buffer(sdp.as_bytes()).map_err(|_| MediaError::InvalidSdp)?;
    let desc = WebRTCSessionDescription::new(kind, sdp);
    let promise = gst::Promise::new();
    webrtc.emit_by_name::<()>("set-remote-description", &[&desc, &promise]);
    match promise.wait() {
        gst::PromiseResult::Replied => Ok(()),
        _ => Err(MediaError::InvalidSdp),
    }
}

pub(crate) fn add_candidate(webrtc: &gst::Element, mline: u32, candidate: &str) {
    // An empty candidate marks end-of-candidates; webrtcbin does not need it.
    if !candidate.is_empty() {
        webrtc.emit_by_name::<()>("add-ice-candidate", &[&mline, &candidate]);
    }
}
