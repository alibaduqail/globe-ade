use globe_core::session::{Item, ItemContent};
use gpui::SharedString;
use std::{ops::Range, sync::Arc};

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

    fn rows(&self) -> &[Row] {
        match self {
            Self::Copied(chunks) => &chunks.rows,
            Self::Shared(rows) => &rows.rows,
        }
    }

    pub fn len(&self) -> usize {
        self.rows().len()
    }

    pub fn row(&self, index: usize) -> Row {
        self.rows()[index]
    }

    /// The bytes of text in a row, without the fence that [`Self::part`] repeats.
    pub fn bytes(&self, index: usize) -> usize {
        let rows = self.rows();
        (rows[index].end - start(rows, index)) as usize
    }

    /// Where a row is in the text, and the length of the fence that [`Self::part`] repeats.
    pub fn place(&self, index: usize) -> (Range<usize>, usize) {
        let rows = self.rows();
        let place = start(rows, index) as usize..rows[index].end as usize;
        let fence = self.part(index).len() - place.len();
        (place, fence)
    }

    pub fn part(&self, index: usize) -> SharedString {
        match self {
            Self::Copied(chunks) => chunks.parts[index].clone(),
            Self::Shared(rows) => {
                let start = start(&rows.rows, index) as usize;
                rows.rows[index].text(reply(&rows.item), start)
            }
        }
    }

    /// Copy the original message without the code fences repeated for display.
    pub fn source_text(&self) -> String {
        match self {
            Self::Shared(rows) => reply(&rows.item).to_owned(),
            Self::Copied(chunks) => {
                let mut text = String::new();
                for (index, part) in chunks.parts.iter().enumerate() {
                    text.push_str(&part[part.len() - self.bytes(index)..]);
                }
                text
            }
        }
    }

    pub fn extend(&mut self, source: &str, markdown: bool) {
        if let Self::Copied(chunks) = self {
            chunks.extend(source, markdown);
        }
    }
}

fn start(rows: &[Row], index: usize) -> u32 {
    index.checked_sub(1).map_or(0, |i| rows[i].end)
}

/// Where one row ends and how it looks. A Markdown row holds one block, such as
/// a paragraph, a list or a code panel, so that blocks can move apart.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Row {
    end: u32,
    /// Where the code fence that this row continues was opened.
    fence: Option<u32>,
    pub lines: u8,
    pub code: bool,
    /// Space above the row.
    pub gap: u8,
}

impl Row {
    fn text(&self, source: &str, start: usize) -> SharedString {
        let piece = &source[start..self.end as usize];
        match self.fence {
            Some(open) => {
                let open = source[open as usize..].lines().next().unwrap_or_default();
                format!("{}\n{piece}", open.trim()).into()
            }
            None => piece.to_owned().into(),
        }
    }
}

/// The rows of a settled reply. A row's text is copied when it is drawn.
pub(super) struct Rows {
    item: Arc<Item>,
    rows: Vec<Row>,
}

impl Rows {
    pub fn new(item: Arc<Item>) -> Self {
        let text = reply(&item);
        let mut rows = Vec::with_capacity(text.len() / 256 + 1);
        let mut cut = Cut::default();
        while cut.at < text.len() {
            let (row, next) = cut.row(text, true);
            rows.push(row);
            cut = next;
        }
        Self { item, rows }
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
    rows: Vec<Row>,
    /// Where the last row starts. It is cut again when the text grows.
    tail: Cut,
}

impl Chunks {
    pub fn plain(text: &str) -> Self {
        let mut chunks = Self::default();
        chunks.extend(text, false);
        chunks
    }

