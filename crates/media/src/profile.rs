//! Profiles in the room (see `harmony_protocol::ChatMessage::Profile`): our
//! own, announced to whoever the chat reaches, and everyone else's, with
//! their pictures fetched like chat files, checked against their hash and
//! kept by it, so someone who comes back costs nothing.

use std::collections::HashMap;

use gst::glib;
use gstreamer as gst;
use harmony_protocol::{
    Card, ChatMessage, PeerId, ProfileImage, ProfilePart, check_profile_image, clean_bio,
};

use crate::chat::Outbox;

/// A profile, ours or someone's. The pictures are PNG, JPEG or GIF bytes
/// within `harmony_protocol::check_profile_image`'s limits.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Profile {
    pub bio: String,
    /// `0xRRGGBB`.
    pub color: Option<u32>,
    pub avatar: Option<glib::Bytes>,
    pub banner: Option<glib::Bytes>,
    /// The profile as a collectible card (from 1.3; `None` from 1.2).
    pub card: Option<Card>,
}

/// SHA-256 of `data`, lowercase hex.
pub fn sha256(data: &[u8]) -> String {
    glib::compute_checksum_for_data(glib::ChecksumType::Sha256, data)
        .map(|s| s.to_string())
        .unwrap_or_default()
}

/// Our profile as a message, its pictures kept in `outbox` for whoever asks
/// for them. A picture that does not pass the checks is left out.
pub(crate) fn announce(profile: &Profile, outbox: &Outbox) -> ChatMessage {
    let image = |part: ProfilePart, data: &Option<glib::Bytes>| {
        let data = data.as_ref()?;
        if let Err(err) = check_profile_image(part, data) {
            tracing::warn!(?part, "profile picture left out: {err}");
            outbox.pin(part, None);
            return None;
        }
        Some(ProfileImage {
            id: outbox.pin(part, Some(data.clone()))?,
            size: data.len() as u64,
            sha256: sha256(data),
        })
    };
    let avatar = image(ProfilePart::Avatar, &profile.avatar);
    let banner = image(ProfilePart::Banner, &profile.banner);
    if profile.avatar.is_none() {
        outbox.pin(ProfilePart::Avatar, None);
    }
    if profile.banner.is_none() {
        outbox.pin(ProfilePart::Banner, None);
    }
    ChatMessage::profile(
        &profile.bio,
        profile.color,
        avatar,
        banner,
        profile.card.clone(),
    )
}

/// What someone announced.
#[derive(Debug, Clone, Default)]
struct Announced {
    bio: String,
    color: Option<u32>,
    avatar: Option<ProfileImage>,
    banner: Option<ProfileImage>,
    card: Option<Card>,
}

impl Announced {
    fn image(&self, part: ProfilePart) -> Option<&ProfileImage> {
        match part {
            ProfilePart::Avatar => self.avatar.as_ref(),
            ProfilePart::Banner => self.banner.as_ref(),
        }
    }
}

/// A picture to ask someone for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Wanted {
    pub(crate) id: u32,
    pub(crate) size: u64,
}

/// Everyone else's profiles; outlives reconnects.
#[derive(Debug, Default)]
pub(crate) struct Profiles {
    announced: HashMap<PeerId, Announced>,
    /// Pictures received, by hash.
    images: HashMap<String, glib::Bytes>,
    /// Pictures being fetched: (from, their file id) → which one.
    fetching: HashMap<(PeerId, u32), (ProfilePart, String)>,
}

impl Profiles {
    /// `peer` announced their profile: what to show now, as far as known.
    pub(crate) fn announced(&mut self, peer: PeerId, message: ChatMessage) -> Option<Profile> {
        let ChatMessage::Profile {
            bio,
            color,
            avatar,
            banner,
            card,
        } = message
        else {
            return None;
        };
        // Fetches of the pictures they no longer have are answered with
        // "gone"; nothing to undo here.
        self.announced.insert(
            peer,
            Announced {
                bio: clean_bio(&bio),
                color,
                avatar,
                banner,
                card,
            },
        );
        self.profile(peer)
    }

    /// `peer`'s profile with the pictures we have.
    pub(crate) fn profile(&self, peer: PeerId) -> Option<Profile> {
        let announced = self.announced.get(&peer)?;
        let have = |image: &Option<ProfileImage>| {
            image
                .as_ref()
                .and_then(|i| self.images.get(&i.sha256))
                .cloned()
        };
        Some(Profile {
            bio: announced.bio.clone(),
            color: announced.color,
            avatar: have(&announced.avatar),
            banner: have(&announced.banner),
            card: announced.card.clone(),
        })
    }

    /// Whether we have every picture `peer` announced.
    pub(crate) fn complete(&self, peer: PeerId) -> bool {
        self.announced.get(&peer).is_some_and(|announced| {
            [ProfilePart::Avatar, ProfilePart::Banner]
                .into_iter()
                .filter_map(|part| announced.image(part))
                .all(|i| self.images.contains_key(&i.sha256))
        })
    }

    /// Pictures of `peer` we lack and are not fetching yet.
    pub(crate) fn missing(&self, peer: PeerId) -> Vec<Wanted> {
        let Some(announced) = self.announced.get(&peer) else {
            return Vec::new();
        };
        [ProfilePart::Avatar, ProfilePart::Banner]
            .into_iter()
            .filter_map(|part| announced.image(part))
            .filter(|i| {
                !self.images.contains_key(&i.sha256) && !self.fetching.contains_key(&(peer, i.id))
            })
            .map(|i| Wanted {
                id: i.id,
                size: i.size,
            })
            .collect()
    }

