//! Files in the composer and transcript. Documents keep their original bytes.
//!
//! A picture can come from anywhere, so it counts as hostile. Nothing here
//! trusts its name or what it says about its size, and all of it runs in the
//! background. What is saved is drawn anew from the pixels, so the place and the
//! camera in a photo stay on this computer.
use crate::{files, glyph, open, ui};
use globe_core::session::{
    Picture,
    attachments::{self, AnswerAttachment, MAX_BYTES, Media},
};
pub(crate) use globe_engine::thread::attachment_count as label;
use gpui::{prelude::*, *};
use image::{
    DynamicImage, Frame, ImageDecoder as _, ImageFormat, ImageReader, ImageResult, Limits, Rgba,
    RgbaImage,
    codecs::jpeg::JpegEncoder,
    error::{ImageError, LimitError, LimitErrorKind},
    imageops::{self, FilterType},
};
use rustix::fs::{Mode, OFlags};
use std::{
    fs::{self, File},
    io::{Cursor, Read},
    path::{Path, PathBuf},
    sync::Arc,
};
use uuid::Uuid;

/// Every picture goes to the model again with each later prompt, so a message
/// holds no more than someone can point out in it.
pub(crate) const MOST: usize = attachments::MAX_IMAGES;

pub(crate) fn room_for_image(files: &[Picture]) -> bool {
    files.len() < attachments::MAX_FILES
        && files.iter().filter(|p| p.document.is_none()).count() < MOST
}

/// The largest file that is read.
const LARGEST_FILE: u64 = 64 << 20;
/// How much memory a picture may take while it is unpacked.
const MEMORY: u64 = 512 << 20;
/// The longest side that a Claude model looks at. It scales down what is larger.
/// <https://platform.claude.com/docs/en/build-with-claude/vision>
const LONGEST_SIDE: u32 = 2576;
/// Some services take 5 MB for a picture, in base64, which adds a third.
pub(crate) const LARGEST_SENT: usize = attachments::MAX_IMAGE_BYTES;
/// The longest side of what is drawn, on a display with two pixels for each point.
const SMALL_SIDE: u32 = 640;

const KINDS: &str = "Globe takes PNG, JPEG, GIF, WebP, TIFF and BMP.";

/// Where a picture comes from.
pub(crate) enum Origin {
    File(PathBuf),
    Copied(Vec<u8>),
}

fn known(format: ImageFormat) -> bool {
    use ImageFormat::{Bmp, Gif, Jpeg, Png, Tiff, WebP};
    // An SVG is a program for drawing one, so it isn't here.
    matches!(format, Bmp | Gif | Jpeg | Png | Tiff | WebP)
}

/// Whether the file calls itself a picture. [`prepare`] looks inside.
pub(crate) fn named(path: &Path) -> bool {
    ImageFormat::from_path(path).is_ok_and(known)
}

/// Unpacks a picture and turns it upright.
pub(crate) fn unpack(data: &[u8], format: ImageFormat) -> ImageResult<DynamicImage> {
    let mut reader = ImageReader::with_format(Cursor::new(data), format);
    let mut limits = Limits::default();
    limits.max_alloc = Some(MEMORY);
    reader.limits(limits);
    let mut decoder = reader.into_decoder()?;
    // Not every decoder keeps to the limit, and this is what comes out of it.
    if decoder.total_bytes() > MEMORY {
        let kind = LimitErrorKind::InsufficientMemory;
        return Err(ImageError::Limits(LimitError::from_kind(kind)));
    }
    let turned = decoder.orientation()?;
    let mut picture = DynamicImage::from_decoder(decoder)?;
    picture.apply_orientation(turned);
    Ok(picture)
}

/// The picture as GPUI draws it.
pub(crate) fn drawn(picture: DynamicImage) -> Arc<RenderImage> {
    let mut pixels = picture.into_rgba8();
    for pixel in pixels.pixels_mut() {
        // GPUI wants blue first.
        pixel.0.swap(0, 2);
    }
    Arc::new(RenderImage::new([Frame::new(pixels)]))
}

