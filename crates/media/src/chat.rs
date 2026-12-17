//! The room's chat: two WebRTC data channels on each connection between two
//! participants, so messages go straight to their destination and keep
//! flowing if the signaling server goes away. [`CHAT_CHANNEL`] carries text
//! and file announcements; [`FILES_CHANNEL`] the bytes of files, so a big
//! file never holds a text message back.
//!
//! Whoever offers a connection opens both channels before the first offer
//! (so they are in the SDP from the start); the other side picks them up
//! from `on-data-channel`.
//!
//! Files go only to whoever asks for them, one [`FileChunk`] at a time, at
//! most [`FILE_RATE`] bytes a second all uploads together, and never more
//! than [`MAX_BUFFERED`] waiting in a channel: voice and transmissions share
//! the same link.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gst::glib;
use gst::prelude::*;
use gst_webrtc::{WebRTCDataChannel, WebRTCDataChannelState};
use gstreamer as gst;
use gstreamer_webrtc as gst_webrtc;
use harmony_protocol::{
    CHAT_CHANNEL, ChatMessage, FILE_CHUNK_BYTES, FILES_CHANNEL, FileChunk, MAX_FILE_BYTES, PeerId,
    ProfilePart,
};
use tokio::sync::Notify;
use tokio::sync::mpsc::UnboundedSender;
use tokio::time::Instant;

/// Upload speed of all files together, in bytes per second (8 Mbit/s).
pub const FILE_RATE: u64 = 1024 * 1024;
/// Most bytes left waiting in a files channel before sending more.
const MAX_BUFFERED: u64 = 256 * 1024;
/// Files we sent kept for whoever asks for them later: the newest ones…
const OUTBOX_FILES: usize = 20;
/// …up to this many bytes.
const OUTBOX_BYTES: u64 = 8 * MAX_FILE_BYTES;
/// Most bytes being downloaded at once.
const DOWNLOAD_BYTES: u64 = 4 * MAX_FILE_BYTES;

/// What the chat brings from other participants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatIncoming {
    /// A text or a file announcement.
    Message { from: PeerId, message: ChatMessage },
    /// `from` asks for our file `id`: answer with [`Chat::upload`].
    Requested { from: PeerId, id: u32 },
    /// Part of a file we asked for arrived.
    Progress {
        from: PeerId,
        id: u32,
        received: u64,
    },
    /// All of it.
    Complete {
        from: PeerId,
        id: u32,
        data: glib::Bytes,
    },
    /// It will not come (the sender no longer has it, or left).
    Failed { from: PeerId, id: u32 },
    /// Both channels with `peer` are open: messages and files reach them.
    /// May come more than once.
    Ready { peer: PeerId },
}

/// A picture kept for as long as it is ours.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Pinned {
    Profile(ProfilePart),
    /// The cover of the game we play.
    GameCover,
}

impl From<ProfilePart> for Pinned {
    fn from(part: ProfilePart) -> Self {
        Self::Profile(part)
    }
}

/// Files we sent, kept for whoever asks for them, and the pictures of our
/// profile and game, kept for as long as they are ours; outlives
/// reconnections.
#[derive(Debug, Default)]
pub struct Outbox {
    files: Mutex<VecDeque<(u32, glib::Bytes)>>,
    pinned: Mutex<HashMap<Pinned, (u32, glib::Bytes)>>,
    next_id: AtomicU32,
}

