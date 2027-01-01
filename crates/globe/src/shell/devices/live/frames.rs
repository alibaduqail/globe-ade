//! Simlock's screen stream, from its framing to pictures. Every byte comes from
//! the gateway, so each length is checked before it is trusted.
//!
//! The body is a run of frames: a four-byte big-endian length, then a tag byte
//! and the payload the length covers with it. The tags follow expo serve-sim's
//! stream with Simlock's additions: 1 holds H.264 settings, 2 and 3 a picture,
//! 4 a JPEG still, 5 the size, 6 a sign of life and 7 the lease's end. An MJPEG
//! stream sends each JPEG as a picture.
use image::{DynamicImage, RgbImage};

const BROKEN: &str = "The pool sent a live screen Globe could not read.";
/// Far above a 720-pixel frame at Simlock's bitrates, far below memory trouble.
const MOST_FRAME: usize = 8 << 20;
const MOST_HEAD: usize = 16 << 10;
const MOST_SIDE: u32 = 4096;
const START: [u8; 4] = [0, 0, 0, 1];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::shell::devices) enum Codec {
    H264,
    Mjpeg,
}

impl Codec {
    fn parse(name: &str) -> Option<Self> {
        match name.trim() {
            n if n.eq_ignore_ascii_case("h264") => Some(Self::H264),
            n if n.eq_ignore_ascii_case("mjpeg") => Some(Self::Mjpeg),
            _ => None,
        }
    }
}

/// What the stream's answer said before its body.
#[derive(Debug, PartialEq, Eq)]
pub(in crate::shell::devices) struct Head {
    pub status: u16,
    pub codec: Option<Codec>,
}

/// Reads the status line and headers that `curl --dump-header -` writes ahead
/// of the body. `None` until the blank line arrives; the rest is body. Simlock
/// names the codec in `simlock-stream-codec` and again in the content type.
pub(in crate::shell::devices) fn head(bytes: &[u8]) -> Result<Option<(Head, usize)>, &'static str> {
    let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") else {
        return if bytes.len() > MOST_HEAD {
            Err(BROKEN)
        } else {
            Ok(None)
        };
    };
    let text = std::str::from_utf8(&bytes[..end]).map_err(|_| BROKEN)?;
    let mut lines = text.split("\r\n");
    let status = lines
        .next()
        .filter(|line| line.starts_with("HTTP/"))
        .and_then(|line| line.split(' ').nth(1))
        .and_then(|code| code.parse().ok())
        .ok_or(BROKEN)?;
    let header = |wanted: &str| {
        lines
            .clone()
            .filter_map(|line| line.split_once(':'))
            .find(|(name, _)| name.trim().eq_ignore_ascii_case(wanted))
            .map(|(_, value)| value)
    };
    let typed = |value: &str| {
        let media = value.split(';').next().unwrap_or_default();
        let media = media.trim().to_ascii_lowercase();
        media
            .strip_prefix("application/vnd.simlock.stream+")
            .and_then(Codec::parse)
    };
    let codec = header("simlock-stream-codec")
        .and_then(Codec::parse)
        .or_else(|| header("content-type").and_then(typed));
    Ok(Some((Head { status, codec }, end + 4)))
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::shell::devices) enum Chunk {
    /// An `avcC` record: the decoder settings for the pictures after it.
    Description(Vec<u8>),
    /// One picture: length-prefixed H.264 units, or a JPEG in an MJPEG stream.
    Picture(Vec<u8>),
    /// A JPEG still, shown before the first decoded picture.
    Still(Vec<u8>),
    /// The lease ended, and Simlock's words for why.
    End(&'static str),
}

#[derive(Default)]
pub(in crate::shell::devices) struct Demuxer {
    buffer: Vec<u8>,
}

impl Demuxer {
    /// Adds bytes from the body and returns the whole frames they complete.
    /// Frames with a tag Globe does not use, such as sizes and signs of life,
    /// are skipped: every picture carries its own size.
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<Chunk>, &'static str> {
        self.buffer.extend_from_slice(bytes);
        let mut chunks = Vec::new();
        let mut at = 0;
        while let Some(prefix) = self.buffer.get(at..at + 4) {
            let length = u32::from_be_bytes([prefix[0], prefix[1], prefix[2], prefix[3]]) as usize;
            if length > MOST_FRAME {
                return Err(BROKEN);
            }
            let Some(frame) = self.buffer.get(at + 4..at + 4 + length) else {
                break;
            };
            at += 4 + length;
            let Some((&tag, payload)) = frame.split_first() else {
                continue;
            };
            chunks.push(match tag {
                1 => Chunk::Description(payload.to_vec()),
                2 | 3 => Chunk::Picture(payload.to_vec()),
                4 => Chunk::Still(payload.to_vec()),
                7 => Chunk::End(ending(payload)),
                _ => continue,
            });
        }
        self.buffer.drain(..at);
        Ok(chunks)
    }
}

/// Simlock's `{"reason"}` for a lease that ended, in words for the owner.
pub(in crate::shell::devices) fn ending(payload: &[u8]) -> &'static str {
    #[derive(serde::Deserialize)]
    struct End {
        reason: String,
    }
    let reason = serde_json::from_slice::<End>(payload).map(|end| end.reason);
    match reason.as_deref() {
        Ok("explicit") => "The lease was returned.",
        Ok("expired") => "The lease expired.",
        Ok("killed") => "An operator ended the lease.",
        Ok("idle") => "Simlock ended the lease because the device went unused.",
        Ok("device-lost") => "The pool lost the device.",
        _ => super::LEASE_ENDED,
    }
}