pub(crate) const LIMIT: &str =
    "Choose up to 100 files, including 10 pictures, totaling at most 30 MiB.";
const INVALID: &str = "Choose a readable, nonempty file with a short filename.";

fn read(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let fd = rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    )
    .map_err(|_| INVALID)?;
    let file = File::from(fd);
    let metadata = file.metadata().map_err(|_| INVALID)?;
    if !metadata.is_file() {
        return Err("This file is too large or isn’t a regular file.".into());
    }
    if metadata.len() == 0 {
        return Err(INVALID.into());
    }
    if metadata.len() > limit {
        return Err(LIMIT.into());
    }
    let mut data = Vec::with_capacity(metadata.len() as usize);
    file.take(metadata.len() + 1)
        .read_to_end(&mut data)
        .map_err(|_| INVALID)?;
    if data.len() as u64 != metadata.len() {
        return Err("This file changed while Globe was reading it. Choose it again.".into());
    }
    Ok(data)
}

pub(crate) struct Prepared {
    pub picture: Picture,
    pub name: String,
    pub data: Vec<u8>,
}

impl Prepared {
    pub fn media(&self) -> Media {
        if self.picture.document.is_some() {
            Media::File
        } else if self.picture.file.ends_with(".jpg") {
            Media::Jpeg
        } else {
            Media::Png
        }
    }
}

pub(crate) fn prepare(origin: Origin) -> Result<Prepared, String> {
    prepare_with_limit(origin, LARGEST_FILE)
}

pub(crate) fn prepare_with_limit(origin: Origin, image_limit: u64) -> Result<Prepared, String> {
    let (stem, name, data) = match origin {
        Origin::File(path) => {
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|name| AnswerAttachment::valid_name(name))
                .ok_or(INVALID)?;
            let image = named(&path);
            let data = read(&path, if image { image_limit } else { MAX_BYTES as u64 })?;
            if !image && image::guess_format(&data).is_err() {
                let id = Uuid::new_v4().to_string();
                let picture = Picture::document(&id, name.to_owned(), data.len()).ok_or(INVALID)?;
                return Ok(Prepared {
                    picture,
                    name: name.to_owned(),
                    data,
                });
            }
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Image");
            (stem.to_owned(), format!("“{name}”"), data)
        }
        Origin::Copied(data) => ("Pasted image".into(), "The copied picture".to_owned(), data),
    };
    if data.len() as u64 > image_limit {
        return Err(LIMIT.into());
    }
    let format = image::guess_format(&data).ok().filter(|kind| known(*kind));
    let Some(format) = format else {
        return Err(format!(
            "{name} isn’t a picture that Globe can read. {KINDS}"
        ));
    };
    let mut picture = unpack(&data, format).map_err(|error| match error {
        ImageError::Limits(_) => format!("{name} is too large. Crop it, or save it smaller."),
        _ => format!("{name} is damaged, or it isn’t a picture. {KINDS}"),
    })?;
    if picture.width().max(picture.height()) > LONGEST_SIDE {
        picture = picture.resize(LONGEST_SIDE, LONGEST_SIDE, FilterType::CatmullRom);
    }
    let (width, height) = (picture.width(), picture.height());
    let failed = |error: &dyn std::fmt::Display| format!("Couldn’t save {name}. {error}");
    let (data, kind) = pack(picture, format == ImageFormat::Jpeg).map_err(|e| failed(&e))?;
    let name = format!("{stem}.{kind}");
    if data.len() > LARGEST_SENT || !AnswerAttachment::valid_name(&name) {
        return Err(LIMIT.into());
    }
    let picture = Picture {
        document: None,
        file: format!("{}.{kind}", Uuid::new_v4()),
        width,
        height,
    };
    Ok(Prepared {
        picture,
        name,
        data,
    })
}