impl Outbox {
    /// Keeps `data`; returns its id. The oldest files go to make room.
    pub fn add(&self, data: glib::Bytes) -> u32 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut files) = self.files.lock() {
            files.push_back((id, data));
            let mut total: u64 = files.iter().map(|(_, d)| d.len() as u64).sum();
            while files.len() > OUTBOX_FILES || total > OUTBOX_BYTES {
                let Some((_, old)) = files.pop_front() else {
                    break;
                };
                total -= old.len() as u64;
            }
        }
        id
    }

    /// Keeps `data` as our `part` (a picture of our profile, or our game's
    /// cover; `None`: there is none), in place of the one before; returns
    /// its id.
    pub(crate) fn pin(&self, part: impl Into<Pinned>, data: Option<glib::Bytes>) -> Option<u32> {
        let part = part.into();
        let mut pinned = self.pinned.lock().ok()?;
        let Some(data) = data else {
            pinned.remove(&part);
            return None;
        };
        if let Some((id, old)) = pinned.get(&part)
            && *old == data
        {
            return Some(*id);
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        pinned.insert(part, (id, data));
        Some(id)
    }

    pub(crate) fn get(&self, id: u32) -> Option<glib::Bytes> {
        if let Some(data) = self
            .pinned
            .lock()
            .ok()
            .and_then(|p| p.values().find(|(i, _)| *i == id).map(|(_, d)| d.clone()))
        {
            return Some(data);
        }
        let files = self.files.lock().ok()?;
        files.iter().find(|(i, _)| *i == id).map(|(_, d)| d.clone())
    }
}

/// The channels with one participant.
#[derive(Default)]
struct Link {
    chat: Option<WebRTCDataChannel>,
    files: Option<WebRTCDataChannel>,
    /// Woken when the files channel drains below [`MAX_BUFFERED`].
    drained: Arc<Notify>,
}

/// Shares [`FILE_RATE`] among the uploads going on.
#[derive(Debug, Default)]
struct Pacer {
    /// When the next chunk may go.
    next: Mutex<Option<Instant>>,
}

impl Pacer {
    /// Waits for a slot to send `bytes`.
    async fn wait(&self, bytes: usize) {
        let now = Instant::now();
        let slot = match self.next.lock() {
            Ok(mut next) => {
                let slot = next.map_or(now, |at| at.max(now));
                *next = Some(slot + Duration::from_secs_f64(bytes as f64 / FILE_RATE as f64));
                slot
            }
            Err(_) => now,
        };
        tokio::time::sleep_until(slot).await;
    }
}

struct Download {
    size: u64,
    data: Vec<u8>,
    /// Bytes received when progress was last reported.
    reported: u64,
}

pub(crate) struct Chat {
    links: Mutex<HashMap<PeerId, Link>>,
    downloads: Mutex<HashMap<(PeerId, u32), Download>>,
    outbox: Arc<Outbox>,
    pacer: Arc<Pacer>,
    incoming: UnboundedSender<ChatIncoming>,
}

impl Chat {
    pub(crate) fn new(outbox: Arc<Outbox>, incoming: UnboundedSender<ChatIncoming>) -> Arc<Self> {
        Arc::new(Self {
            links: Mutex::default(),
            downloads: Mutex::default(),
            outbox,
            pacer: Arc::default(),
            incoming,
        })
    }

    /// Offering side: opens the channels on `webrtc`. Call before the first
    /// offer is made (before the media has caps).
    pub(crate) fn open(self: &Arc<Self>, peer: PeerId, webrtc: &gst::Element) {
        // webrtcbin refuses data channels while in NULL; READY is still
        // before any negotiation.
        if webrtc.current_state() < gst::State::Ready
            && let Err(err) = webrtc.set_state(gst::State::Ready)
        {
            tracing::warn!(%peer, "cannot prepare the chat channels: {err}");
        }
        for label in [CHAT_CHANNEL, FILES_CHANNEL] {
            let channel = webrtc.emit_by_name::<Option<WebRTCDataChannel>>(
                "create-data-channel",
                &[&label, &None::<gst::Structure>],
            );
            match channel {
                Some(channel) => self.attach(peer, channel),
                None => tracing::warn!(%peer, label, "webrtcbin refused a data channel"),
            }
        }
    }

    /// Answering side: takes the channels the other side opens.
    pub(crate) fn accept(self: &Arc<Self>, peer: PeerId, webrtc: &gst::Element) {
        let chat = Arc::downgrade(self);
        webrtc.connect("on-data-channel", false, move |values| {
            let channel = values.get(1)?.get::<WebRTCDataChannel>().ok()?;
            chat.upgrade()?.attach(peer, channel);
            None
        });
    }