    /// We asked `peer` for their file `id`, a picture of their profile.
    pub(crate) fn fetching(&mut self, peer: PeerId, id: u32) {
        let Some(announced) = self.announced.get(&peer) else {
            return;
        };
        for part in [ProfilePart::Avatar, ProfilePart::Banner] {
            if let Some(image) = announced.image(part).filter(|i| i.id == id) {
                self.fetching
                    .insert((peer, id), (part, image.sha256.clone()));
            }
        }
    }

    /// Whether `peer`'s file `id` is one of the pictures we are fetching.
    pub(crate) fn is_fetching(&self, peer: PeerId, id: u32) -> bool {
        self.fetching.contains_key(&(peer, id))
    }

    /// A picture arrived: kept if it is what was announced. Returns the
    /// profile to show now.
    pub(crate) fn arrived(&mut self, peer: PeerId, id: u32, data: glib::Bytes) -> Option<Profile> {
        let (part, hash) = self.fetching.remove(&(peer, id))?;
        if sha256(&data) != hash {
            tracing::warn!(%peer, ?part, "profile picture does not match its hash");
            return None;
        }
        if let Err(err) = check_profile_image(part, &data) {
            tracing::warn!(%peer, ?part, "profile picture refused: {err}");
            return None;
        }
        self.images.insert(hash, data);
        self.profile(peer)
    }

    /// The fetch of `peer`'s file `id` failed; `true` if it was a picture.
    pub(crate) fn failed(&mut self, peer: PeerId, id: u32) -> bool {
        self.fetching.remove(&(peer, id)).is_some()
    }

    /// `peer` left: their announcement goes (they send it again when they
    /// come back); the pictures stay, for that.
    pub(crate) fn forget(&mut self, peer: PeerId) {
        self.announced.remove(&peer);
        self.fetching.retain(|(from, _), _| *from != peer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A one-frame GIF of 2×2.
    fn gif() -> glib::Bytes {
        let mut b = b"GIF89a\x02\0\x02\0\x80\0\0\0\0\0\xff\xff\xff".to_vec();
        b.extend_from_slice(&[0x2c, 0, 0, 0, 0, 2, 0, 2, 0, 0, 2, 2, 0x44, 0x01, 0, 0x3b]);
        glib::Bytes::from_owned(b)
    }

    #[test]
    fn announces_and_receives_a_profile() {
        let outbox = Outbox::default();
        let ours = Profile {
            bio: " oi ".into(),
            color: Some(0x3dd68c),
            avatar: Some(gif()),
            banner: None,
            card: Some(Card {
                id: "c4".repeat(16),
                number: Some(42),
                holo: harmony_protocol::Holo::Lines,
                keep: true,
            }),
        };
        let message = announce(&ours, &outbox);
        let ChatMessage::Profile {
            avatar: Some(avatar),
            banner,
            ..
        } = &message
        else {
            panic!("unexpected {message:?}");
        };
        assert_eq!(*banner, None);
        assert_eq!(avatar.sha256, sha256(&gif()));
        assert_eq!(outbox.get(avatar.id).as_deref(), Some(&gif()[..]));

        // On the other side.
        let peer = PeerId(4);
        let mut profiles = Profiles::default();
        let shown = profiles.announced(peer, message.clone()).unwrap();
        assert!(!profiles.complete(peer));
        assert_eq!(shown.bio, "oi");
        assert_eq!(shown.card, ours.card);
        assert_eq!(shown.avatar, None);
        let wanted = profiles.missing(peer);
        assert_eq!(
            wanted,
            [Wanted {
                id: avatar.id,
                size: avatar.size
            }]
        );
        profiles.fetching(peer, avatar.id);
        assert!(profiles.missing(peer).is_empty());
        assert!(profiles.is_fetching(peer, avatar.id));

        // Something else under that id is refused.
        let wrong = glib::Bytes::from_static(b"GIF89a\x02\0\x02\0");
        assert_eq!(profiles.arrived(peer, avatar.id, wrong), None);
        assert_eq!(profiles.missing(peer).len(), 1);
        profiles.fetching(peer, avatar.id);
        let shown = profiles.arrived(peer, avatar.id, gif()).unwrap();
        assert_eq!(shown.avatar, Some(gif()));
        assert!(profiles.complete(peer));

        // Back after leaving: the picture is already here.
        profiles.forget(peer);
        assert_eq!(profiles.profile(peer), None);
        let shown = profiles.announced(peer, message).unwrap();
        assert_eq!(shown.avatar, Some(gif()));
        assert!(profiles.missing(peer).is_empty());
    }

    #[test]
    fn a_new_picture_replaces_the_old_one_in_the_outbox() {
        let outbox = Outbox::default();
        let mut ours = Profile {
            avatar: Some(gif()),
            ..Profile::default()
        };
        let first = announce(&ours, &outbox);
        let ChatMessage::Profile {
            avatar: Some(old), ..
        } = first
        else {
            panic!("no avatar");
        };
        ours.avatar = None;
        let second = announce(&ours, &outbox);
        let ChatMessage::Profile { avatar, .. } = second else {
            panic!("not a profile");
        };
        assert_eq!(avatar, None);
        assert_eq!(outbox.get(old.id), None);
    }
}
