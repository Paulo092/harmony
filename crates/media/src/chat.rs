//! The room's text chat: one WebRTC data channel ([`CHAT_CHANNEL`]) on each
//! connection between two participants, so messages go straight to their
//! destination and keep flowing if the signaling server goes away.
//!
//! Whoever offers a connection opens the channel before the first offer (so
//! it is in the SDP from the start); the other side picks it up from
//! `on-data-channel`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use gst::prelude::*;
use gst_webrtc::{WebRTCDataChannel, WebRTCDataChannelState};
use gstreamer as gst;
use gstreamer_webrtc as gst_webrtc;
use harmony_protocol::{CHAT_CHANNEL, ChatMessage, PeerId};
use tokio::sync::mpsc::UnboundedSender;

/// A message from another participant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatIncoming {
    pub from: PeerId,
    pub message: ChatMessage,
}

pub(crate) struct Chat {
    channels: Mutex<HashMap<PeerId, WebRTCDataChannel>>,
    incoming: UnboundedSender<ChatIncoming>,
}

impl Chat {
    pub(crate) fn new(incoming: UnboundedSender<ChatIncoming>) -> Arc<Self> {
        Arc::new(Self {
            channels: Mutex::default(),
            incoming,
        })
    }

    /// Offering side: opens the channel on `webrtc`. Call before the first
    /// offer is made (before the media has caps).
    pub(crate) fn open(self: &Arc<Self>, peer: PeerId, webrtc: &gst::Element) {
        // webrtcbin refuses data channels while in NULL; READY is still
        // before any negotiation.
        if webrtc.current_state() < gst::State::Ready
            && let Err(err) = webrtc.set_state(gst::State::Ready)
        {
            tracing::warn!(%peer, "cannot prepare the chat channel: {err}");
        }
        let channel = webrtc.emit_by_name::<Option<WebRTCDataChannel>>(
            "create-data-channel",
            &[&CHAT_CHANNEL, &None::<gst::Structure>],
        );
        match channel {
            Some(channel) => self.attach(peer, channel),
            None => tracing::warn!(%peer, "webrtcbin refused the chat channel"),
        }
    }

    /// Answering side: takes the channel the other side opens.
    pub(crate) fn accept(self: &Arc<Self>, peer: PeerId, webrtc: &gst::Element) {
        let chat = Arc::downgrade(self);
        webrtc.connect("on-data-channel", false, move |values| {
            let channel = values.get(1)?.get::<WebRTCDataChannel>().ok()?;
            if channel.label().as_deref() == Some(CHAT_CHANNEL) {
                chat.upgrade()?.attach(peer, channel);
            } else {
                tracing::warn!(%peer, label = ?channel.label(), "ignoring unknown data channel");
            }
            None
        });
    }

    fn attach(self: &Arc<Self>, peer: PeerId, channel: WebRTCDataChannel) {
        let incoming = self.incoming.clone();
        channel.connect_on_message_string(move |_, text| {
            let Some(text) = text else { return };
            match ChatMessage::from_json(text) {
                Ok(message) => {
                    let _ = incoming.send(ChatIncoming {
                        from: peer,
                        message,
                    });
                }
                Err(err) => tracing::warn!(%peer, "ignoring chat message: {err}"),
            }
        });
        channel.connect_on_message_data(move |_, _| {
            tracing::warn!(%peer, "ignoring binary chat message");
        });
        channel.connect_on_open(move |_| tracing::info!(%peer, "chat channel open"));
        let chat = Arc::downgrade(self);
        channel.connect_on_close(move |closed| {
            tracing::info!(%peer, "chat channel closed");
            if let Some(chat) = chat.upgrade()
                && let Ok(mut channels) = chat.channels.lock()
                && channels.get(&peer) == Some(closed)
            {
                channels.remove(&peer);
            }
        });
        let old = self
            .channels
            .lock()
            .ok()
            .and_then(|mut channels| channels.insert(peer, channel));
        if let Some(old) = old {
            old.close();
        }
    }

    /// Sends to everyone whose channel is open; returns how many got it.
    pub(crate) fn send(&self, message: &ChatMessage) -> usize {
        let json = message.to_json();
        let Ok(channels) = self.channels.lock() else {
            return 0;
        };
        channels
            .iter()
            .filter(|(_, channel)| channel.ready_state() == WebRTCDataChannelState::Open)
            .filter(
                |(peer, channel)| match channel.send_string_full(Some(&json)) {
                    Ok(()) => true,
                    Err(err) => {
                        tracing::warn!(%peer, "chat message not sent: {err}");
                        false
                    }
                },
            )
            .count()
    }

    pub(crate) fn remove(&self, peer: PeerId) {
        let channel = self
            .channels
            .lock()
            .ok()
            .and_then(|mut channels| channels.remove(&peer));
        if let Some(channel) = channel {
            channel.close();
        }
    }
}