#[cfg(any(test, target_os = "macos"))]
pub(crate) fn add(
    origin: Origin,
    save: impl FnOnce(&str, Vec<u8>) -> Result<(), String>,
) -> Result<Picture, String> {
    let Prepared { picture, data, .. } = prepare(origin)?;
    if picture.document.is_some() {
        return Err(KINDS.into());
    }
    save(&picture.file, data)?;
    Ok(picture)
}

/// A photo stays a JPEG. Anything else becomes a PNG, which keeps small text
/// sharp, unless that is too large to send.
fn pack(picture: DynamicImage, photo: bool) -> ImageResult<(Vec<u8>, &'static str)> {
    let clear = picture.color().has_alpha();
    if !photo {
        let mut data = Vec::new();
        let picture = match clear {
            true => DynamicImage::from(picture.to_rgba8()),
            false => DynamicImage::from(picture.to_rgb8()),
        };
        picture.write_to(&mut Cursor::new(&mut data), ImageFormat::Png)?;
        if data.len() <= LARGEST_SENT {
            return Ok((data, "png"));
        }
    }
    let pixels = match clear {
        true => {
            // Nothing shows through a JPEG.
            let white = Rgba([255; 4]);
            let mut page = RgbaImage::from_pixel(picture.width(), picture.height(), white);
            imageops::overlay(&mut page, &picture.to_rgba8(), 0, 0);
            DynamicImage::from(page).to_rgb8()
        }
        false => picture.to_rgb8(),
    };
    let mut data = Vec::new();
    for quality in [90, 70, 50] {
        data.clear();
        JpegEncoder::new_with_quality(&mut data, quality).encode_image(&pixels)?;
        if data.len() <= LARGEST_SENT {
            break;
        }
    }
    Ok((data, "jpg"))
}

/// A saved picture, unpacked once and kept small. Nothing if its file is gone.
struct Small;

impl Asset for Small {
    type Source = PathBuf;
    type Output = Option<Arc<RenderImage>>;

    fn load(path: PathBuf, cx: &mut App) -> impl Future<Output = Self::Output> + Send + 'static {
        cx.background_executor().spawn(async move {
            let data = fs::read(path).ok()?;
            let picture = unpack(&data, image::guess_format(&data).ok()?).ok()?;
            let picture = match picture.width().max(picture.height()) > SMALL_SIDE {
                true => picture.thumbnail(SMALL_SIDE, SMALL_SIDE),
                false => picture,
            };
            Some(drawn(picture))
        })
    }
}

/// One of several pictures, by its place and size, for a screen reader.
fn called(at: usize, of: usize, picture: &Picture) -> String {
    if let Some(doc) = &picture.document {
        return globe_core::readable::visible(&doc.name).into_owned();
    }
    let Picture { width, height, .. } = picture;
    let place = match of {
        1 => "picture".to_owned(),
        _ => format!("picture {} of {of}", at + 1),
    };
    format!("{place}, {width} by {height} pixels")
}

pub(crate) fn document(name: &str, bytes: usize) -> Div {
    let name = globe_core::readable::visible(name).into_owned();
    div()
        .debug_selector(|| "attachment-document".into())
        .w(px(150.))
        .flex()
        .items_center()
        .gap(px(8.))
        .child(glyph::FILES.draw(px(16.), ui::MUTED))
        .child(
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .flex_col()
                .child(div().truncate().text_size(px(12.)).child(name))
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(ui::MUTED)
                        .child(format!("{} bytes", files::count(bytes))),
                ),
        )
}

