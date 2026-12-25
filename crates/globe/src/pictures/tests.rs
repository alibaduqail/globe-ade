use super::{LARGEST_SENT, LONGEST_SIDE, Origin, add, named, unpack};
use globe_core::session::Picture;
use image::{DynamicImage, ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};
use std::{fs, io::Cursor, path::Path};

fn packed(picture: impl Into<DynamicImage>, format: ImageFormat) -> Vec<u8> {
    let mut data = Vec::new();
    let mut out = Cursor::new(&mut data);
    picture.into().write_to(&mut out, format).unwrap();
    data
}

/// What a thread without a link does with the file.
fn keep(folder: &Path) -> impl FnOnce(&str, Vec<u8>) -> Result<(), String> {
    move |file, data| {
        fs::create_dir_all(folder).unwrap();
        fs::write(folder.join(file), data).map_err(|e| e.to_string())
    }
}

fn saved(folder: &Path, data: Vec<u8>) -> (Picture, DynamicImage, u64) {
    let picture = add(Origin::Copied(data), keep(folder)).unwrap();
    let path = picture.path(folder).unwrap();
    let file = fs::metadata(&path).unwrap();
    let format = ImageFormat::from_path(&path).unwrap();
    let image = unpack(&fs::read(path).unwrap(), format).unwrap();
    assert_eq!(
        (picture.width, picture.height),
        (image.width(), image.height())
    );
    (picture, image, file.len())
}

#[test]
fn a_screenshot_stays_sharp_and_a_photo_stays_small() {
    let folder = tempfile::tempdir().unwrap();
    let screen = RgbImage::from_fn(60, 40, |x, y| Rgb([(x * 4) as u8, (y * 6) as u8, 9]));
    for format in [
        ImageFormat::Png,
        ImageFormat::Bmp,
        ImageFormat::Tiff,
        ImageFormat::WebP,
    ] {
        let (picture, image, _) = saved(folder.path(), packed(screen.clone(), format));
        assert!(picture.file.ends_with(".png"), "{format:?}");
        assert_eq!(image.to_rgb8(), screen, "{format:?}");
    }
    let (picture, ..) = saved(folder.path(), packed(screen, ImageFormat::Jpeg));
    assert!(picture.file.ends_with(".jpg"));
    // What was clear stays clear.
    let icon = RgbaImage::from_pixel(8, 8, Rgba([255, 0, 0, 90]));
    let (_, image, _) = saved(folder.path(), packed(icon.clone(), ImageFormat::Png));
    assert_eq!(image.to_rgba8(), icon);
}

#[test]
fn a_picture_is_no_larger_than_a_model_looks_at_or_a_service_takes() {
    let folder = tempfile::tempdir().unwrap();
    let wide = RgbImage::new(LONGEST_SIDE * 2, 100);
    let (picture, ..) = saved(folder.path(), packed(wide, ImageFormat::Png));
    assert_eq!((picture.width, picture.height), (LONGEST_SIDE, 50));

    // Noise, which a PNG can't make smaller.
    let mut seed = 7_u32;
    let noise = RgbImage::from_fn(1400, 1100, |_, _| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        Rgb([(seed >> 8) as u8, (seed >> 16) as u8, (seed >> 24) as u8])
    });
    let (picture, _, size) = saved(folder.path(), packed(noise, ImageFormat::Png));
    assert!(picture.file.ends_with(".jpg"));
    assert!(size <= LARGEST_SENT as u64);
}

/// A photo names the place it was taken at, and nobody sees that it does.
#[test]
fn what_a_photo_says_beside_its_pixels_is_left_out() {
    let folder = tempfile::tempdir().unwrap();
    let mut photo = packed(RgbImage::new(8, 8), ImageFormat::Jpeg);
    let note = b"Exif\0\0secret place";
    let mut part = vec![0xff, 0xe1, 0, note.len() as u8 + 2];
    part.extend(note);
    photo.splice(2..2, part);
    let (picture, ..) = saved(folder.path(), photo);
    let sent = fs::read(picture.path(folder.path()).unwrap()).unwrap();
    assert!(!sent.windows(6).any(|part| part == b"secret"));
}

#[test]
fn what_is_no_picture_is_refused_and_leaves_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let pictures = folder.path().join("pictures");
    let png = packed(RgbImage::new(9, 9), ImageFormat::Png);
    // A few bytes that say they are 60,000 pixels wide and as high.
    let mut bomb = packed(RgbImage::new(1, 1), ImageFormat::Bmp);
    bomb[18..22].copy_from_slice(&60_000_u32.to_le_bytes());
    bomb[22..26].copy_from_slice(&60_000_u32.to_le_bytes());
    for (data, says) in [
        (b"#!/bin/sh".to_vec(), "isn’t a picture"),
        (
            b"<svg xmlns='http://www.w3.org/2000/svg'/>".to_vec(),
            "isn’t a picture",
        ),
        (Vec::new(), "isn’t a picture"),
        (png[..png.len() / 2].to_vec(), "damaged"),
        (bomb, "too large"),
    ] {
        let error = add(Origin::Copied(data), keep(&pictures)).unwrap_err();
        assert!(error.contains(says), "{error}");
    }
    let script = folder.path().join("photo.png");
    fs::write(&script, "#!/bin/sh").unwrap();
    assert!(named(&script) && !named(Path::new("a.svg")) && !named(Path::new("a.rs")));
    let error = add(Origin::File(script), keep(&pictures)).unwrap_err();
    assert!(error.starts_with("“photo.png” isn’t a picture"), "{error}");
    // Reading it would never end.
    let error = add(Origin::File("/dev/zero".into()), keep(&pictures)).unwrap_err();
    assert!(error.contains("too large"), "{error}");
    assert!(!pictures.exists());
}
