//! SDP/ICE plumbing between a `webrtcbin` and the signaling connection.

use gst::glib;
use gst::prelude::*;
use gst_webrtc::{WebRTCICEConnectionState, WebRTCSDPType, WebRTCSessionDescription};
use gstreamer as gst;
use gstreamer_sdp as gst_sdp;
use gstreamer_webrtc as gst_webrtc;
use harmony_protocol::client::SignalingSender;
use harmony_protocol::{ClientMessage, PeerId};

use crate::{MediaError, PeerEvent, PeerEvents, PeerLink};

fn arg<T: for<'a> glib::value::FromValue<'a> + 'static>(
    values: &[glib::Value],
    i: usize,
) -> Option<T> {
    values.get(i).and_then(|v| v.get::<T>().ok())
}

/// Sends local ICE candidates to `peer`, logs connection state changes and
/// reports them on `events`.
pub(crate) fn connect_ice(
    webrtc: &gst::Element,
    peer: PeerId,
    signaling: SignalingSender,
    events: PeerEvents,
) {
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
        });
        None
    });
    webrtc.connect_notify(Some("ice-connection-state"), move |webrtc, _| {
        let state = webrtc.property::<WebRTCICEConnectionState>("ice-connection-state");
        tracing::info!(%peer, ?state, "ICE connection state");
        let link = match state {
            WebRTCICEConnectionState::Connected | WebRTCICEConnectionState::Completed => {
                PeerLink::Connected
            }
            WebRTCICEConnectionState::Disconnected => PeerLink::Disconnected,
            WebRTCICEConnectionState::Failed | WebRTCICEConnectionState::Closed => PeerLink::Failed,
            _ => return,
        };
        let _ = events.send(PeerEvent { peer, link });
    });
}

/// Creates an offer on `on-negotiation-needed` and sends it to `peer`.
pub(crate) fn offer_on_negotiation(
    webrtc: &gst::Element,
    peer: PeerId,
    signaling: SignalingSender,
) {
    webrtc.connect("on-negotiation-needed", false, move |values| {
        if let Some(webrtc) = arg::<gst::Element>(values, 0) {
            create_description(&webrtc, WebRTCSDPType::Offer, peer, signaling.clone());
        }
        None
    });
}

/// Runs `create-offer` or `create-answer`, applies the result locally and
/// sends it to `peer`.
pub(crate) fn create_description(
    webrtc: &gst::Element,
    kind: WebRTCSDPType,
    peer: PeerId,
    signaling: SignalingSender,
) {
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
                    WebRTCSDPType::Answer => ClientMessage::Answer { to: peer, sdp },
                    _ => ClientMessage::Offer { to: peer, sdp },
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