    pub fn extend(&mut self, source: &str, markdown: bool) {
        self.parts.pop();
        self.rows.pop();
        while self.tail.at < source.len() {
            let (row, next) = self.tail.row(source, markdown);
            self.parts.push(row.text(source, self.tail.at));
            self.rows.push(row);
            if next.at == source.len() {
                break;
            }
            self.tail = next;
        }
    }
}

/// Everything about the text before a row that decides how the row starts.
#[derive(Clone, Copy)]
struct Cut {
    at: usize,
    fence: Option<u32>,
    gap: u8,
}

/// Space above a row that does not start a new block.
const JOINED: u8 = 8;

impl Default for Cut {
    fn default() -> Self {
        Self {
            at: 0,
            fence: None,
            gap: JOINED,
        }
    }
}

impl Cut {
    /// Takes the next row off `source`. Text added later never moves the end of
    /// a row that another row already follows.
    fn row(self, source: &str, markdown: bool) -> (Row, Cut) {
        let (next, lines) = if markdown {
            self.markdown(source)
        } else {
            let (n, lines) = boundary(&source[self.at..]);
            (
                Cut {
                    at: self.at + n,
                    ..self
                },
                lines,
            )
        };
        let row = Row {
            end: next.at as u32,
            fence: self.fence,
            lines: lines as u8,
            code: self.fence.is_some() || opens_fence(&source.as_bytes()[self.at..]),
            gap: self.gap,
        };
        (row, next)
    }

