//! What Globe shows of a file: its text, its picture, or why it shows neither.
use super::count;
use gpui::RenderImage;
use image::{DynamicImage, Frame, ImageDecoder as _, ImageFormat, ImageReader, Limits};
use rustix::fs::{Mode, OFlags, open, openat};
use std::{
    fs::{self, File},
    io::{self, Cursor, Read},
    path::{Component, Path, PathBuf},
    sync::Arc,
};

const MAX_TEXT: usize = 4 * 1024 * 1024;
/// Text whose lines are this long is data or packed code, and slow to lay out.
const LONG_LINE: usize = 10_000;
const MAX_PACKED: usize = 128 * 1024;
const MAX_PICTURE: u64 = 64 * 1024 * 1024;
/// How much memory a picture may take while it is unpacked.
const MAX_PIXELS: u64 = 512 * 1024 * 1024;
/// Larger pictures are made smaller. Every graphics card takes this size.
const MAX_SIDE: u32 = 4096;

pub(crate) enum Content {
    Text(String),
    Picture {
        image: Arc<RenderImage>,
        /// Whether something behind it shows through.
        clear: bool,
    },
    /// Why nothing is shown.
    Nothing(String),
}

pub(crate) struct Preview {
    pub content: Content,
    /// The size of the file, and how much of it is shown.
    pub note: String,
    /// Whether more of the file is not shown.
    pub cut: bool,
}

// Walk descriptors instead of reopening a canonical path. Even a directory changed
// into a symlink after scanning must not redirect a preview outside the checkout.
pub(crate) fn open_relative(root: &Path, path: &Path) -> io::Result<File> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let mut dir = open(root, flags | OFlags::DIRECTORY, Mode::empty())?;
    let mut components = path.components().peekable();
    while let Some(Component::Normal(name)) = components.next() {
        if components.peek().is_none() {
            let file = File::from(openat(&dir, name, flags, Mode::empty())?);
            if file.metadata()?.is_file() {
                return Ok(file);
            }
            break;
        }
        dir = openat(&dir, name, flags | OFlags::DIRECTORY, Mode::empty())?;
    }
    Err(io::Error::other(
        "Choose a regular file inside this folder.",
    ))
}

/// The first bytes of a file inside the folder, if no link leads out of it.
pub(crate) fn start(root: &Path, path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    open_relative(root, path)?.take(4).read_to_end(&mut bytes)?;
    Ok(bytes)
}

pub(crate) fn preview(root: &Path, relative: &Path) -> Result<Preview, String> {
    read(root, relative).map_err(|e| format!("Couldn’t open the file. {e}"))
}

/// Links are not followed, but one that stays in the project is as good as the
/// file it leads to.
fn follow(root: &Path, link: &Path) -> Option<Result<PathBuf, String>> {
    let target = fs::read_link(root.join(link)).ok()?;
    let real = root.canonicalize().ok()?;
    let place = root.join(link).canonicalize();
    let inside = place.as_ref().ok().and_then(|p| p.strip_prefix(&real).ok());
    let named = target.display();
    Some(match (&place, inside) {
        (_, Some(inside)) if !root.join(inside).is_dir() => Ok(inside.to_owned()),
        (_, Some(_)) => Err(format!(
            "This is a link to the folder {named} in this project."
        )),
        (Ok(_), None) => Err(format!(
            "This is a link to {named}, which is outside this project."
        )),
        (Err(_), None) => Err(format!("This is a link to {named}, which isn’t there.")),
    })
}