/// The picture at this size, as a button that opens it in full.
fn tile(at: usize, of: usize, picture: &Picture, folder: &Path, size: Size<Pixels>) -> ui::Button {
    if let Some(doc) = &picture.document {
        let name = called(at, of, picture);
        let folder = folder.to_owned();
        let file = picture.clone();
        return ui::button(("document", at), name.clone())
            .name(format!("{} · {name}", open::SHOW))
            .tip(format!("{} · {name}", open::SHOW))
            .quiet()
            .h(px(52.))
            .rounded(px(9.))
            .bg(ui::SUNKEN)
            .border_color(ui::BORDER)
            .child(document(&name, doc.size_bytes))
            .acts_on(picture.file.clone())
            .on_click(move |_, _, cx| {
                if let Some(path) = file.document_path(&folder) {
                    let _ = open::start(open::Task::Show(path), cx);
                }
            });
    }
    let gone = || {
        let note = div().size_full().flex().items_center().justify_center();
        let note = note.p(px(4.)).text_center().whitespace_normal();
        note.text_size(px(11.))
            .text_color(ui::MUTED)
            .child(div().w_full().child("Picture is gone"))
    };
    let body = match picture.path(folder) {
        None => gone().into_any_element(),
        Some(path) => {
            let source = move |window: &mut Window, cx: &mut App| {
                let small = window.use_asset::<Small>(&path, cx)?;
                Some(small.ok_or_else(|| ImageCacheError::Asset("gone".into())))
            };
            img(ImageSource::Custom(Arc::new(source)))
                .size_full()
                .rounded(px(8.))
                .object_fit(ObjectFit::Cover)
                .with_fallback(move || gone().into_any_element())
                .into_any_element()
        }
    };
    let name = called(at, of, picture);
    ui::button(("picture", at), "Open the picture")
        .name(format!("Open {name}"))
        .tip("Open")
        .quiet()
        .w(size.width)
        .h(size.height)
        .p_0()
        .rounded(px(9.))
        .overflow_hidden()
        .bg(ui::SUNKEN)
        .border_color(ui::BORDER)
        .child(body)
        .acts_on(picture.path(folder))
        .on_click(|path, _, cx| {
            if let Some(path) = path {
                cx.open_with_system(path);
            }
        })
}

/// The pictures of a prompt in the transcript. Their sizes are known before
/// their files are read, so nothing moves when they appear.
pub(crate) fn shown(pictures: &[Picture], folder: &Path) -> Stateful<Div> {
    let tiles = pictures.iter().enumerate().map(|(at, picture)| {
        let (width, height) = (picture.width.max(1) as f32, picture.height.max(1) as f32);
        let most = if pictures.len() == 1 { 300. } else { 180. };
        let scale = (most / width).min(HEIGHT / height).min(1.);
        // A thin strip still needs room to be pressed.
        let side = |length: f32| px((length * scale).max(44.));
        tile(
            at,
            pictures.len(),
            picture,
            folder,
            size(side(width), side(height)),
        )
    });
    div()
        .id("prompt-pictures")
        .debug_selector(|| "prompt-pictures".into())
        .role(Role::Group)
        .aria_label(label(pictures))
        .max_w(relative(0.9))
        .flex()
        .flex_wrap()
        .justify_end()
        .gap(px(8.))
        .children(tiles)
}

/// The most that a picture takes up in the transcript.
pub(crate) const HEIGHT: f32 = 190.;

/// A picture that waits in the composer, with a button that takes it out.
pub(crate) fn waiting(
    at: usize,
    of: usize,
    picture: &Picture,
    folder: &Path,
    remove: impl Fn(&String, &mut Window, &mut App) + 'static,
) -> Div {
    div()
        .relative()
        .flex_shrink_0()
        .child(tile(at, of, picture, folder, size(px(72.), px(56.))))
        .child(
            div().absolute().top(px(-7.)).right(px(-7.)).child(
                ui::button(("picture-remove", at), "Remove attachment")
                    .name(format!("Remove {}", called(at, of, picture)))
                    .icon(glyph::CLOSE)
                    .size(px(22.))
                    .rounded_full()
                    .bg(ui::CARD)
                    .border_color(ui::BORDER)
                    .acts_on(picture.file.clone())
                    .on_click(remove),
            ),
        )
}

#[cfg(test)]
mod tests;