    fn markdown(self, source: &str) -> (Cut, usize) {
        let limit = self.at + source[self.at..].floor_char_boundary(BYTES);
        let bytes = source.as_bytes();
        let Self {
            mut at, mut fence, ..
        } = self;
        let mut lines = 0;
        // The last line that was not blank, and whether a list is still open.
        let (mut last, mut list, mut after_blank) = (Line::Blank, false, false);
        while at < limit {
            let newline = memchr::memchr(b'\n', &bytes[at..limit]);
            let end = newline.map_or(limit, |i| at + i + 1);
            let line = &bytes[at..end];
            if let Some(open) = fence {
                if closes_fence(&bytes[open as usize..], line) {
                    fence = None;
                    last = Line::Text;
                }
                after_blank = false;
            } else {
                let kind = Line::of(line, newline.is_none() && end == bytes.len());
                if after_blank && kind.starts_block(last, list) {
                    let gap = kind.gap(line);
                    return (Cut { at, fence, gap }, lines);
                }
                if opens_fence(line) {
                    fence = Some(at as u32);
                }
                match kind {
                    Line::Item => list = true,
                    Line::Text | Line::Heading if after_blank => list = false,
                    _ => {}
                }
                after_blank = kind == Line::Blank;
                if !after_blank {
                    last = kind;
                }
            }
            if newline.is_none() {
                break;
            }
            lines += 1;
            at = end;
            if lines == LINES {
                return (
                    Cut {
                        at,
                        fence,
                        gap: JOINED,
                    },
                    lines,
                );
            }
        }
        if limit == source.len() {
            return (
                Cut {
                    at: limit,
                    fence,
                    gap: JOINED,
                },
                lines + 1,
            );
        }
        // Too much text for one row. End it between two lines and find out
        // which fence is open there.
        let (n, lines) = boundary(&source[self.at..]);
        let (mut at, mut fence) = (self.at, self.fence);
        for line in source[at..at + n].split_inclusive('\n') {
            match fence {
                Some(open) if closes_fence(&bytes[open as usize..], line.as_bytes()) => {
                    fence = None;
                }
                None if opens_fence(line.as_bytes()) => fence = Some(at as u32),
                _ => {}
            }
            at += line.len();
        }
        (
            Cut {
                at,
                fence,
                gap: JOINED,
            },
            lines,
        )
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Line {
    Blank,
    Text,
    Heading,
    Rule,
    Item,
    /// Belongs to the list or the code above it.
    Indented,
    /// More text could still make this line a list item, a heading or a rule.
    Undecided,
}

impl Line {
    fn of(line: &[u8], unfinished: bool) -> Self {
        let Some(&first) = line.first() else {
            return Self::Blank;
        };
        if !first.is_ascii_whitespace()
            && !first.is_ascii_digit()
            && !matches!(first, b'-' | b'*' | b'+' | b'_' | b'#')
        {
            return Self::Text;
        }
        let line = line.trim_ascii_end();
        if line.is_empty() {
            return Self::Blank;
        }
        if first.is_ascii_whitespace() {
            return Self::Indented;
        }
        let marks = |b: &u8| b.is_ascii_digit() || b"-*+_#.) \t".contains(b);
        if unfinished && line.iter().all(marks) {
            return Self::Undecided;
        }
        let ends = |n: usize| line.get(n).is_none_or(|b| b.is_ascii_whitespace());
        let count = line.iter().filter(|b| **b == first).count();
        let same = line.iter().all(|b| *b == first || b.is_ascii_whitespace());
        match first {
            b'-' | b'*' | b'_' if same && count >= 3 => Self::Rule,
            b'-' | b'*' | b'+' if ends(1) => Self::Item,
            b'#' if heading_level(line) <= 6 && ends(heading_level(line)) => Self::Heading,
            b'0'..=b'9' => {
                let digits = line.iter().take_while(|b| b.is_ascii_digit()).count();
                let marker = matches!(line.get(digits), Some(b'.' | b')'));
                if digits <= 9 && marker && ends(digits + 1) {
                    Self::Item
                } else {
                    Self::Text
                }
            }
            _ => Self::Text,
        }
    }

    /// Whether this line, after a blank one, can go to a new row. A heading and
    /// a rule stay with what follows them, and a list stays whole.
    fn starts_block(self, last: Self, list: bool) -> bool {
        let block = match self {
            Self::Text | Self::Heading => true,
            Self::Item => !list,
            _ => false,
        };
        block && !matches!(last, Self::Blank | Self::Heading | Self::Rule)
    }

    /// The space that the Markdown view leaves between two blocks it draws together.
    fn gap(self, line: &[u8]) -> u8 {
        match (self, heading_level(line)) {
            (Self::Heading, 1) => 30,
            (Self::Heading, 2) => 32,
            (Self::Heading, 3) => 24,
            (Self::Heading, 4) => 21,
            (Self::Heading, 5) => 20,
            (Self::Heading, _) => 18,
            _ => 12,
        }
    }
}

fn heading_level(line: &[u8]) -> usize {
    line.iter().take_while(|b| **b == b'#').count()
}

fn opens_fence(line: &[u8]) -> bool {
    let line = line.trim_ascii_start();
    line.starts_with(b"```") || line.starts_with(b"~~~")
}

/// Whether `line` ends the code block that `open` starts with. A shorter run of
/// marks inside the block does not.
fn closes_fence(open: &[u8], line: &[u8]) -> bool {
    let line = line.trim_ascii();
    let open = open.trim_ascii_start();
    let Some(mark) = open.first().filter(|mark| line.first() == Some(*mark)) else {
        return false;
    };
    let len = open.iter().take_while(|b| *b == mark).count();
    line.len() >= len && line.iter().all(|b| b == mark)
}

/// Where to end a row that is not cut between blocks, and its number of lines.
fn boundary(text: &str) -> (usize, usize) {
    let prefix = &text[..text.floor_char_boundary(BYTES)];
    let mut lines = 0;
    for newline in memchr::memchr_iter(b'\n', prefix.as_bytes()) {
        lines += 1;
        if lines == LINES {
            return (newline + 1, LINES);
        }
    }
    if prefix.len() == text.len() {
        return (prefix.len(), lines + 1);
    }
    let end = prefix
        .rfind("\n\n")
        .map(|i| i + 2)
        .or_else(|| prefix.rfind('\n').map(|i| i + 1))
        .unwrap_or(prefix.len());
    (end, lines.max(1))
}

#[cfg(test)]
mod tests {
    use super::{BYTES, Body, Chunks, Rows};
    use std::sync::Arc;

    fn settled(text: &str) -> Body {
        let item = serde_json::json!({
            "block": 1, "state": "Completed", "content": { "Text": text }
        });
        Body::Shared(Rows::new(Arc::new(serde_json::from_value(item).unwrap())))
    }

    #[test]
    fn copying_a_streaming_or_settled_message_keeps_the_original_fences() {
        let text = format!(
            "Example:\n\n```rust\n{}```\n",
            "let fruit = '🍊';\n".repeat(220)
        );
        let mut streaming = Body::default();
        streaming.extend(&text, true);
        assert!(streaming.len() > 2);
        assert_eq!(streaming.source_text(), text);
        assert_eq!(settled(&text).source_text(), text);
    }

    fn rows(text: &str) -> Vec<String> {
        let body = settled(text);
        (0..body.len()).map(|i| body.part(i).to_string()).collect()
    }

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
    fn each_block_gets_a_row() {
        let cases: &[(&str, &[&str])] = &[
            (
                "One.\nStill one.\n\nTwo.\n",
                &["One.\nStill one.\n\n", "Two.\n"],
            ),
            // A list keeps its loose items and their paragraphs.
            (
                "Intro\n\n- a\n\n  more\n\n- b\n\nAfter",
                &["Intro\n\n", "- a\n\n  more\n\n- b\n\n", "After"],
            ),
            ("1. a\n\n2. b\n\nEnd", &["1. a\n\n2. b\n\n", "End"]),
            // A heading or a rule stays with what follows it.
            (
                "Text\n\n## Title\n\nBody\n\nMore",
                &["Text\n\n", "## Title\n\nBody\n\n", "More"],
            ),
            ("A\n\n---\n\nB\n\nC", &["A\n\n---\n\nB\n\n", "C"]),
            // Blank lines do not end code, fenced or indented.
            (
                "See:\n\n```rust\na\n\nb\n```\n\nDone",
                &["See:\n\n", "```rust\na\n\nb\n```\n\n", "Done"],
            ),
            ("See:\n\n    a\n\n    b", &["See:\n\n    a\n\n    b"]),
            (
                "- x\n\n  ```sh\n  y\n\n  z\n  ```",
                &["- x\n\n  ```sh\n  y\n\n  z\n  ```"],
            ),
            (
                "**Bold** a\n\n*b* c\n\n2026 was",
                &["**Bold** a\n\n", "*b* c\n\n", "2026 was"],
            ),
        ];
        for (text, expected) in cases {
            assert_eq!(&rows(text), expected, "{text:?}");
        }
    }

    #[test]
    fn a_growing_reply_never_moves_rows_that_are_done() {
        let code = "fn run() {}\n\n".repeat(80);
        let text = format!(
            "Intro 🍊\n\n- a\n\n- b\n\n1. c\n\n10 things\n\n---\n\n# Title\n\n***\n\n\
             **bold**\n\n```rust\n{code}```\n\n~~~\nx\n~~~\n{}\n\n#hash\n\n- end",
            "word ".repeat(1500)
        );
        let mut chunks = Chunks::default();
        let mut done: Vec<gpui::SharedString> = Vec::new();
        for (end, _) in text.char_indices().skip(1) {
            chunks.extend(&text[..end], true);
            let finished = &chunks.parts[..chunks.parts.len() - 1];
            assert!(finished.len() >= done.len(), "a row came back at {end}");
            assert_eq!(done, finished[..done.len()], "at {end}");
            done = finished.to_vec();
        }
        chunks.extend(&text, true);
        assert_eq!(chunks.parts, rows(&text));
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
            let body = settled(&text);
            assert_eq!(rows(&text), chunks.parts, "{:.40}", text);
            let shapes = |body: &Body| (0..body.len()).map(|i| body.row(i)).collect::<Vec<_>>();
            assert_eq!(shapes(&body), shapes(&Body::Copied(chunks)), "{:.40}", text);
        }
    }
}