/// H.264 settings from an `avcC` record, for a decoder that reads Annex B.
#[derive(Debug, PartialEq, Eq)]
pub(in crate::shell::devices) struct Avc {
    length: usize,
    /// The parameter sets, each after a start code.
    pub header: Vec<u8>,
}

/// Reads an `avcC` record front to back.
struct Record<'a>(&'a [u8]);

impl<'a> Record<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], &'static str> {
        let (head, tail) = self.0.split_at_checked(n).ok_or(BROKEN)?;
        self.0 = tail;
        Ok(head)
    }

    /// Copies `count` parameter sets, each after a start code.
    fn sets(&mut self, count: usize, into: &mut Vec<u8>) -> Result<(), &'static str> {
        for _ in 0..count {
            let size = self.take(2)?;
            let set = self.take(usize::from(u16::from_be_bytes([size[0], size[1]])))?;
            if set.is_empty() {
                return Err(BROKEN);
            }
            into.extend_from_slice(&START);
            into.extend_from_slice(set);
        }
        Ok(())
    }
}

impl Avc {
    pub fn parse(record: &[u8]) -> Result<Self, &'static str> {
        let mut record = Record(record);
        let fixed = record.take(6)?;
        let length = usize::from(fixed[4] & 0b11) + 1;
        let sequence = usize::from(fixed[5] & 0b1_1111);
        if fixed[0] != 1 || sequence == 0 || length == 3 {
            return Err(BROKEN);
        }
        let mut header = Vec::new();
        record.sets(sequence, &mut header)?;
        let picture = usize::from(record.take(1)?[0]);
        if picture == 0 {
            return Err(BROKEN);
        }
        record.sets(picture, &mut header)?;
        Ok(Self { length, header })
    }

    /// Appends one picture as Annex B: each unit after a start code instead of its length.
    pub fn annex_b(&self, picture: &[u8], out: &mut Vec<u8>) -> Result<(), &'static str> {
        let mut rest = picture;
        if rest.is_empty() {
            return Err(BROKEN);
        }
        while !rest.is_empty() {
            let (size, tail) = rest.split_at_checked(self.length).ok_or(BROKEN)?;
            let size = size.iter().fold(0, |n, b| n << 8 | usize::from(*b));
            let (unit, tail) = tail.split_at_checked(size).ok_or(BROKEN)?;
            if unit.is_empty() {
                return Err(BROKEN);
            }
            out.extend_from_slice(&START);
            out.extend_from_slice(unit);
            rest = tail;
        }
        Ok(())
    }
}

/// Pictures from the decoder, as binary PPM (`P6`) one after another.
#[derive(Default)]
pub(in crate::shell::devices) struct Pictures {
    buffer: Vec<u8>,
}

impl Pictures {
    /// Adds decoder output and returns the newest picture it completes. Older
    /// ones are dropped, since only the latest is shown.
    pub fn push(&mut self, bytes: &[u8]) -> Result<Option<RgbImage>, &'static str> {
        self.buffer.extend_from_slice(bytes);
        let mut newest = None;
        let mut at = 0;
        while let Some((width, height, start)) = ppm_head(&self.buffer[at..])? {
            let size = width as usize * height as usize * 3;
            let Some(pixels) = self.buffer.get(at + start..at + start + size) else {
                break;
            };
            newest = RgbImage::from_raw(width, height, pixels.to_vec());
            at += start + size;
        }
        self.buffer.drain(..at);
        Ok(newest)
    }
}

/// The width, height and header length of a PPM at the start of `bytes`.
fn ppm_head(bytes: &[u8]) -> Result<Option<(u32, u32, usize)>, &'static str> {
    let mut fields = [0u32; 3];
    let mut at = 2;
    match bytes.get(..2) {
        None => return Ok(None),
        Some(b"P6") => {}
        Some(_) => return Err(BROKEN),
    }
    for field in &mut fields {
        let Some(skip) = bytes[at..].iter().position(|b| !b.is_ascii_whitespace()) else {
            return Ok(None);
        };
        at += skip;
        let Some(digits) = bytes[at..].iter().position(|b| !b.is_ascii_digit()) else {
            return Ok(None);
        };
        if digits == 0 || digits > 5 {
            return Err(BROKEN);
        }
        *field = std::str::from_utf8(&bytes[at..at + digits])
            .ok()
            .and_then(|n| n.parse().ok())
            .ok_or(BROKEN)?;
        at += digits;
    }
    let [width, height, depth] = fields;
    match bytes.get(at) {
        None => return Ok(None),
        Some(b) if b.is_ascii_whitespace() => at += 1,
        Some(_) => return Err(BROKEN),
    }
    if depth != 255 || width == 0 || height == 0 || width > MOST_SIDE || height > MOST_SIDE {
        return Err(BROKEN);
    }
    Ok(Some((width, height, at)))
}

/// A JPEG from the stream, with its size checked before it is decoded.
pub(in crate::shell::devices) fn jpeg(bytes: &[u8]) -> Result<DynamicImage, &'static str> {
    use image::{ImageDecoder as _, ImageFormat, ImageReader, Limits};
    use std::io::Cursor;
    let mut reader = ImageReader::with_format(Cursor::new(bytes), ImageFormat::Jpeg);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MOST_SIDE);
    limits.max_image_height = Some(MOST_SIDE);
    limits.max_alloc = Some(96 << 20);
    reader.limits(limits);
    let decoder = reader.into_decoder().map_err(|_| BROKEN)?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 {
        return Err(BROKEN);
    }
    DynamicImage::from_decoder(decoder).map_err(|_| BROKEN)
}

#[cfg(test)]
#[path = "frames_tests.rs"]
pub(in crate::shell::devices) mod tests;
