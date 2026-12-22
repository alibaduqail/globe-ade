use globe_core::session::{Item, ItemContent};
use gpui::SharedString;
use std::{cell::OnceCell, sync::Arc};

const BYTES: usize = 3072;
const LINES: usize = 64;

/// The rows of one text, each short enough to draw alone.
pub(super) enum Body {
    /// Text that still grows, or that only exists here.
    Copied(Chunks),
    /// A settled Markdown reply. Its text stays in the session.
    Shared(Rows),
}

impl Default for Body {
    fn default() -> Self {
        Self::Copied(Chunks::default())
    }
}

impl Body {
    pub fn plain(text: &str) -> Self {
        Self::Copied(Chunks::plain(text))
    }

    pub fn len(&self) -> usize {
        match self {
            Self::Copied(chunks) => chunks.parts.len(),
            Self::Shared(rows) => rows.ends.len(),
        }
    }

    pub fn part(&self, index: usize) -> SharedString {
        match self {
            Self::Copied(chunks) => chunks.parts[index].clone(),
            Self::Shared(rows) => rows.part(index),
        }
    }

    pub fn extend(&mut self, source: &str, markdown: bool) {
        if let Self::Copied(chunks) = self {
            chunks.extend(source, markdown);
        }
    }
}

/// The same rows as [`Chunks`] makes, kept as offsets. A row is copied when it is drawn.
pub(super) struct Rows {
    item: Arc<Item>,
    ends: Vec<usize>,
    /// The code fence each row starts in. Found when the first row is drawn.
    fences: OnceCell<Vec<Option<SharedString>>>,
}

impl Rows {
    pub fn new(item: Arc<Item>) -> Self {
        let mut rest = reply(&item);
        let mut ends = Vec::with_capacity(rest.len() / BYTES + 1);
        let mut end = 0;
        while !rest.is_empty() {
            let n = boundary(rest);
            end += n;
            ends.push(end);
            rest = &rest[n..];
        }
        Self {
            item,
            ends,
            fences: OnceCell::new(),
        }
    }

    fn piece(&self, index: usize) -> &str {
        let start = index.checked_sub(1).map_or(0, |i| self.ends[i]);
        &reply(&self.item)[start..self.ends[index]]
    }

    fn part(&self, index: usize) -> SharedString {
        let fences = self.fences.get_or_init(|| {
            let mut fence = None;
            (0..self.ends.len())
                .map(|i| {
                    let open = fence.clone();
                    track_fence(&mut fence, self.piece(i));
                    open
                })
                .collect()
        });
        fenced(&fences[index], self.piece(index))
    }
}

fn reply(item: &Item) -> &str {
    match &item.content {
        ItemContent::Text(text) => text,
        _ => "",
    }
}

#[derive(Default)]
pub(super) struct Chunks {
    pub parts: Vec<SharedString>,
    tail_start: usize,
    fence: Option<SharedString>,
}

impl Chunks {
    pub fn plain(text: &str) -> Self {
        let mut chunks = Self::default();
        chunks.extend(text, false);
        chunks
    }

    pub fn extend(&mut self, source: &str, markdown: bool) {
        self.parts.pop();
        let mut rest = &source[self.tail_start..];
        while !rest.is_empty() {
            let n = boundary(rest);
            let piece = &rest[..n];
            self.parts.push(fenced(&self.fence, piece));
            if n == rest.len() {
                break;
            }
            if markdown {
                track_fence(&mut self.fence, piece);
            }
            self.tail_start += n;
            rest = &rest[n..];
        }
    }
}

fn fenced(fence: &Option<SharedString>, piece: &str) -> SharedString {
    match fence {
        Some(open) => format!("{open}\n{piece}").into(),
        None => piece.to_owned().into(),
    }
}