fn read(root: &Path, relative: &Path) -> io::Result<Preview> {
    match follow(root, relative) {
        Some(Err(why)) => {
            return Ok(Preview {
                content: Content::Nothing(why),
                note: String::new(),
                cut: false,
            });
        }
        Some(Ok(target)) => return read(root, &target),
        None => {}
    }
    let mut file = open_relative(root, relative)?;
    let size = file.metadata()?.len();
    if let Some(format) = picture(relative) {
        if size > MAX_PICTURE {
            return Ok(Preview {
                content: Content::Nothing("This picture is too large to show here.".into()),
                note: bytes(size),
                cut: false,
            });
        }
        let mut data = Vec::new();
        file.read_to_end(&mut data)?;
        return Ok(match unpack(&data, format) {
            Ok((picture, [width, height])) => Preview {
                note: format!("{width} × {height}  ·  {}", bytes(size)),
                content: picture,
                cut: false,
            },
            Err(_) => Preview {
                content: Content::Nothing("This picture is damaged, or it isn’t a picture.".into()),
                note: bytes(size),
                cut: false,
            },
        });
    }
    let mut data = Vec::new();
    file.take(MAX_TEXT as u64 + 1).read_to_end(&mut data)?;
    if data.contains(&0) {
        return Ok(Preview {
            content: Content::Nothing(
                "Globe shows text and pictures. This file is neither.".into(),
            ),
            note: bytes(size),
            cut: false,
        });
    }
    let packed = data
        .split(|byte| *byte == b'\n')
        .any(|line| line.len() > LONG_LINE);
    let most = if packed { MAX_PACKED } else { MAX_TEXT };
    let cut = data.len() > most;
    if cut {
        data.truncate(most);
        // Half a line could be taken for a whole one.
        if let Some(end) = data.iter().rposition(|byte| *byte == b'\n') {
            data.truncate(end);
        }
    }
    let (text, latin) = match String::from_utf8(data) {
        Ok(text) => (text, false),
        Err(error) if cut && error.utf8_error().error_len().is_none() => {
            let end = error.utf8_error().valid_up_to();
            let whole = String::from_utf8_lossy(&error.as_bytes()[..end]);
            (whole.into_owned(), false)
        }
        // Older programs still write one byte for each letter.
        Err(error) => (error.as_bytes().iter().map(|b| *b as char).collect(), true),
    };
    let lines = text.lines().count();
    let name = if lines == 1 { "line" } else { "lines" };
    let mut note = match cut {
        true => format!("Only the first {} {name} of {}", count(lines), bytes(size)),
        false => format!("{} {name}  ·  {}", count(lines), bytes(size)),
    };
    if latin {
        note.push_str("  ·  read as Latin-1");
    }
    Ok(Preview {
        content: Content::Text(text),
        note,
        cut,
    })
}

/// The kinds of picture that are only pixels. An SVG is a program for drawing
/// one: it can name other files and ask for any amount of memory, so it shows
/// as text and opens in the browser.
fn picture(path: &Path) -> Option<ImageFormat> {
    let format = ImageFormat::from_path(path).ok()?;
    use ImageFormat::{Gif, Jpeg, Png, WebP};
    matches!(format, Gif | Jpeg | Png | WebP).then_some(format)
}

fn unpack(data: &[u8], format: ImageFormat) -> image::ImageResult<(Content, [u32; 2])> {
    let mut reader = ImageReader::with_format(Cursor::new(data), format);
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_PIXELS);
    reader.limits(limits);
    let mut decoder = reader.into_decoder()?;
    let turned = decoder.orientation()?;
    let mut picture = DynamicImage::from_decoder(decoder)?;
    picture.apply_orientation(turned);
    let size = [picture.width(), picture.height()];
    if size.iter().any(|side| *side > MAX_SIDE) {
        picture = picture.thumbnail(MAX_SIDE, MAX_SIDE);
    }
    let mut pixels = picture.into_rgba8();
    let clear = pixels.pixels().any(|pixel| pixel.0[3] < 255);
    for pixel in pixels.pixels_mut() {
        // GPUI wants blue first.
        pixel.0.swap(0, 2);
    }
    let image = Arc::new(RenderImage::new([Frame::new(pixels)]));
    Ok((Content::Picture { image, clear }, size))
}

/// The size of a file as people read it.
fn bytes(size: u64) -> String {
    let mut size = size as f64;
    for unit in ["bytes", "KB", "MB", "GB"] {
        if size < 1000. || unit == "GB" {
            let digits = usize::from(unit != "bytes" && size < 10.);
            return format!("{size:.digits$} {unit}");
        }
        size /= 1000.;
    }
    unreachable!("the last unit returns")
}
