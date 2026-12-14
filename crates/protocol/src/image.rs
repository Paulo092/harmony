//! Which files the chat shows as pictures: PNG, JPEG, GIF and WebP, told by
//! their first bytes (never by the name), and only up to [`MAX_PIXELS`], so
//! a small file that would unpack into gigabytes of pixels is never
//! decoded.

/// Largest picture shown, in pixels (about 160 MB once decoded).
pub const MAX_PIXELS: u64 = 40_000_000;
/// Longest side shown, in pixels.
pub const MAX_SIDE: u32 = 16_384;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    Jpeg,
    Gif,
    WebP,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageInfo {
    pub format: ImageFormat,
    pub width: u32,
    pub height: u32,
}

impl ImageInfo {
    /// Whether it is small enough to decode and show.
    pub fn fits(&self) -> bool {
        self.width > 0
            && self.height > 0
            && self.width <= MAX_SIDE
            && self.height <= MAX_SIDE
            && u64::from(self.width) * u64::from(self.height) <= MAX_PIXELS
    }
}

/// Format and size of a picture, read from its header; `None` for anything
/// else (or a header cut short).
pub fn image_info(bytes: &[u8]) -> Option<ImageInfo> {
    let (format, (width, height)) = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        (ImageFormat::Png, png_size(bytes)?)
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        (ImageFormat::Jpeg, jpeg_size(bytes)?)
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        (ImageFormat::Gif, (le16(bytes, 6)?, le16(bytes, 8)?))
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        (ImageFormat::WebP, webp_size(bytes)?)
    } else {
        return None;
    };
    Some(ImageInfo {
        format,
        width,
        height,
    })
}

/// How many frames a GIF has, walking its blocks; `None` if it is not a
/// GIF or is cut short inside a block.
pub fn gif_frames(b: &[u8]) -> Option<u32> {
    if !(b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a")) {
        return None;
    }
    let mut at = 13 + color_table(*b.get(10)?);
    let mut frames = 0u32;
    loop {
        // Some GIFs end without their trailer: what came is still shown.
        let Some(&block) = b.get(at) else {
            return (frames > 0).then_some(frames);
        };
        match block {
            // Trailer.
            0x3b => return Some(frames),
            // Extension: label, then sub-blocks.
            0x21 => at = skip_sub_blocks(b, at + 2)?,
            // Image: descriptor (10), local colour table, LZW code size (1),
            // then sub-blocks.
            0x2c => {
                at += 10 + color_table(*b.get(at + 9)?) + 1;
                at = skip_sub_blocks(b, at)?;
                frames += 1;
            }
            _ => return None,
        }
    }
}

/// Bytes of the colour table a GIF's flags byte announces.
fn color_table(flags: u8) -> usize {
    if flags & 0x80 == 0 {
        0
    } else {
        3 << ((flags & 7) + 1)
    }
}

/// Where the sub-blocks starting at `at` end (after their empty one).
fn skip_sub_blocks(b: &[u8], mut at: usize) -> Option<usize> {
    loop {
        let len = usize::from(*b.get(at)?);
        at += 1 + len;
        if len == 0 {
            return Some(at);
        }
    }
}

fn be16(b: &[u8], at: usize) -> Option<u32> {
    let s = b.get(at..at + 2)?;
    Some(u32::from(u16::from_be_bytes([s[0], s[1]])))
}

fn le16(b: &[u8], at: usize) -> Option<u32> {
    let s = b.get(at..at + 2)?;
    Some(u32::from(u16::from_le_bytes([s[0], s[1]])))
}

fn le24(b: &[u8], at: usize) -> Option<u32> {
    let s = b.get(at..at + 3)?;
    Some(u32::from(s[0]) | u32::from(s[1]) << 8 | u32::from(s[2]) << 16)
}

fn png_size(b: &[u8]) -> Option<(u32, u32)> {
    if b.get(12..16)? != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes(b.get(16..20)?.try_into().ok()?);
    let h = u32::from_be_bytes(b.get(20..24)?.try_into().ok()?);
    Some((w, h))
}