    fn attach(self: &Arc<Self>, peer: PeerId, channel: WebRTCDataChannel) {
        let label = channel.label().unwrap_or_default();
        let files = match label.as_str() {
            CHAT_CHANNEL => false,
            FILES_CHANNEL => true,
            other => {
                tracing::warn!(%peer, label = other, "ignoring unknown data channel");
                return;
            }
        };
        let chat = Arc::downgrade(self);
        if files {
            channel.connect_on_message_data(move |_, data| {
                if let (Some(chat), Some(data)) = (chat.upgrade(), data) {
                    chat.on_chunk(peer, data);
                }
            });
            channel.connect_on_message_string(move |_, _| {
                tracing::warn!(%peer, "ignoring text on the files channel");
            });
        } else {
            channel.connect_on_message_string(move |_, text| {
                if let (Some(chat), Some(text)) = (chat.upgrade(), text) {
                    chat.on_message(peer, text);
                }
            });
            channel.connect_on_message_data(move |_, _| {
                tracing::warn!(%peer, "ignoring binary chat message");
            });
        }
        let chat = Arc::downgrade(self);
        channel.connect_on_open(move |_| {
            tracing::info!(%peer, label = %label, "channel open");
            if let Some(chat) = chat.upgrade() {
                chat.check_ready(peer);
            }
        });
        let chat = Arc::downgrade(self);
        channel.connect_on_close(move |closed| {
            tracing::info!(%peer, label = ?closed.label(), "channel closed");
            if let Some(chat) = chat.upgrade() {
                chat.forget(peer, closed);
            }
        });

        let Ok(mut links) = self.links.lock() else {
            return;
        };
        let link = links.entry(peer).or_default();
        let old = if files {
            channel.set_buffered_amount_low_threshold(MAX_BUFFERED);
            let drained = link.drained.clone();
            channel.connect_on_buffered_amount_low(move |_| drained.notify_one());
            link.files.replace(channel)
        } else {
            link.chat.replace(channel)
        };
        drop(links);
        if let Some(old) = old {
            old.close();
        }
        // The answering side gets channels already open.
        self.check_ready(peer);
    }

    /// Reports [`ChatIncoming::Ready`] if both channels with `peer` are open.
    fn check_ready(&self, peer: PeerId) {
        let open = |c: &Option<WebRTCDataChannel>| {
            c.as_ref()
                .is_some_and(|c| c.ready_state() == WebRTCDataChannelState::Open)
        };
        let ready = self.links.lock().is_ok_and(|links| {
            links
                .get(&peer)
                .is_some_and(|l| open(&l.chat) && open(&l.files))
        });
        if ready {
            let _ = self.incoming.send(ChatIncoming::Ready { peer });
        }
    }

    fn on_message(&self, peer: PeerId, text: &str) {
        let event = match ChatMessage::from_json(text) {
            Ok(ChatMessage::FileRequest { id }) => ChatIncoming::Requested { from: peer, id },
            Ok(ChatMessage::FileGone { id }) => {
                if !self.drop_download(peer, id) {
                    return;
                }
                ChatIncoming::Failed { from: peer, id }
            }
            Ok(message) => ChatIncoming::Message {
                from: peer,
                message,
            },
            Err(err) => {
                tracing::warn!(%peer, "ignoring chat message: {err}");
                return;
            }
        };
        let _ = self.incoming.send(event);
    }

    fn on_chunk(&self, peer: PeerId, bytes: &glib::Bytes) {
        let chunk = match FileChunk::decode(bytes) {
            Ok(chunk) => chunk,
            Err(err) => {
                tracing::warn!(%peer, "ignoring file data: {err}");
                return;
            }
        };
        let key = (peer, chunk.id);
        let Ok(mut downloads) = self.downloads.lock() else {
            return;
        };
        // Bytes nobody asked for are dropped.
        let Some(download) = downloads.get_mut(&key) else {
            return;
        };
        let received = download.data.len() as u64 + chunk.data.len() as u64;
        let event = if received > download.size {
            tracing::warn!(%peer, id = chunk.id, "file larger than announced");
            downloads.remove(&key);
            ChatIncoming::Failed {
                from: peer,
                id: chunk.id,
            }
        } else {
            download.data.extend_from_slice(chunk.data);
            if received == download.size {
                let data = downloads
                    .remove(&key)
                    .map(|d| glib::Bytes::from_owned(d.data))
                    .unwrap_or_else(|| glib::Bytes::from_static(&[]));
                ChatIncoming::Complete {
                    from: peer,
                    id: chunk.id,
                    data,
                }
            } else if received - download.reported >= (download.size / 50).max(64 * 1024) {
                download.reported = received;
                ChatIncoming::Progress {
                    from: peer,
                    id: chunk.id,
                    received,
                }
            } else {
                return;
            }
        };
        drop(downloads);
        let _ = self.incoming.send(event);
    }

