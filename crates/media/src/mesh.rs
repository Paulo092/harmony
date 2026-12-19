//! The room's mesh: one connection with every other participant, carrying
//! voice (see [`crate::voice`]) and the chat, files included (see
//! [`crate::chat`]).
//! Transmissions use connections of their own ([`crate::sender`],
//! [`crate::receiver`]), so watching never renegotiates these.
//!
//! Whoever was in the room first offers, so a participant offers to those
//! who join after it and answers those already there.
//!
//! ```text
//! microphone (crate::voice) → tee ─→ per peer: queue → rtpopuspay ─┐
//! per peer bin: webrtcbin (voice sendrecv + data channels "chat", ←─┘
//!               │          "files")
//!               └→ incoming voice → crate::voice mixer → own output node
//! ```

use std::collections::HashMap;
use std::sync::Arc;

use gst::prelude::*;
use gst_webrtc::WebRTCSDPType;
use gstreamer as gst;
use gstreamer_webrtc as gst_webrtc;
use harmony_protocol::client::SignalingSender;
use harmony_protocol::{ChatMessage, PeerId, ServerMessage};
use tokio::sync::mpsc::UnboundedSender;

use crate::chat::{Chat, ChatIncoming, Outbox};
use crate::ice::WebrtcIce;
use crate::peer::Route;
use crate::util::{discard, make_with, remove_bin};
use crate::voice::{Microphone, Voice, is_voice, voice_mline};
use crate::voice_fx::VoiceEffect;
use crate::{MediaError, PeerEvents, peer};

/// The connection with one participant.
struct Member {
    bin: gst::Bin,
    webrtc: gst::Element,
    /// Microphone tee pad feeding this connection, released on removal.
    tee_pad: Option<gst::Pad>,
}

pub struct Mesh {
    pipeline: gst::Pipeline,
    ice: WebrtcIce,
    signaling: SignalingSender,
    events: PeerEvents,
    voice: Arc<Voice>,
    chat: Arc<Chat>,
    members: HashMap<PeerId, Member>,
}

