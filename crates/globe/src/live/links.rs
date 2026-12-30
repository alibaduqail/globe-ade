//! Where the links and pictures of a reply lead.
//!
//! The agent wrote them, or whatever it read did. So only an address of the web or of mail leaves
//! Globe, a path only opens in the thread's folder, and an address that the link hides behind
//! another one is shown first.
use super::{Live, Shown};
use crate::{
    files,
    press::Fixed,
    shell::prompt_links::LocalThread,
    ui::{self, button},
};
use globe_core::{readable::visible, session::BlockId};
use gpui::{prelude::*, *};
use std::{
    io::{Cursor, Read},
    path::{Component, Path, PathBuf},
    sync::Arc,
};

/// The user clicked the path of a file, from the thread's folder.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct OpenFile {
    pub path: PathBuf,
    /// Counted from 1.
    pub line: Option<usize>,
}

impl OpenFile {
    pub(crate) fn from_link(address: &str, folder: &Path) -> Option<Self> {
        match Target::of(address, folder)? {
            Target::File(file) => Some(file),
            Target::Away(_) | Target::Local(_) => None,
        }
    }
}

impl EventEmitter<OpenFile> for Live {}
impl EventEmitter<LocalThread> for Live {}

/// Where a click goes.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Target {
    Away(SharedString),
    Local(LocalThread),
    File(OpenFile),
}

impl Target {
    /// Nothing for an address that Globe doesn't open.
    pub fn of(address: &str, folder: &Path) -> Option<Self> {
        if visible(address) != address || address.contains(['\n', '\t']) {
            return None;
        }
        let scheme = address.split_once(':').filter(|(name, rest)| {
            let is_line = rest.starts_with(|c: char| c.is_ascii_digit());
            let in_scheme = |c: char| c.is_ascii_alphanumeric() || "+-.".contains(c);
            !is_line && name.starts_with(char::is_alphabetic) && name.chars().all(in_scheme)
        });
        match scheme.map(|(name, rest)| (name.to_ascii_lowercase(), rest)) {
            None => Self::file(address, folder),
            Some((name, rest)) => match (name.as_str(), rest.strip_prefix("//")) {
                ("http" | "https", Some(rest)) if !host(rest).is_empty() => {
                    Some(Self::Away(address.to_owned().into()))
                }
                ("mailto", None) => Some(Self::Away(address.to_owned().into())),
                ("globe", Some(_)) => LocalThread::parse(address).map(Self::Local),
                ("file", Some(path)) if path.starts_with('/') => Self::file(path, folder),
                _ => None,
            },
        }
    }

    fn file(address: &str, folder: &Path) -> Option<Self> {
        let (path, line) = with_line(address);
        let path = decoded(path)?;
        let path = Path::new(&path);
        let path = match path.is_absolute() {
            true => path.strip_prefix(folder).ok()?,
            false => path,
        };
        let mut inside = PathBuf::new();
        for part in path.components() {
            match part {
                Component::Normal(part) => inside.push(part),
                Component::CurDir => {}
                _ => return None,
            }
        }
        let is_file = !inside.as_os_str().is_empty() && !address.ends_with('/');
        let path = inside;
        is_file.then_some(Self::File(OpenFile { path, line }))
    }

    pub fn is_picture(&self) -> bool {
        matches!(self, Self::File(file) if format(&file.path).is_some())
    }

    /// What the reader sees beside the pointer.
    fn told(&self) -> SharedString {
        match self {
            Self::Away(address) => address.clone(),
            Self::Local(target) => match target.turn {
                Some(turn) => format!("Review turn {turn} in {}", target.thread).into(),
                None => format!("Review thread {}", target.thread).into(),
            },
            Self::File(OpenFile { path, line }) => match line {
                Some(line) => format!("Open {} at line {line}", path.display()).into(),
                None => format!("Open {}", path.display()).into(),
            },
        }
    }
}

/// Splits `src/store.ts:12:5`, `src/store.ts:12-20` and `src/store.ts#L12`.
fn with_line(address: &str) -> (&str, Option<usize>) {
    let number = |text: &str| {
        let digits = text.bytes().take_while(u8::is_ascii_digit).count();
        text[..digits].parse().ok().filter(|line| *line > 0)
    };
    if let Some((path, place)) = address.split_once('#') {
        return (path, place.strip_prefix(['L', 'l']).and_then(number));
    }
    match address.split_once(':') {
        Some((path, place)) if number(place).is_some() => (path, number(place)),
        _ => (address, None),
    }
}

