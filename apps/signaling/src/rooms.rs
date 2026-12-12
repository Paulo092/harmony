//! Room bookkeeping, independent of the WebSocket transport.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use harmony_protocol::{
    ClientMessage, ErrorCode, IceServer, MAX_GUESTS, PeerId, PeerInfo, Role, RoomId, ServerMessage,
    valid_name,
};
use tokio::sync::{Notify, mpsc};

/// Messages one connection may have waiting to be written. A connection
/// that does not read (or sends itself large offers without reading) has its
/// queue fill up, and is closed rather than let the server's memory grow.
pub const QUEUE_MESSAGES: usize = 256;

/// Queue of messages to be written to one connection.
#[derive(Clone)]
pub struct Outbox {
    tx: mpsc::Sender<ServerMessage>,
    full: Arc<Notify>,
}

impl Outbox {
    /// The queue, its reader, and what wakes when the queue is full (the
    /// connection is to be closed).
    pub fn new() -> (Self, mpsc::Receiver<ServerMessage>, Arc<Notify>) {
        let (tx, rx) = mpsc::channel(QUEUE_MESSAGES);
        let full = Arc::new(Notify::new());
        (
            Self {
                tx,
                full: full.clone(),
            },
            rx,
            full,
        )
    }

    pub fn push(&self, msg: ServerMessage) {
        match self.tx.try_send(msg) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(_)) => self.full.notify_one(),
            // The peer is disconnecting; its leave() follows.
            Err(mpsc::error::TrySendError::Closed(_)) => {}
        }
    }
}

#[derive(Default)]
pub struct Rooms {
    rooms: HashMap<RoomId, Room>,
    next_peer: u64,
}

struct Room {
    peers: BTreeMap<PeerId, Peer>,
}

struct Peer {
    name: String,
    role: Role,
    outbox: Outbox,
}

impl Room {
    fn send(&self, to: PeerId, msg: ServerMessage) -> Result<(), ErrorCode> {
        let peer = self.peers.get(&to).ok_or(ErrorCode::UnknownPeer)?;
        peer.outbox.push(msg);
        Ok(())
    }

    fn broadcast(&self, except: PeerId, msg: &ServerMessage) {
        for (id, peer) in &self.peers {
            if *id != except {
                peer.outbox.push(msg.clone());
            }
        }
    }
}

impl Rooms {
    /// Adds a peer, sends it `joined` and tells everyone else `peer-joined`.
    /// A host creates the room; guests can only join an existing one.
    pub fn join(
        &mut self,
        room_id: RoomId,
        role: Role,
        name: &str,
        ice_servers: Vec<IceServer>,
        outbox: Outbox,
    ) -> Result<PeerId, ErrorCode> {
        let Some(name) = valid_name(name) else {
            return Err(ErrorCode::InvalidName);
        };
        match (role, self.rooms.get(&room_id)) {
            (Role::Host, Some(_)) => return Err(ErrorCode::RoomExists),
            (Role::Guest, None) => return Err(ErrorCode::RoomNotFound),
            (Role::Guest, Some(room))
                if room
                    .peers
                    .values()
                    .filter(|p| p.role == Role::Guest)
                    .count()
                    >= MAX_GUESTS =>
            {
                return Err(ErrorCode::RoomFull);
            }
            _ => {}
        }

        self.next_peer += 1;
        let peer_id = PeerId(self.next_peer);
        let room = self.rooms.entry(room_id).or_insert_with(|| Room {
            peers: BTreeMap::new(),
        });
        let peers = room
            .peers
            .iter()
            .map(|(id, p)| PeerInfo {
                peer_id: *id,
                name: p.name.clone(),
                role: p.role,
            })
            .collect();
        outbox.push(ServerMessage::Joined {
            peer_id,
            ice_servers,
            peers,
        });
        room.broadcast(
            peer_id,
            &ServerMessage::PeerJoined {
                peer_id,
                name: name.to_owned(),
            },
        );
        room.peers.insert(
            peer_id,
            Peer {
                name: name.to_owned(),
                role,
                outbox,
            },
        );
        Ok(peer_id)
    }

    /// Removes a peer. When the host leaves, the room is closed for everyone.
    pub fn leave(&mut self, room_id: &RoomId, peer_id: PeerId) {
        let Some(room) = self.rooms.get_mut(room_id) else {
            return;
        };
        let Some(peer) = room.peers.remove(&peer_id) else {
            return;
        };
        if peer.role == Role::Host {
            if let Some(room) = self.rooms.remove(room_id) {
                room.broadcast(
                    peer_id,
                    &ServerMessage::RoomClosed {
                        reason: "host-left".into(),
                    },
                );
            }
        } else {
            room.broadcast(
                peer_id,
                &ServerMessage::PeerLeft {
                    peer_id,
                    name: peer.name,
                },
            );
        }
    }

