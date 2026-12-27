//! One diff as another device sees it: cut when it is long, and with a mark where
//! the text is not UTF-8.
use super::{Change, Target, is_binary, now, raw, split, validate, without_git, without_note};
use crate::process::Limit;

/// Room for the counts and the paths that come before a patch.
const HEAD_BYTES: usize = 16 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Shown {
    pub text: String,
    /// There is more of it than `text` has.
    pub cut: bool,
    pub binary: bool,
}

/// The diff of one file, up to this many bytes and to the end of a line. What
/// is not UTF-8 in it is replaced.
pub fn preview(target: &Target, change: &Change, most: usize) -> Result<Shown, String> {
    let root = &validate(target)?.root;
    let change = &now(root, change)?;
    let limit = most + HEAD_BYTES;
    let output;
    let (counts, text) = if let Some((_, patch)) = without_git(root, change)? {
        output = patch.into_bytes();
        (&[][..], &output[..])
    } else {
        output = raw(root, change, Limit::Prefix(limit))?;
        match split(&output) {
            Some((counts, patch)) => (counts, without_note(change, patch)?),
            // Such as a new file with nothing in it.
            None => return Ok(Shown::default()),
        }
    };
    if is_binary(counts) || text.contains(&0) {
        return Ok(Shown {
            binary: true,
            ..Shown::default()
        });
    }
    let cut = text.len() > most || output.len() == limit;
    let mut text = &text[..text.len().min(most)];
    if cut && let Some(end) = text.iter().rposition(|&b| b == b'\n') {
        text = &text[..=end];
    }
    Ok(Shown {
        text: String::from_utf8_lossy(text).into_owned(),
        cut,
        binary: false,
    })
}