    /// Drops a channel that closed, and the downloads that came through it.
    fn forget(&self, peer: PeerId, closed: &WebRTCDataChannel) {
        let files_gone = self.links.lock().is_ok_and(|mut links| {
            let Some(link) = links.get_mut(&peer) else {
                return false;
            };
            if link.files.as_ref() == Some(closed) {
                link.files = None;
                true
            } else {
                if link.chat.as_ref() == Some(closed) {
                    link.chat = None;
                }
                false
            }
        });
        if files_gone {
            self.fail_downloads(peer);
        }
    }

    fn fail_downloads(&self, peer: PeerId) {
        let failed: Vec<u32> = match self.downloads.lock() {
            Ok(mut downloads) => {
                let ids: Vec<u32> = downloads
                    .keys()
                    .filter(|(from, _)| *from == peer)
                    .map(|(_, id)| *id)
                    .collect();
                for id in &ids {
                    downloads.remove(&(peer, *id));
                }
                ids
            }
            Err(_) => Vec::new(),
        };
        for id in failed {
            let _ = self.incoming.send(ChatIncoming::Failed { from: peer, id });
        }
    }

    /// Whether a download was going on (and is now dropped).
    fn drop_download(&self, peer: PeerId, id: u32) -> bool {
        self.downloads
            .lock()
            .is_ok_and(|mut downloads| downloads.remove(&(peer, id)).is_some())
    }

    /// Sends to everyone whose chat channel is open; returns how many got it.
    pub(crate) fn send(&self, message: &ChatMessage) -> usize {
        let json = message.to_json();
        let Ok(links) = self.links.lock() else {
            return 0;
        };
        links
            .iter()
            .filter(|(peer, link)| send_to(**peer, link, &json))
            .count()
    }

    pub(crate) fn send_one(&self, peer: PeerId, message: &ChatMessage) -> bool {
        self.links.lock().is_ok_and(|links| {
            links
                .get(&peer)
                .is_some_and(|link| send_to(peer, link, &message.to_json()))
        })
    }

    /// Asks `peer` for their file `id` (of `size` bytes, as announced).
    /// `false`: not now (already asked, too much being downloaded, or the
    /// channels with them are not open).
    pub(crate) fn request(&self, peer: PeerId, id: u32, size: u64) -> bool {
        let files_open = self.links.lock().is_ok_and(|links| {
            links
                .get(&peer)
                .and_then(|l| l.files.as_ref())
                .is_some_and(|c| c.ready_state() == WebRTCDataChannelState::Open)
        });
        if !files_open || harmony_protocol::check_file_size(size).is_err() {
            return false;
        }
        {
            let Ok(mut downloads) = self.downloads.lock() else {
                return false;
            };
            let pending: u64 = downloads.values().map(|d| d.size).sum();
            if downloads.contains_key(&(peer, id)) || pending + size > DOWNLOAD_BYTES {
                return false;
            }
            downloads.insert(
                (peer, id),
                Download {
                    size,
                    data: Vec::new(),
                    reported: 0,
                },
            );
        }
        if self.send_one(peer, &ChatMessage::FileRequest { id }) {
            true
        } else {
            self.drop_download(peer, id);
            false
        }
    }