    /// Forwards a peer-to-peer message, replacing `to` with `from`.
    pub fn relay(
        &self,
        room_id: &RoomId,
        from: PeerId,
        msg: ClientMessage,
    ) -> Result<(), ErrorCode> {
        let room = self.rooms.get(room_id).ok_or(ErrorCode::RoomNotFound)?;
        match msg {
            ClientMessage::Join { .. } => Err(ErrorCode::AlreadyJoined),
            ClientMessage::Offer { to, sdp, stream } => {
                room.send(to, ServerMessage::Offer { from, sdp, stream })
            }
            ClientMessage::Answer { to, sdp, stream } => {
                room.send(to, ServerMessage::Answer { from, sdp, stream })
            }
            ClientMessage::Candidate {
                to,
                candidate,
                sdp_mid,
                sdp_m_line_index,
                stream,
            } => room.send(
                to,
                ServerMessage::Candidate {
                    from,
                    candidate,
                    sdp_mid,
                    sdp_m_line_index,
                    stream,
                },
            ),
            ClientMessage::Watch { to, watching } => {
                room.send(to, ServerMessage::Watch { from, watching })
            }
            ClientMessage::Mute { muted } => {
                room.broadcast(from, &ServerMessage::Mute { from, muted });
                Ok(())
            }
            ClientMessage::Sharing { sharing } => {
                room.broadcast(from, &ServerMessage::Sharing { from, sharing });
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::sync::mpsc::Receiver;

    use super::*;
    use harmony_protocol::MAX_NAME_CHARS;

    fn room() -> RoomId {
        "0123456789abcdef0123456789abcdef".parse().unwrap()
    }

    fn join(
        rooms: &mut Rooms,
        role: Role,
        name: &str,
    ) -> (Result<PeerId, ErrorCode>, Receiver<ServerMessage>) {
        let (outbox, rx, _) = Outbox::new();
        (rooms.join(room(), role, name, Vec::new(), outbox), rx)
    }

    fn drain(rx: &mut Receiver<ServerMessage>) -> Vec<ServerMessage> {
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    #[test]
    fn guest_cannot_create_room() {
        let mut rooms = Rooms::default();
        assert_eq!(
            join(&mut rooms, Role::Guest, "Ana").0,
            Err(ErrorCode::RoomNotFound)
        );
    }

    #[test]
    fn second_host_is_rejected() {
        let mut rooms = Rooms::default();
        join(&mut rooms, Role::Host, "Host").0.unwrap();
        assert_eq!(
            join(&mut rooms, Role::Host, "Other").0,
            Err(ErrorCode::RoomExists)
        );
    }

    #[test]
    fn rejects_bad_names() {
        let mut rooms = Rooms::default();
        assert_eq!(
            join(&mut rooms, Role::Host, "  ").0,
            Err(ErrorCode::InvalidName)
        );
        let long = "x".repeat(MAX_NAME_CHARS + 1);
        assert_eq!(
            join(&mut rooms, Role::Host, &long).0,
            Err(ErrorCode::InvalidName)
        );
        for bad in ["Ana\nAdmin", "Ana\u{202e}ilA"] {
            assert_eq!(
                join(&mut rooms, Role::Host, bad).0,
                Err(ErrorCode::InvalidName)
            );
        }
    }

    #[test]
    fn join_announces_peers() {
        let mut rooms = Rooms::default();
        let (host, mut host_rx) = join(&mut rooms, Role::Host, "Host");
        let host = host.unwrap();
        let (ana, mut ana_rx) = join(&mut rooms, Role::Guest, "Ana");
        let ana = ana.unwrap();

        assert_eq!(
            drain(&mut ana_rx),
            vec![ServerMessage::Joined {
                peer_id: ana,
                ice_servers: Vec::new(),
                peers: vec![PeerInfo {
                    peer_id: host,
                    name: "Host".into(),
                    role: Role::Host
                }],
            }]
        );
        assert_eq!(
            drain(&mut host_rx).last(),
            Some(&ServerMessage::PeerJoined {
                peer_id: ana,
                name: "Ana".into()
            })
        );
    }

    #[test]
    fn room_limits_guests() {
        let mut rooms = Rooms::default();
        let _host = join(&mut rooms, Role::Host, "Host");
        let guests: Vec<_> = (0..MAX_GUESTS)
            .map(|i| join(&mut rooms, Role::Guest, &format!("v{i}")))
            .collect();
        assert!(guests.iter().all(|(r, _)| r.is_ok()));
        assert_eq!(
            join(&mut rooms, Role::Guest, "late").0,
            Err(ErrorCode::RoomFull)
        );
    }

    #[test]
    fn relays_with_sender_id() {
        let mut rooms = Rooms::default();
        let (host, mut host_rx) = join(&mut rooms, Role::Host, "Host");
        let host = host.unwrap();
        let (ana, mut ana_rx) = join(&mut rooms, Role::Guest, "Ana");
        let ana = ana.unwrap();
        drain(&mut host_rx);
        drain(&mut ana_rx);

        rooms
            .relay(
                &room(),
                host,
                ClientMessage::Offer {
                    to: ana,
                    sdp: "v=0".into(),
                    stream: Some(host),
                },
            )
            .unwrap();
        assert_eq!(
            drain(&mut ana_rx),
            vec![ServerMessage::Offer {
                from: host,
                sdp: "v=0".into(),
                stream: Some(host),
            }]
        );

        rooms
            .relay(
                &room(),
                ana,
                ClientMessage::Watch {
                    to: host,
                    watching: true,
                },
            )
            .unwrap();
        assert_eq!(
            drain(&mut host_rx),
            vec![ServerMessage::Watch {
                from: ana,
                watching: true
            }]
        );
        rooms
            .relay(&room(), host, ClientMessage::Sharing { sharing: true })
            .unwrap();
        assert_eq!(
            drain(&mut ana_rx),
            vec![ServerMessage::Sharing {
                from: host,
                sharing: true
            }]
        );
        assert!(drain(&mut host_rx).is_empty());

        rooms
            .relay(&room(), ana, ClientMessage::Mute { muted: true })
            .unwrap();
        assert_eq!(
            drain(&mut host_rx),
            vec![ServerMessage::Mute {
                from: ana,
                muted: true
            }]
        );
        assert!(drain(&mut ana_rx).is_empty());

        assert_eq!(
            rooms.relay(
                &room(),
                ana,
                ClientMessage::Answer {
                    to: PeerId(999),
                    sdp: String::new(),
                    stream: None,
                }
            ),
            Err(ErrorCode::UnknownPeer)
        );
    }

    #[test]
    fn guest_leaving_notifies_others() {
        let mut rooms = Rooms::default();
        let (_, mut host_rx) = join(&mut rooms, Role::Host, "Host");
        let (ana, _ana_rx) = join(&mut rooms, Role::Guest, "Ana");
        let ana = ana.unwrap();
        drain(&mut host_rx);

        rooms.leave(&room(), ana);
        assert_eq!(
            drain(&mut host_rx),
            vec![ServerMessage::PeerLeft {
                peer_id: ana,
                name: "Ana".into()
            }]
        );
    }

    #[test]
    fn host_leaving_closes_room() {
        let mut rooms = Rooms::default();
        let (host, _host_rx) = join(&mut rooms, Role::Host, "Host");
        let (_, mut ana_rx) = join(&mut rooms, Role::Guest, "Ana");
        drain(&mut ana_rx);

        rooms.leave(&room(), host.unwrap());
        assert_eq!(
            drain(&mut ana_rx),
            vec![ServerMessage::RoomClosed {
                reason: "host-left".into()
            }]
        );
        assert_eq!(
            join(&mut rooms, Role::Guest, "Bia").0,
            Err(ErrorCode::RoomNotFound)
        );
    }

    async fn kicked(full: &Notify) -> bool {
        tokio::time::timeout(Duration::ZERO, full.notified())
            .await
            .is_ok()
    }

    #[tokio::test]
    async fn a_peer_that_does_not_read_is_dropped() {
        let offer = |to| ClientMessage::Offer {
            to,
            sdp: "v=0".into(),
            stream: None,
        };
        let mut rooms = Rooms::default();
        let (outbox, _rx, full) = Outbox::new();
        let host = rooms
            .join(room(), Role::Host, "Host", Vec::new(), outbox)
            .unwrap();
        // `joined` took one place; offers to itself fill the rest.
        for _ in 1..QUEUE_MESSAGES {
            rooms.relay(&room(), host, offer(host)).unwrap();
        }
        assert!(!kicked(&full).await, "full queue, nothing lost yet");
        rooms.relay(&room(), host, offer(host)).unwrap();
        assert!(kicked(&full).await, "one more: the connection must close");
    }
}