/// Turns `%20` back into a space.
fn decoded(path: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(path.len());
    let mut rest = path.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        let hex = after.get(..2).and_then(|hex| std::str::from_utf8(hex).ok());
        match hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
            Some(decoded) if byte == b'%' => {
                bytes.push(decoded);
                rest = &after[2..];
            }
            _ => {
                bytes.push(byte);
                rest = after;
            }
        }
    }
    let path = String::from_utf8(bytes).ok()?;
    (visible(&path) == path).then_some(path)
}

/// Whether code in a sentence is the path of a file, and not `loaf.left` or `and/or`.
pub(super) fn names_file(code: &str) -> bool {
    const KNOWN: &[&str] = &[
        "bash", "c", "cc", "cfg", "conf", "cpp", "cs", "css", "csv", "dart", "ex", "exs", "gif",
        "go", "gradle", "h", "hpp", "html", "ini", "ipynb", "java", "jpeg", "jpg", "js", "json",
        "jsonl", "jsx", "kt", "less", "lock", "lua", "md", "mdx", "mjs", "mts", "php", "plist",
        "png", "proto", "py", "rb", "rs", "scala", "scss", "sh", "sql", "svelte", "svg", "swift",
        "tf", "toml", "ts", "tsx", "txt", "vue", "webp", "xml", "yaml", "yml", "zig", "zsh",
    ];
    let (path, _) = with_line(code);
    let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
    let odd = |c: char| c.is_whitespace() || "\\`<>|*?\"'{}$,;=&^!".contains(c);
    let Some((stem, kind)) = name.rsplit_once('.') else {
        return false;
    };
    let plausible = !kind.is_empty()
        && kind.len() <= 10
        && kind.starts_with(|c: char| c.is_ascii_alphabetic())
        && kind.chars().all(|c| c.is_ascii_alphanumeric());
    let known = KNOWN.contains(&kind) && !stem.is_empty();
    !path.contains(odd) && !path.contains("//") && if folder.is_empty() { known } else { plausible }
}

fn host(after_scheme: &str) -> &str {
    let end = after_scheme.find(['/', '?', '#', '\\']);
    &after_scheme[..end.unwrap_or(after_scheme.len())]
}

/// Whether an address is written so that it can pass for another one.
pub(super) fn is_disguised(address: &str) -> bool {
    let Some((_, rest)) = address.split_once("://") else {
        return false;
    };
    let host = host(rest);
    !host.is_ascii() || host.contains(['@', '%']) || host.contains("xn--") || rest.contains('\\')
}

/// Whether the words of a link show an address, and not the one that it leads to.
pub(super) fn says_another(words: &str, address: &str) -> bool {
    fn bare(address: &str) -> String {
        let address = address.to_ascii_lowercase();
        let after = |text: &str, start: &str| text.strip_prefix(start).map(str::to_owned);
        let starts = ["https://", "http://", "mailto:"];
        let rest = starts.iter().find_map(|start| after(&address, start));
        let rest = rest.unwrap_or(address);
        let rest = after(&rest, "www.").unwrap_or(rest);
        rest.trim_end_matches('/').to_owned()
    }
    let leads = bare(address);
    let differs = |word: &str| {
        let word = word.trim_matches(|c: char| ".,;:!?…\"'*_~".contains(c));
        let shown = bare(word);
        let name = shown.split(['/', '?', '#', ':']).next().unwrap_or_default();
        let ending = name.rsplit_once('.').map(|(_, ending)| ending);
        let is_address = word.contains("://")
            || word.starts_with("www.")
            || word.contains('@') && ending.is_some()
            || !names_file(name)
                && ending.is_some_and(|e| e.len() > 1 && e.chars().all(char::is_alphabetic));
        // Shown shorter than it is, an address is still the same one.
        let rest = leads.strip_prefix(&shown);
        is_address && !rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(['/', '?', '#']))
    };
    let mut words = words.split(|c: char| c.is_whitespace() || "()[]<>`".contains(c));
    is_disguised(address) || words.any(differs)
}

/// The biggest picture that a reply shows, in bytes and in pixels.
const PICTURE_BYTES: u64 = 20 * 1024 * 1024;
const PICTURE_PIXELS: u64 = 40_000_000;

fn format(path: &Path) -> Option<ImageFormat> {
    let kind = path.extension()?.to_str()?.to_ascii_lowercase();
    match kind.as_str() {
        "png" => Some(ImageFormat::Png),
        "jpg" | "jpeg" => Some(ImageFormat::Jpeg),
        "gif" => Some(ImageFormat::Gif),
        "webp" => Some(ImageFormat::Webp),
        _ => None,
    }
}