    /// Sends our file `id` to `peer`, who asked for it. Call from within
    /// the tokio runtime: the upload runs as a task of its own.
    pub(crate) fn upload(&self, peer: PeerId, id: u32) {
        let channel = self.links.lock().ok().and_then(|links| {
            let link = links.get(&peer)?;
            let files = link.files.clone()?;
            Some((files, link.drained.clone()))
        });
        let (Some(data), Some((channel, drained))) = (self.outbox.get(id), channel) else {
            self.send_one(peer, &ChatMessage::FileGone { id });
            return;
        };
        tracing::info!(%peer, id, bytes = data.len(), "sending a file");
        let pacer = self.pacer.clone();
        tokio::spawn(send_file(peer, id, data, channel, drained, pacer));
    }

    pub(crate) fn remove(&self, peer: PeerId) {
        let link = self
            .links
            .lock()
            .ok()
            .and_then(|mut links| links.remove(&peer));
        if let Some(link) = link {
            link.chat
                .into_iter()
                .chain(link.files)
                .for_each(|c| c.close());
        }
        self.fail_downloads(peer);
    }
}

fn send_to(peer: PeerId, link: &Link, json: &str) -> bool {
    let Some(channel) = &link.chat else {
        return false;
    };
    if channel.ready_state() != WebRTCDataChannelState::Open {
        return false;
    }
    match channel.send_string_full(Some(json)) {
        Ok(()) => true,
        Err(err) => {
            tracing::warn!(%peer, "chat message not sent: {err}");
            false
        }
    }
}

/// One file to one person, paced (see the module docs). Ends early if the
/// channel closes.
async fn send_file(
    peer: PeerId,
    id: u32,
    data: glib::Bytes,
    channel: WebRTCDataChannel,
    drained: Arc<Notify>,
    pacer: Arc<Pacer>,
) {
    let start = Instant::now();
    let mut sent: u64 = 0;
    for chunk in data.chunks(FILE_CHUNK_BYTES) {
        loop {
            if channel.ready_state() != WebRTCDataChannelState::Open {
                tracing::info!(%peer, id, sent, "file upload stopped: channel closed");
                return;
            }
            if channel.buffered_amount() <= MAX_BUFFERED {
                break;
            }
            // The signal may come from another thread before we wait: the
            // timeout keeps a lost wake-up from stalling the upload.
            let _ = tokio::time::timeout(Duration::from_millis(50), drained.notified()).await;
        }
        pacer.wait(chunk.len()).await;
        let bytes = glib::Bytes::from_owned(FileChunk::encode(id, chunk));
        if let Err(err) = channel.send_data_full(Some(&bytes)) {
            tracing::warn!(%peer, id, "file upload failed: {err}");
            return;
        }
        sent += chunk.len() as u64;
    }
    tracing::info!(%peer, id, sent, elapsed = ?start.elapsed(), "file sent");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn uploads_share_the_rate() {
        let pacer = Arc::new(Pacer::default());
        let start = Instant::now();
        // Two uploads of 1 MiB each, in chunks, at the same time.
        let upload = |pacer: Arc<Pacer>| async move {
            for _ in 0..64 {
                pacer.wait(16 * 1024).await;
            }
        };
        tokio::join!(upload(pacer.clone()), upload(pacer.clone()));
        let took = start.elapsed().as_secs_f64();
        // 2 MiB at 1 MiB/s: the last chunk starts just before 2 s.
        assert!((1.9..2.0).contains(&took), "took {took} s");
    }

    #[test]
    fn outbox_keeps_the_newest_files() {
        let outbox = Outbox::default();
        let ids: Vec<u32> = (0..OUTBOX_FILES + 2)
            .map(|i| outbox.add(glib::Bytes::from_owned(vec![i as u8])))
            .collect();
        assert_eq!(outbox.get(ids[0]), None);
        assert_eq!(outbox.get(ids[1]), None);
        assert_eq!(
            outbox.get(ids[OUTBOX_FILES + 1]).as_deref(),
            Some(&[(OUTBOX_FILES + 1) as u8][..])
        );
    }

    #[test]
    fn outbox_drops_old_files_past_its_size() {
        let outbox = Outbox::default();
        let big = || glib::Bytes::from_owned(vec![0u8; MAX_FILE_BYTES as usize]);
        let first = outbox.add(big());
        for _ in 0..8 {
            outbox.add(big());
        }
        assert_eq!(outbox.get(first), None);
        assert!(outbox.get(first + 1).is_some());
    }
}
