//! Profiles: a picture, a banner, a short text about oneself and a colour,
//! kept on each computer (no accounts) and sent to whoever is in the room
//! as a chat message ([`crate::ChatMessage::Profile`]).
//!
//! The pictures are not in the message: it names each one by its SHA-256
//! and its id among the sender's files, and whoever does not have that
//! picture yet asks for it like any other file. Pictures are PNG, JPEG or
//! GIF (animated or not), small enough to decode safely:
//! [`check_profile_image`].

use serde::{Deserialize, Serialize};

use crate::chat::BIDI_CONTROLS;
use crate::image::{ImageFormat, ImageInfo, gif_frames, image_info};

/// Longest text about oneself, in characters.
pub const MAX_BIO_CHARS: usize = 190;
/// Most frames of an animated picture. Memory is not what limits it:
/// gdk-pixbuf keeps a GIF's frames compressed and makes each one when it
/// shows (a 498 × 498 GIF of 200 frames takes about 6 MB while playing);
/// this only stops a file made of thousands of tiny frames.
pub const MAX_ANIMATION_FRAMES: u32 = 2000;

/// Which picture of a profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProfilePart {
    /// The round picture next to the name.
    Avatar,
    /// The wide picture on top of the profile card.
    Banner,
}

impl ProfilePart {
    /// Largest file accepted.
    pub fn max_bytes(self) -> u64 {
        match self {
            // Animated GIFs are heavy; still pictures are made much smaller
            // when chosen.
            Self::Avatar => 10 * 1024 * 1024,
            Self::Banner => 15 * 1024 * 1024,
        }
    }

    /// Largest width and height accepted.
    pub fn max_size(self) -> (u32, u32) {
        match self {
            Self::Avatar => (1024, 1024),
            Self::Banner => (2048, 1024),
        }
    }
}

/// A picture of a profile, as announced: fetch it as the sender's file
/// `id`, then check it is `sha256` (lowercase hex).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileImage {
    pub id: u32,
    pub size: u64,
    pub sha256: String,
}

impl ProfileImage {
    fn valid(&self, part: ProfilePart) -> bool {
        self.valid_up_to(part.max_bytes())
    }

    /// A plausible announcement of a picture of at most `max` bytes.
    pub(crate) fn valid_up_to(&self, max: u64) -> bool {
        self.size > 0
            && self.size <= max
            && self.sha256.len() == 64
            && self
                .sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }

    /// Drops a picture announced with an impossible size or hash.
    pub(crate) fn checked(image: Option<Self>, part: ProfilePart) -> Option<Self> {
        image.filter(|i| i.valid(part))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProfileImageError {
    #[error("not a PNG, JPEG or GIF picture")]
    NotAPicture,
    #[error("file larger than {0} bytes")]
    TooLarge(u64),
    #[error("picture larger than {0}×{1} pixels")]
    TooBig(u32, u32),
    #[error("animation with too many frames")]
    TooLong,
}

/// What [`check_profile_image`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProfileImageInfo {
    pub info: ImageInfo,
    /// More than one frame (only GIFs).
    pub animated: bool,
}

/// Whether `bytes` can be the `part` of a profile: a PNG, JPEG or GIF within
/// the part's limits, and an animation of at most [`MAX_ANIMATION_FRAMES`].
pub fn check_profile_image(
    part: ProfilePart,
    bytes: &[u8],
) -> Result<ProfileImageInfo, ProfileImageError> {
    check_image(bytes, part.max_bytes(), part.max_size())
}

/// Whether `bytes` is a PNG, JPEG or GIF of at most `max_bytes` and
/// `max_w` × `max_h`, and an animation of at most [`MAX_ANIMATION_FRAMES`].
pub(crate) fn check_image(
    bytes: &[u8],
    max_bytes: u64,
    (max_w, max_h): (u32, u32),
) -> Result<ProfileImageInfo, ProfileImageError> {
    let info = image_info(bytes).ok_or(ProfileImageError::NotAPicture)?;
    if info.format == ImageFormat::WebP || !info.fits() {
        return Err(ProfileImageError::NotAPicture);
    }
    if bytes.len() as u64 > max_bytes {
        return Err(ProfileImageError::TooLarge(max_bytes));
    }
    if info.width > max_w || info.height > max_h {
        return Err(ProfileImageError::TooBig(max_w, max_h));
    }
    let frames = match info.format {
        ImageFormat::Gif => gif_frames(bytes).ok_or(ProfileImageError::NotAPicture)?,
        _ => 1,
    };
    if frames > MAX_ANIMATION_FRAMES {
        return Err(ProfileImageError::TooLong);
    }
    Ok(ProfileImageInfo {
        info,
        animated: frames > 1,
    })
}

/// The text about oneself as shown: no control or direction characters
/// (line breaks stay, at most two in a row), trimmed, at most
/// [`MAX_BIO_CHARS`].
pub fn clean_bio(text: &str) -> String {
    let mut out = String::new();
    let mut breaks = 0;
    for c in text.trim().chars() {
        if c == '\n' {
            breaks += 1;
            if breaks > 2 {
                continue;
            }
        } else if c.is_control() || BIDI_CONTROLS.contains(&c) {
            continue;
        } else {
            breaks = 0;
        }
        out.push(c);
    }
    out.chars()
        .take(MAX_BIO_CHARS)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// A colour as `0xRRGGBB`; anything larger is no colour.
pub(crate) fn checked_color(color: Option<u32>) -> Option<u32> {
    color.filter(|c| *c <= 0xff_ff_ff)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        b.extend_from_slice(&w.to_be_bytes());
        b.extend_from_slice(&h.to_be_bytes());
        b.extend_from_slice(&[8, 6, 0, 0, 0]);
        b
    }

    /// A GIF of `w`×`h` with `frames` tiny frames.
    pub(crate) fn gif(w: u16, h: u16, frames: usize) -> Vec<u8> {
        let mut b = b"GIF89a".to_vec();
        b.extend_from_slice(&w.to_le_bytes());
        b.extend_from_slice(&h.to_le_bytes());
        // Global colour table of 2 entries.
        b.extend_from_slice(&[0x80, 0, 0, 0, 0, 0, 255, 255, 255]);
        // Looping (NETSCAPE2.0 extension).
        b.extend_from_slice(b"\x21\xff\x0bNETSCAPE2.0\x03\x01\0\0\0");
        for _ in 0..frames {
            // Graphic control: 10 cs delay.
            b.extend_from_slice(&[0x21, 0xf9, 4, 0, 10, 0, 0, 0]);
            b.extend_from_slice(&[0x2c, 0, 0, 0, 0, 1, 0, 1, 0, 0]);
            b.extend_from_slice(&[2, 2, 0x44, 0x01, 0]);
        }
        b.push(0x3b);
        b
    }

    #[test]
    fn accepts_pictures_within_the_limits() {
        let still = check_profile_image(ProfilePart::Avatar, &png(512, 512)).unwrap();
        assert!(!still.animated);
        let moving = check_profile_image(ProfilePart::Avatar, &gif(256, 256, 30)).unwrap();
        assert!(moving.animated);
        assert!(check_profile_image(ProfilePart::Banner, &png(2048, 1024)).is_ok());
    }

    #[test]
    fn refuses_what_does_not_fit() {
        use ProfileImageError::*;
        let avatar = |b: &[u8]| check_profile_image(ProfilePart::Avatar, b);
        assert_eq!(avatar(b"%PDF-1.7"), Err(NotAPicture));
        assert_eq!(avatar(&png(2048, 512)), Err(TooBig(1024, 1024)));
        assert!(avatar(&gif(1024, 1024, 200)).is_ok());
        assert_eq!(avatar(&gif(8, 8, 2001)), Err(TooLong));
        let mut big = png(100, 100);
        big.resize(10 * 1024 * 1024 + 1, 0);
        assert_eq!(avatar(&big), Err(TooLarge(10 * 1024 * 1024)));
        // A GIF cut in the middle of a frame.
        let cut = gif(100, 100, 2);
        assert_eq!(avatar(&cut[..cut.len() - 4]), Err(NotAPicture));
    }

    #[test]
    fn cleans_the_bio() {
        assert_eq!(clean_bio("  oi\u{202e}\u{7}\n\n\n\ntchau  "), "oi\n\ntchau");
        assert_eq!(clean_bio(&"a".repeat(300)).chars().count(), MAX_BIO_CHARS);
    }

    #[test]
    fn checks_announced_pictures() {
        let ok = ProfileImage {
            id: 3,
            size: 2000,
            sha256: "ab".repeat(32),
        };
        assert!(ok.valid(ProfilePart::Avatar));
        let upper = ProfileImage {
            sha256: "AB".repeat(32),
            ..ok.clone()
        };
        assert!(!upper.valid(ProfilePart::Avatar));
        let huge = ProfileImage {
            size: 12 * 1024 * 1024,
            ..ok.clone()
        };
        assert!(!huge.valid(ProfilePart::Avatar));
        assert!(huge.valid(ProfilePart::Banner));
        assert_eq!(checked_color(Some(0x1_00_00_00)), None);
    }
}