/// Walks the markers up to the first frame header (SOFn).
fn jpeg_size(b: &[u8]) -> Option<(u32, u32)> {
    let mut at = 2;
    loop {
        if *b.get(at)? != 0xff {
            return None;
        }
        let marker = *b.get(at + 1)?;
        match marker {
            // Padding.
            0xff => at += 1,
            // Markers without a length.
            0x01 | 0xd0..=0xd8 => at += 2,
            0xc0..=0xcf if !matches!(marker, 0xc4 | 0xc8 | 0xcc) => {
                // Length (2), precision (1), height (2), width (2).
                return Some((be16(b, at + 7)?, be16(b, at + 5)?));
            }
            _ => at += 2 + usize::try_from(be16(b, at + 2)?).ok()?,
        }
    }
}

fn webp_size(b: &[u8]) -> Option<(u32, u32)> {
    match b.get(12..16)? {
        b"VP8 " => {
            // Frame tag (3), start code (3), then 14-bit sizes.
            if b.get(23..26)? != [0x9d, 0x01, 0x2a] {
                return None;
            }
            Some((le16(b, 26)? & 0x3fff, le16(b, 28)? & 0x3fff))
        }
        b"VP8L" => {
            if *b.get(20)? != 0x2f {
                return None;
            }
            let bits = u32::from_le_bytes(b.get(21..25)?.try_into().ok()?);
            Some(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
        }
        b"VP8X" => Some((le24(b, 24)? + 1, le24(b, 27)? + 1)),
        _ => None,
    }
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

    #[test]
    fn reads_png() {
        let info = image_info(&png(640, 480)).unwrap();
        assert_eq!(
            info,
            ImageInfo {
                format: ImageFormat::Png,
                width: 640,
                height: 480
            }
        );
        assert!(info.fits());
        // A decompression bomb: tiny file, 100 000 × 100 000 pixels.
        assert!(!image_info(&png(100_000, 100_000)).unwrap().fits());
        assert!(!image_info(&png(0, 10)).unwrap().fits());
        assert!(!image_info(&png(20_000, 10)).unwrap().fits());
    }

    #[test]
    fn reads_jpeg_after_other_segments() {
        let mut b = vec![0xff, 0xd8];
        // APP0 with a 16-byte segment.
        b.extend_from_slice(&[0xff, 0xe0, 0, 16]);
        b.extend_from_slice(&[0; 14]);
        // SOF2 (progressive): length, precision, height 300, width 400.
        b.extend_from_slice(&[0xff, 0xc2, 0, 17, 8, 0x01, 0x2c, 0x01, 0x90]);
        let info = image_info(&b).unwrap();
        assert_eq!(
            (info.format, info.width, info.height),
            (ImageFormat::Jpeg, 400, 300)
        );
        // The DHT marker (C4) is not a frame header.
        let mut dht = vec![0xff, 0xd8, 0xff, 0xc4, 0, 4, 0, 0];
        dht.extend_from_slice(&[0xff, 0xc0, 0, 17, 8, 0, 10, 0, 20]);
        let info = image_info(&dht).unwrap();
        assert_eq!((info.width, info.height), (20, 10));
    }

    #[test]
    fn reads_gif_and_webp() {
        let gif = b"GIF89a\x40\x01\xf0\x00";
        let info = image_info(gif).unwrap();
        assert_eq!(
            (info.format, info.width, info.height),
            (ImageFormat::Gif, 320, 240)
        );

        let mut vp8x = b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0\0\0\0\0".to_vec();
        vp8x.extend_from_slice(&[0x7f, 0x02, 0x00, 0xdf, 0x01, 0x00]);
        let info = image_info(&vp8x).unwrap();
        assert_eq!(
            (info.format, info.width, info.height),
            (ImageFormat::WebP, 640, 480)
        );

        let mut vp8l = b"RIFF\0\0\0\0WEBPVP8L\0\0\0\0\x2f".to_vec();
        let bits: u32 = 99 | (49 << 14);
        vp8l.extend_from_slice(&bits.to_le_bytes());
        let info = image_info(&vp8l).unwrap();
        assert_eq!((info.width, info.height), (100, 50));
    }

    #[test]
    fn ignores_everything_else() {
        assert_eq!(image_info(b"%PDF-1.7"), None);
        assert_eq!(image_info(b"\x89PNG\r\n\x1a\n"), None);
        assert_eq!(image_info(&[0xff, 0xd8, 0xff, 0xe0, 0, 200]), None);
        assert_eq!(image_info(b""), None);
    }
}
