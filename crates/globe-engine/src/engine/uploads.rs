use globe_core::session::attachments::{MAX_BYTES, MAX_IMAGE_BYTES};
use image::{
    DynamicImage, ImageDecoder, ImageFormat, Limits, codecs::jpeg::JpegDecoder,
    codecs::png::PngDecoder,
};
use std::io::Cursor;

const MAX_SIDE: u32 = 2576;
const MAX_DECODED_BYTES: u64 = 32 << 20;

/// The paired host and a thread's local MCP upload both store the original bytes.
/// Reject mismatched file types and bound the cost of decoding before staging.
pub fn upload_dimensions(name: &str, mime: &str, data: &[u8]) -> Option<(u32, u32)> {
    let limit = if mime == "application/octet-stream" {
        MAX_BYTES
    } else {
        MAX_IMAGE_BYTES
    };
    if !(1..=limit).contains(&data.len()) {
        return None;
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_DECODED_BYTES);
    let input = Cursor::new(data);
    // The decoders may accept truncated files once the last row is read.
    let (width, height) = match (mime, image::guess_format(data)) {
        ("application/octet-stream", Err(_))
            if !matches!(
                ImageFormat::from_path(name),
                Ok(ImageFormat::Png
                    | ImageFormat::Jpeg
                    | ImageFormat::Gif
                    | ImageFormat::WebP
                    | ImageFormat::Bmp
                    | ImageFormat::Tiff)
            ) =>
        {
            (0, 0)
        }
        ("image/png", Ok(ImageFormat::Png)) if data.ends_with(b"\0\0\0\0IEND\xae\x42\x60\x82") => {
            let decoder = PngDecoder::with_limits(input, limits).ok()?;
            if decoder.is_apng().ok()? {
                return None;
            }
            pixels(decoder)?
        }
        ("image/jpeg", Ok(ImageFormat::Jpeg)) if data.ends_with(b"\xff\xd9") => {
            let mut decoder = JpegDecoder::new(input).ok()?;
            decoder.set_limits(limits).ok()?;
            pixels(decoder)?
        }
        _ => return None,
    };
    Some((width, height))
}

fn pixels(decoder: impl ImageDecoder) -> Option<(u32, u32)> {
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 || decoder.total_bytes() > MAX_DECODED_BYTES {
        return None;
    }
    DynamicImage::from_decoder(decoder).ok()?;
    Some((width, height))
}
