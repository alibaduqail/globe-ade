//! Changes as another device sees them: how many lines each file has, and one
//! diff that is cut when it is long.
use super::{Area, Change, Target, area, git, patch, split};
use crate::process::Limit;
use rustix::fs::{Mode, OFlags};
use std::{
    collections::HashMap, ffi::OsStr, fs::File, io::Read, os::unix::ffi::OsStrExt, path::Path,
};

/// New files are counted here and not by Git. A larger one gets no count.
const FILE_BYTES: u64 = 1024 * 1024;
/// All new files of one list together.
const ALL_BYTES: u64 = 16 * 1024 * 1024;
/// How far Git looks for a zero byte.
const BINARY_BYTES: usize = 8000;
/// Room for the counts and the path that come before a patch.
const HEAD_BYTES: usize = 16 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lines {
    Text { added: usize, removed: usize },
    Binary,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    pub text: String,
    /// There is more of it than `text` has.
    pub cut: bool,
    pub binary: bool,
}

/// The lines of each of these files, or nothing where they aren't known.
pub fn count(target: &Target, files: &[Change]) -> Result<Vec<Option<Lines>>, String> {
    let mut counted = Vec::new();
    for one in [Area::Working, Area::Staged, Area::Committed] {
        if files.iter().any(|f| f.area == one && f.kind != '?') {
            counted.push((one, numstat(target, one)?));
        }
    }
    let mut room = ALL_BYTES;
    let lines = files.iter().map(|file| {
        if file.kind == '?' {
            return new_file(&target.root.join(&file.path), &mut room);
        }
        let (_, lines) = counted.iter().find(|(area, _)| *area == file.area)?;
        lines.get(file.path.as_os_str().as_bytes()).copied()
    });
    Ok(lines.collect())
}

fn numstat(target: &Target, which: Area) -> Result<HashMap<Vec<u8>, Lines>, String> {
    let mut args = [
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        "--numstat",
        "-z",
    ]
    .map(OsStr::new)
    .to_vec();
    args.extend(area(target, which));
    args.push("--".as_ref());
    let records = git(&target.root, &args)?;
    let read = |record: &[u8]| {
        let mut fields = record.splitn(3, |&b| b == b'\t');
        let mut number = || std::str::from_utf8(fields.next()?).ok()?.parse().ok();
        let (added, removed) = (number(), number());
        let lines = match (added, removed) {
            (Some(added), Some(removed)) => Lines::Text { added, removed },
            _ => Lines::Binary,
        };
        Some((fields.next()?.to_vec(), lines))
    };
    Ok(records.split(|&b| b == 0).filter_map(read).collect())
}

fn new_file(path: &Path, room: &mut u64) -> Option<Lines> {
    let file = open(path)?;
    let length = file.metadata().ok().filter(|meta| meta.is_file())?.len();
    if length > FILE_BYTES.min(*room) {
        return None;
    }
    let mut text = Vec::new();
    file.take(FILE_BYTES).read_to_end(&mut text).ok()?;
    *room -= length;
    if text.iter().take(BINARY_BYTES).any(|&b| b == 0) {
        return Some(Lines::Binary);
    }
    let ends = text.iter().filter(|&&b| b == b'\n').count();
    let unended = text.last().is_some_and(|&b| b != b'\n');
    Some(Lines::Text {
        added: ends + usize::from(unended),
        removed: 0,
    })
}

/// Follows no link and waits for no pipe, whatever is there by now.
fn open(path: &Path) -> Option<File> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    rustix::fs::open(path, flags, Mode::empty())
        .ok()
        .map(File::from)
}

/// The diff of one file, up to this many bytes and to the end of a line. What
/// is not UTF-8 in it is replaced.
pub fn preview(target: &Target, change: &Change, most: usize) -> Result<Preview, String> {
    let limit = most + HEAD_BYTES;
    let output = patch(target, change, Limit::Prefix(limit))?;
    let Some((binary, text)) = split(&output) else {
        // Such as a new file with nothing in it.
        return Ok(Preview {
            text: String::new(),
            cut: false,
            binary: false,
        });
    };
    if binary || text.contains(&0) {
        return Ok(Preview {
            text: String::new(),
            cut: false,
            binary: true,
        });
    }
    let cut = text.len() > most || output.len() == limit;
    let mut text = &text[..text.len().min(most)];
    if cut && let Some(end) = text.iter().rposition(|&b| b == b'\n') {
        text = &text[..=end];
    }
    Ok(Preview {
        text: String::from_utf8_lossy(text).into_owned(),
        cut,
        binary: false,
    })
}