// Continue a large Markdown fence in the next independently parsed
// fragment. A shorter run inside the fence does not close it.
fn track_fence(fence: &mut Option<SharedString>, piece: &str) {
    for line in piece.lines() {
        let line = line.trim();
        if !line.starts_with("~~~") && !line.starts_with("```") {
            continue;
        }
        if let Some(open) = fence {
            let marker = open.as_bytes()[0];
            let len = open.bytes().take_while(|c| *c == marker).count();
            if line.len() >= len && line.bytes().all(|c| c == marker) {
                *fence = None;
            }
        } else {
            *fence = Some(line.to_owned().into());
        }
    }
}

fn boundary(text: &str) -> usize {
    let prefix = &text[..text.floor_char_boundary(BYTES)];
    if let Some(n) = lines_end(prefix.as_bytes()) {
        return n;
    }
    if prefix.len() == text.len() {
        return prefix.len();
    }
    prefix
        .rfind("\n\n")
        .map(|i| i + 2)
        .or_else(|| prefix.rfind('\n').map(|i| i + 1))
        .unwrap_or(prefix.len())
}

/// Where the last line that fits in a row ends, if the text has that many.
/// Counts a block at a time, because opening a thread scans all of it.
fn lines_end(text: &[u8]) -> Option<usize> {
    let mut left = LINES;
    for (i, block) in text.chunks(64).enumerate() {
        let found: u8 = block.iter().map(|b| u8::from(*b == b'\n')).sum();
        if usize::from(found) >= left {
            let mut newlines = (0..block.len()).filter(|n| block[*n] == b'\n');
            return newlines.nth(left - 1).map(|n| i * 64 + n + 1);
        }
        left -= usize::from(found);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{BYTES, Body, Chunks, Rows};
    use std::sync::Arc;

    #[test]
    fn long_utf8_output_is_lossless_and_only_the_last_part_is_rebuilt() {
        let mut text = "🍊a".repeat(10_000);
        let mut chunks = Chunks::plain(&text);
        let first = chunks.parts[0].clone();
        text.push_str(&"\n".repeat(1000));
        chunks.extend(&text, false);
        assert_eq!(first.as_ptr(), chunks.parts[0].as_ptr());
        assert!(chunks.parts.iter().all(|c| c.len() <= BYTES));
        assert_eq!(
            chunks.parts.iter().map(|s| s.as_str()).collect::<String>(),
            text
        );
    }

    #[test]
    fn overflow_continues_and_then_leaves_a_code_fence() {
        let mut text = format!("````rust\n{}\n```\n", "fn run() {}\n".repeat(96));
        let mut chunks = Chunks::default();
        chunks.extend(&text, true);
        text.push_str(&"fn run() {}\n".repeat(90));
        text.push_str("````\n");
        text.push_str(&"**after**\n".repeat(180));
        chunks.extend(&text, true);
        assert!(chunks.parts[1].starts_with("````rust\n"));
        assert!(chunks.parts[2].starts_with("````rust\n"));
        assert!(chunks.parts.last().unwrap().starts_with("**after**"));
    }

    #[test]
    fn settled_rows_match_the_copied_ones() {
        let code = "fn run() {}\n".repeat(200);
        let texts = [
            String::new(),
            "one line".to_owned(),
            "\n".repeat(64),
            "\n".repeat(200),
            "🍊a".repeat(5_000),
            format!("{}\n\n{}", "word ".repeat(500), "word ".repeat(500)),
            format!("{}\n{}", "word ".repeat(500), "word ".repeat(500)),
            format!("before\n````rust\n{code}```\n{code}````\n{code}"),
            format!("~~~\n{code}~~~\n\n  ```sh\n{code}"),
            format!("{}\n{code}", "x".repeat(BYTES - 1)),
        ];
        for text in texts {
            let mut chunks = Chunks::default();
            chunks.extend(&text, true);
            let item = serde_json::json!({
                "block": 1, "state": "Completed", "content": { "Text": text }
            });
            let item = Arc::new(serde_json::from_value(item).unwrap());
            let body = Body::Shared(Rows::new(item));
            let rows: Vec<_> = (0..body.len()).map(|i| body.part(i)).collect();
            assert_eq!(rows, chunks.parts, "{:.40}", text);
        }
    }
}