/// A picture of the project, read in the background.
struct Picture;

/// The folder, the file in it, and the reply that shows it. An agent often draws a chart again
/// under the same name.
type Place = (PathBuf, PathBuf, BlockId);

impl Asset for Picture {
    type Source = Place;
    type Output = Result<Arc<Image>, ImageCacheError>;

    #[expect(
        clippy::manual_async_fn,
        reason = "an `async fn` would hold the app, which can't go to another thread"
    )]
    fn load(
        (folder, path, _): Place,
        _: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        async move { read(&folder, &path).map_err(|why| ImageCacheError::Asset(why.into())) }
    }
}

fn read(folder: &Path, path: &Path) -> Result<Arc<Image>, String> {
    let format = format(path).ok_or("Globe can't show this kind of picture.")?;
    let mut bytes = Vec::new();
    files::preview::open_relative(folder, path)
        .and_then(|file| file.take(PICTURE_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|why| why.to_string())?;
    let size = image::ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()
        .map_err(|why| why.to_string())?
        .into_dimensions()
        .map_err(|why| why.to_string())?;
    if bytes.len() as u64 > PICTURE_BYTES || u64::from(size.0) * u64::from(size.1) > PICTURE_PIXELS
    {
        return Err("This picture is too big to show here.".into());
    }
    Ok(Arc::new(Image::from_bytes(format, bytes)))
}

/// Loads the picture at `address` if it is a file of the project, and nothing else.
pub(super) fn picture(address: &str, folder: &Path, reply: BlockId) -> ImageSource {
    let place = match Target::of(address, folder) {
        Some(target @ Target::File(_)) if target.is_picture() => match target {
            Target::File(file) => Some((folder.to_owned(), file.path, reply)),
            Target::Away(_) | Target::Local(_) => None,
        },
        _ => None,
    };
    ImageSource::Custom(Arc::new(move |window, cx| {
        let Some(place) = &place else {
            return Some(Err(ImageCacheError::Asset(
                "Not a file of this project.".into(),
            )));
        };
        match window.use_asset::<Picture>(place, cx)? {
            Ok(image) => image.use_render_image(window, cx).map(Ok),
            Err(why) => Some(Err(why)),
        }
    }))
}

/// An address that the reader has to see before it opens.
pub(super) struct Asked(SharedString);

impl Live {
    /// The words beside the pointer over a link.
    pub(super) fn link_tip(folder: &Path, address: &str) -> SharedString {
        match Target::of(address, folder) {
            Some(target) => visible(&target.told()).into_owned().into(),
            None => SharedString::default(),
        }
    }

    /// The mouse button came up at `up` over a link in `row`.
    pub(super) fn click_link(
        &mut self,
        row: SharedString,
        folder: &Path,
        address: &str,
        up: &MouseUpEvent,
        cx: &mut Context<Self>,
    ) {
        if up.button != MouseButton::Left || !self.pressed_at(up.position) {
            return;
        }
        match Target::of(address, folder) {
            Some(Target::File(file)) => cx.emit(file),
            Some(Target::Local(link)) => cx.emit(link),
            Some(Target::Away(address)) => {
                if Shown::new(row, folder).is_clear(&address) {
                    self.asked = None;
                    cx.open_url(&address);
                } else {
                    self.asked = Some(Asked(address));
                }
                cx.notify();
            }
            None => {}
        }
    }

    /// Shows where a link really leads, before it opens.
    pub(super) fn asked_card(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let Asked(address) = self.asked.as_ref()?;
        let card = div()
            .id("link-asked")
            .debug_selector(|| "link-asked".into())
            .occlude()
            .max_w(ui::pt(520.))
            .mx(px(GAP))
            .p(px(14.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .rounded(px(12.))
            .bg(ui::RAISED)
            .border_1()
            .border_color(ui::BORDER)
            .shadow_lg()
            .text_size(ui::pt(13.))
            .text_color(ui::TEXT)
            .child("Check where this link goes before you open it:")
            .child(
                div()
                    .id("link-address")
                    .debug_selector(|| "link-address".into())
                    .max_h(ui::pt(120.))
                    .overflow_y_scroll()
                    .font_family(ui::code(cx))
                    .text_size(ui::pt(12.))
                    .text_color(ui::STRONG)
                    .child(visible(address).into_owned()),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        button("link-cancel", "Cancel")
                            .quiet()
                            .acts_on(Fixed)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.asked = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        button("link-open", "Open link")
                            .main()
                            .acts_on(address.clone())
                            .on_click(cx.listener(|this, address: &SharedString, _, cx| {
                                this.asked = None;
                                cx.open_url(address);
                                cx.notify();
                            })),
                    ),
            );
        Some(card)
    }
}

const GAP: f32 = 16.;

#[cfg(test)]
mod tests {
    use super::{OpenFile, Target, read};
    use std::{fs, os::unix::fs::symlink, path::Path};

    #[test]
    fn internal_references_never_become_file_or_external_actions() {
        let target = "globe://threads/8f552606-9577-5212-90ff-055276523aa3/7662d24e-6685-4f21-bfeb-4eba392af765";
        let folder = Path::new("/work");
        for suffix in ["", "?turn=3"] {
            let address = format!("{target}{suffix}");
            assert!(matches!(
                Target::of(&address, folder),
                Some(Target::Local(_))
            ));
            assert!(OpenFile::from_link(&address, folder).is_none());
        }
        for suffix in [
            "?turn=0",
            "?turn=2&send=1",
            "?prompt=test",
            "/extra",
            "#target",
        ] {
            assert!(Target::of(&format!("{target}{suffix}"), folder).is_none());
        }
    }
    #[test]
    fn a_link_opens_the_web_or_a_file_of_the_project_and_nothing_else() {
        let folder = Path::new("/work/bakery");
        let file = |path: &str, line| {
            let path = path.into();
            Some(Target::File(OpenFile { path, line }))
        };
        for (address, target) in [
            ("src/a.ts", file("src/a.ts", None)),
            ("./src/a.ts:12", file("src/a.ts", Some(12))),
            ("a.ts:12:5", file("a.ts", Some(12))),
            ("a.ts:12-20", file("a.ts", Some(12))),
            ("a.ts#L12-L20", file("a.ts", Some(12))),
            ("a.md#install", file("a.md", None)),
            ("my%20notes.md", file("my notes.md", None)),
            ("/work/bakery/a.ts", file("a.ts", None)),
            ("file:///work/bakery/a.ts", file("a.ts", None)),
        ] {
            assert_eq!(Target::of(address, folder), target, "{address}");
        }
        for address in ["https://x.dev", "HTTP://x.dev/a?b#c", "mailto:a@x.dev"] {
            let away = Target::Away(address.into());
            assert_eq!(Target::of(address, folder), Some(away), "{address}");
        }
        for address in [
            "",
            "#top",
            "../a.ts",
            "src/../../a.ts",
            "%2e%2e/a.ts",
            "/etc/passwd",
            "/work/bakery",
            "//x.dev/a",
            "https://",
            "javascript:alert(1)",
            "file://x.dev/work/bakery/a.ts",
            "ssh://x.dev",
            "x-apple.systempreferences:",
            "https://x.dev/\u{202e}a",
            "a\u{0}.ts",
        ] {
            assert_eq!(Target::of(address, folder), None, "{address:?}");
        }
    }

    #[test]
    fn a_picture_comes_from_the_folder_and_has_a_limit() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("work");
        fs::create_dir(&folder).unwrap();
        let png = |width: u32| {
            // Only what says how big it is.
            let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
            bytes.extend(width.to_be_bytes());
            bytes.extend(1000_u32.to_be_bytes());
            bytes.extend([8, 2, 0, 0, 0]);
            bytes.extend(crc(&bytes[12..]).to_be_bytes());
            bytes.extend(b"\0\0\0\0IDAT\x35\xaf\x06\x1e");
            bytes
        };
        fs::write(folder.join("a.png"), png(1000)).unwrap();
        fs::write(folder.join("big.png"), png(100_000)).unwrap();
        fs::write(tmp.path().join("out.png"), png(1000)).unwrap();
        symlink(tmp.path().join("out.png"), folder.join("link.png")).unwrap();
        assert!(read(&folder, Path::new("a.png")).is_ok());
        for name in ["big.png", "link.png", "missing.png", "a.txt"] {
            assert!(read(&folder, Path::new(name)).is_err(), "{name}");
        }
    }

    fn crc(bytes: &[u8]) -> u32 {
        let step = |crc: u32, _| (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
        !bytes
            .iter()
            .fold(!0, |crc, byte| (0..8).fold(crc ^ u32::from(*byte), step))
    }
}