impl Mesh {
    pub fn new(
        microphone: &Microphone,
        ice: &WebrtcIce,
        signaling: SignalingSender,
        events: PeerEvents,
        outbox: Arc<Outbox>,
        chat: UnboundedSender<ChatIncoming>,
    ) -> Result<Self, MediaError> {
        let pipeline = gst::Pipeline::with_name("harmony-room");
        let voice = Arc::new(Voice::new(&pipeline, microphone)?);
        Ok(Self {
            pipeline,
            ice: ice.clone(),
            signaling,
            events,
            voice,
            chat: Chat::new(outbox, chat),
            members: HashMap::new(),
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

    /// People with a connection (open or still being set up).
    pub fn len(&self) -> usize {
        self.members.len()
    }

    pub fn is_empty(&self) -> bool {
        self.members.is_empty()
    }

    pub fn has_microphone(&self) -> bool {
        self.voice.has_microphone()
    }

    pub fn set_muted(&self, muted: bool) {
        self.voice.set_muted(muted);
    }

    /// Speaks with another voice (`None`: our own).
    pub fn set_voice_effect(&self, effect: Option<VoiceEffect>) {
        self.voice.fx().set(effect);
    }

    /// Records our own voice for a test (see [`crate::voice_fx`]); the room
    /// hears nothing from us until [`Self::hold_voice`] lets it.
    pub fn record_voice(&self, done: impl FnOnce(Arc<[i16]>) + Send + 'static) {
        self.voice.fx().record(done);
    }

    /// After [`Self::record_voice`], or before playing the test again.
    pub fn hold_voice(&self, held: bool) {
        self.voice.fx().hold(held);
    }

    /// Someone's voice volume, 0.0–2.0.
    pub fn set_volume(&self, peer: PeerId, volume: f64) {
        self.voice.set_volume(peer, volume);
    }

    /// Sends a chat message to everyone connected; returns how many got it.
    pub fn send_chat(&self, message: &ChatMessage) -> usize {
        self.chat.send(message)
    }

    /// Sends a chat message to `peer` only; `false` if it could not go.
    pub fn send_chat_to(&self, peer: PeerId, message: &ChatMessage) -> bool {
        self.chat.send_one(peer, message)
    }

    /// Asks `peer` for a file they announced; `false` if it cannot be now.
    pub fn request_file(&self, peer: PeerId, id: u32, size: u64) -> bool {
        self.chat.request(peer, id, size)
    }

    /// Sends our file `id` to `peer`, who asked for it (a tokio task).
    pub fn upload_file(&self, peer: PeerId, id: u32) {
        self.chat.upload(peer, id);
    }

    /// Sets up connections as people come and go, and applies the mesh's
    /// offers, answers and candidates (the ones without `stream`).
    pub fn handle(&mut self, msg: &ServerMessage) -> Result<(), MediaError> {
        match msg {
            // Joined after us: we offer.
            ServerMessage::PeerJoined { peer_id, name } => {
                tracing::info!(peer = %peer_id, name, "joined the room");
                self.add(*peer_id, true)
            }
            ServerMessage::PeerLeft { peer_id, name } => {
                tracing::info!(peer = %peer_id, name, "left the room");
                self.remove(*peer_id);
                Ok(())
            }
            // Was here before us: they offer.
            ServerMessage::Offer {
                from,
                sdp,
                stream: None,
            } => {
                if !self.members.contains_key(from) {
                    self.add(*from, false)?;
                }
                let Some(member) = self.members.get_mut(from) else {
                    return Ok(());
                };
                peer::set_remote_and_wait(&member.webrtc, WebRTCSDPType::Offer, sdp)?;
                // They may offer again: our voice is already on its line.
                if member.tee_pad.is_none()
                    && let Some(mline) = voice_mline(sdp)
                {
                    match self.voice.answer_track(&member.bin, &member.webrtc, mline) {
                        Ok(tee_pad) => member.tee_pad = tee_pad,
                        Err(err) => tracing::warn!(peer = %from, "cannot send voice: {err}"),
                    }
                }
                peer::create_description(
                    &member.webrtc,
                    WebRTCSDPType::Answer,
                    Route::mesh(*from),
                    self.signaling.clone(),
                );
                Ok(())
            }
            ServerMessage::Answer {
                from,
                sdp,
                stream: None,
            } => {
                if let Some(member) = self.members.get(from) {
                    peer::set_remote(&member.webrtc, WebRTCSDPType::Answer, sdp)?;
                }
                Ok(())
            }
            ServerMessage::Candidate {
                from,
                candidate,
                sdp_m_line_index,
                stream: None,
                ..
            } => {
                if let Some(member) = self.members.get(from) {
                    peer::add_candidate(&member.webrtc, *sdp_m_line_index, candidate);
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn add(&mut self, peer_id: PeerId, offer: bool) -> Result<(), MediaError> {
        self.remove(peer_id);
        let route = Route::mesh(peer_id);
        let bin = gst::Bin::with_name(&format!("member-{peer_id}"));
        let webrtc = make_with("webrtcbin", &[("bundle-policy", "max-bundle")])?;
        self.ice.apply(&webrtc);
        bin.add(&webrtc)?;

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
                tracing::warn!(%caps, "discarding unexpected stream on the mesh");
                match weak_bin.upgrade() {
                    Some(bin) => discard(&bin, pad),
                    None => Ok(()),
                }
            };
            if let Err(err) = result {
                tracing::error!(peer = %peer_id, "cannot play voice: {err}");
            }
        });
        peer::connect_ice(&webrtc, route, self.signaling.clone(), self.events.clone());

        let input = if offer {
            // Order matters. Listen first: opening the chat channel asks for
            // the offer right away. Voice before the chat: its m-line must
            // come first, or webrtcbin does not recognise the voice the
            // other side sends back ("code should not be reached" in
            // `on_rtpbin_pad_added`). And the chat before the bin starts,
            // so the first offer includes it.
            peer::offer_on_negotiation(&webrtc, route, self.signaling.clone());
            let input = self.voice.offer_track(&bin, &webrtc)?;
            self.chat.open(peer_id, &webrtc);
            input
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
        self.members.insert(
            peer_id,
            Member {
                bin,
                webrtc,
                tee_pad,
            },
        );
        Ok(())
    }

    /// Ends the connection with someone (left, or it failed).
    pub fn remove(&mut self, peer_id: PeerId) {
        let Some(member) = self.members.remove(&peer_id) else {
            return;
        };
        self.voice.stop(peer_id);
        self.chat.remove(peer_id);
        remove_bin(member.bin, member.tee_pad.into_iter().collect());
    }
}

impl Drop for Mesh {
    fn drop(&mut self) {
        self.stop();
    }
}
