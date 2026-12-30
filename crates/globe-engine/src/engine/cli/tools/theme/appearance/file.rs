use super::{Color, Design, Preferences};
use crate::saved_file;
use rustix::fs::{Mode, OFlags};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{self, Read, Write},
    path::Path,
};

const LIMIT: u64 = 1024 * 1024;

pub fn read_bytes(path: &Path) -> io::Result<Vec<u8>> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = File::from(rustix::fs::open(path, flags, Mode::empty())?);
    if !file.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut bytes = vec![];
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    Ok(bytes)
}

impl Preferences {
    pub fn read(path: &Path) -> io::Result<Self> {
        let bytes = match read_bytes(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        Self::validated(serde_json::from_slice(&bytes)?)
    }

    pub(in crate::engine::cli::tools::theme) fn saved(root: &Path) -> io::Result<Self> {
        Self::validated(saved_file::read_private(root, "appearance.json", LIMIT)?)
    }

    fn validated(mut prefs: Self) -> io::Result<Self> {
        for design in std::mem::take(&mut prefs.custom) {
            prefs
                .install(design, None)
                .map_err(|_| io::ErrorKind::InvalidData)?;
        }
        Ok(prefs)
    }

    pub fn write(&self, path: &Path) -> io::Result<()> {
        let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let bytes = serde_json::to_vec_pretty(self)?;
        if bytes.len() as u64 > LIMIT {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        saved_file::prepare(dir, |out| out.write_all(&bytes))?.persist(path)?;
        Ok(())
    }
}

impl From<Color> for String {
    fn from(color: Color) -> Self {
        format!("#{:06x}", color.0)
    }
}

impl TryFrom<String> for Color {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl Color {
    pub fn luminance(self) -> f64 {
        let channel = |shift: u32| {
            let c = f64::from((self.0 >> shift) & 255) / 255.;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
    }

    pub fn parse(input: &str) -> Result<Self, &'static str> {
        let input = input.trim();
        if let Some(hex) = input.strip_prefix('#')
            && hex.bytes().all(|ch| ch.is_ascii_hexdigit())
        {
            let hex = match hex.len() {
                3 => hex.chars().flat_map(|c| [c, c]).collect::<String>(),
                6 => hex.to_owned(),
                8 if hex[6..].eq_ignore_ascii_case("ff") => hex[..6].to_owned(),
                _ => return Err("Use an opaque color such as #7aa2f7."),
            };
            return u32::from_str_radix(&hex, 16)
                .map(Self)
                .map_err(|_| "Invalid color.");
        }
        if let Some(value) = input
            .strip_prefix("oklch(")
            .and_then(|v| v.strip_suffix(')'))
            && let Some(color) = Self::oklch(value)
        {
            return Ok(color);
        }
        Err("Use a hex color such as #7aa2f7 or an opaque OKLCH color.")
    }

    // T3 Code writes its theme files in OKLCH even when the editor received hex.
    fn oklch(value: &str) -> Option<Self> {
        let mut parts = value.split_ascii_whitespace();
        let light = parts.next()?;
        let l: f64 = if let Some(percent) = light.strip_suffix('%') {
            percent.parse::<f64>().ok()? / 100.
        } else {
            light.parse().ok()?
        };
        let chroma: f64 = parts.next()?.parse().ok()?;
        let angle = parts.next()?.parse::<f64>().ok()?.to_radians();
        if parts.next().is_some()
            || !(0. ..=1.).contains(&l)
            || !(0. ..=1.).contains(&chroma)
            || !angle.is_finite()
        {
            return None;
        }
        let (a, b) = (chroma * angle.cos(), chroma * angle.sin());
        let red = (l + 0.3963377774 * a + 0.2158037573 * b).powi(3);
        let green = (l - 0.1055613458 * a - 0.0638541728 * b).powi(3);
        let blue = (l - 0.0894841775 * a - 1.2914855480 * b).powi(3);
        let channel = |linear: f64| {
            let srgb = if linear <= 0.0031308 {
                linear * 12.92
            } else {
                1.055 * linear.powf(1. / 2.4) - 0.055
            };
            (srgb.clamp(0., 1.) * 255.).round() as u32
        };
        let r = channel(4.0767416621 * red - 3.3077115913 * green + 0.2309699292 * blue);
        let g = channel(-1.2684380046 * red + 2.6097574011 * green - 0.3413193965 * blue);
        let b = channel(-0.0041960863 * red - 0.7034186147 * green + 1.7076147010 * blue);
        Some(Self((r << 16) | (g << 8) | b))
    }
}

impl Design {
    pub fn write_new(&self, path: &Path) -> io::Result<()> {
        let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let file = saved_file::prepare(dir, |writer| {
            serde_json::to_writer_pretty(&mut *writer, &self.export())?;
            writer.write_all(b"\n")
        })?;
        file.persist_noclobber(path)?;
        Ok(())
    }

    pub fn export(&self) -> Value {
        let mut file = json!({"version": 1, "name": self.name, "appearance": self.appearance});
        for tone in [self.appearance, self.appearance.other()] {
            let Some(colors) = self.for_tone(tone) else {
                continue;
            };
            let mut roles = json!(colors);
            if let Some(values) = roles.as_object_mut() {
                values.retain(|key, value| key != "syntax" && !value.is_null());
            }
            if tone == self.appearance {
                file["colors"] = roles;
            } else {
                file["variants"][tone.key()] = roles;
            }
            if let Some(styles) = json!(colors.syntax).as_object() {
                for (token, color) in styles.iter().filter(|(_, color)| !color.is_null()) {
                    file["syntax"][tone.key()][token] = json!({"color": color});
                }
            }
        }
        file
    }
}
