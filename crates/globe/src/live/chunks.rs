use globe_core::session::{Item, ItemContent};
use gpui::SharedString;
use std::{ops::Range, sync::Arc};

const BYTES: usize = 3072;
const LINES: usize = 64;

/// The rows of one text, each short enough to draw alone.
pub(crate) enum Body {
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

    pub fn markdown(text: &str) -> Self {
        let mut chunks = Chunks::default();
        chunks.extend(text, true);
        Self::Copied(chunks)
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

    /// The bytes of text in a row, without what [`Self::part`] repeats.
    pub fn bytes(&self, index: usize) -> usize {
        self.source_range(index).len()
    }

    pub(super) fn source_range(&self, index: usize) -> Range<usize> {
        let rows = self.rows();
        start(rows, index) as usize..rows[index].end as usize
    }

    #[cfg(target_os = "macos")]
    pub(super) fn part_at(&self, offset: usize) -> Option<usize> {
        let part = self
            .rows()
            .partition_point(|row| row.end as usize <= offset);
        (part < self.len()).then_some(part)
    }

    /// Where a row is in the text, and the length of the fence or the table heading that
    /// [`Self::part`] repeats.
    pub fn place(&self, index: usize) -> (Range<usize>, usize) {
        let place = self.source_range(index);
        let repeated = self.part(index).len() - place.len();
        (place, repeated)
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
pub(crate) struct Row {
    end: u32,
    /// What this row continues.
    open: Option<Open>,
    pub lines: u8,
    pub code: bool,
    pub table: bool,
    /// Space above the row.
    pub gap: u8,
}

impl Row {
    fn text(&self, source: &str, start: usize) -> SharedString {
        let piece = &source[start..self.end as usize];
        match self.open {
            Some(Open::Fence(open)) => {
                let open = source[open as usize..].lines().next().unwrap_or_default();
                format!("{}\n{piece}", open.trim()).into()
            }
            Some(Open::Table(open)) => {
                let heading = source[open as usize..].split_inclusive('\n').take(2);
                heading.chain([piece]).collect::<String>().into()
            }
            None => piece.to_owned().into(),
        }
    }
}

/// A block that a row can end in the middle of. The next row repeats its start,
/// because the rest alone would be read as something else.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Open {
    /// Code, whose fence is here.
    Fence(u32),
    /// A table, whose heading is here. The line under it follows.
    Table(u32),
}

/// Follows the lines of a text to know which block is open.
#[derive(Default)]
struct Blocks {
    open: Option<Open>,
    /// The line before, if it can be the heading of a table. Opening a long thread reads every
    /// line, so whether it has cells is only looked at above a line of dashes.
    above: Option<u32>,
    /// Whether any line belonged to a table.
    table: bool,
}

impl Blocks {
    fn new(open: Option<Open>) -> Self {
        Self {
            open,
            above: None,
            table: matches!(open, Some(Open::Table(_))),
        }
    }

    fn in_code(&self) -> bool {
        matches!(self.open, Some(Open::Fence(_)))
    }

    /// Takes the line at `at`.
    fn read(&mut self, source: &[u8], at: usize, line: &[u8]) {
        let above = self.above.take();
        match self.open {
            Some(Open::Fence(open)) => {
                if closes_fence(&source[open as usize..], line) {
                    self.open = None;
                }
                return;
            }
            _ if opens_fence(line) => {
                self.open = Some(Open::Fence(at as u32));
                return;
            }
            Some(Open::Table(_)) => {
                let ends = [Line::Blank, Line::Heading, Line::Rule, Line::Item];
                if ends.contains(&Line::of(line, false)) {
                    self.open = None;
                }
            }
            None => {
                if let Some(heading) = above
                    && underlines_heading(line)
                    && memchr::memchr(b'|', &source[heading as usize..at]).is_some()
                {
                    self.open = Some(Open::Table(heading));
                    self.table = true;
                }
            }
        }
        // Four spaces make it code, or part of a list.
        if self.open.is_none() && indent(line) < 4 {
            self.above = Some(at as u32);
        }
    }
}

/// The rows of a settled reply. A row's text is copied when it is drawn.
pub(crate) struct Rows {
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
pub(crate) struct Chunks {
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
    open: Option<Open>,
    gap: u8,
}

/// Space above a row that does not start a new block.
const JOINED: u8 = 8;

impl Default for Cut {
    fn default() -> Self {
        Self {
            at: 0,
            open: None,
            gap: JOINED,
        }
    }
}

impl Cut {
    /// Takes the next row off `source`. Text added later never moves the end of
    /// a row that another row already follows.
    fn row(self, source: &str, markdown: bool) -> (Row, Cut) {
        let mut blocks = Blocks::new(self.open);
        let (next, lines) = if markdown {
            self.markdown(source, &mut blocks)
        } else {
            let (n, lines) = boundary(&source[self.at..]);
            (self.after(self.at + n, None), lines)
        };
        let row = Row {
            end: next.at as u32,
            open: self.open,
            lines: lines.min(u8::MAX.into()) as u8,
            code: matches!(self.open, Some(Open::Fence(_)))
                || opens_fence(&source.as_bytes()[self.at..]),
            table: blocks.table,
            gap: self.gap,
        };
        (row, next)
    }

    fn after(self, at: usize, open: Option<Open>) -> Self {
        let gap = JOINED;
        Self { at, open, gap }
    }

    fn markdown(self, source: &str, blocks: &mut Blocks) -> (Cut, usize) {
        let limit = self.at + source[self.at..].floor_char_boundary(BYTES);
        let bytes = source.as_bytes();
        let mut at = self.at;
        let mut lines = 0;
        // The last line that was not blank, and whether a list is still open.
        let (mut last, mut list, mut after_blank) = (Line::Blank, false, false);
        while at < limit {
            let newline = memchr::memchr(b'\n', &bytes[at..limit]);
            let end = newline.map_or(limit, |i| at + i + 1);
            let line = &bytes[at..end];
            if blocks.in_code() {
                blocks.read(bytes, at, line);
                if !blocks.in_code() {
                    last = Line::Text;
                }
                after_blank = false;
            } else {
                let kind = Line::of(line, newline.is_none() && end == bytes.len());
                if after_blank && kind.starts_block(last, list) {
                    let gap = kind.gap(line);
                    let open = None;
                    return (Cut { at, open, gap }, lines);
                }
                blocks.read(bytes, at, line);
                match kind {
                    Line::Item => list = true,
                    // The row goes on in the middle of a list.
                    Line::Indented if at == self.at => list = is_item(line, false),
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
                if let Some((at, lines)) = self.item(source, at, list) {
                    return (self.after(at, None), lines);
                }
                return (self.after(at, blocks.open), lines);
            }
        }
        if limit == source.len() {
            return (self.after(limit, blocks.open), lines + 1);
        }
        // Too much text for one row.
        if let Some((at, lines)) = self.item(source, limit, list) {
            return (self.after(at, None), lines);
        }
        // End it between two lines and find out which block is open there.
        let (n, lines) = boundary(&source[self.at..]);
        *blocks = Blocks::new(self.open);
        let mut at = self.at;
        for line in source[at..at + n].split_inclusive('\n') {
            blocks.read(bytes, at, line.as_bytes());
            at += line.len();
        }
        (self.after(at, blocks.open), lines)
    }

    /// Where to end a row that is full at `full` in the middle of a list, and
    /// its number of lines. The next row has to start with an item that is not
    /// indented far, because anything else reads as text or code there. If the
    /// row has none, it goes on until there is one, up to a limit.
    fn item(self, source: &str, full: usize, list: bool) -> Option<(usize, usize)> {
        if !list {
            return None;
        }
        let bytes = source.as_bytes();
        let mut blocks = Blocks::new(self.open);
        let (mut at, mut lines) = (self.at, 0);
        // The last item on the outer level, and the last one that is indented a little.
        let (mut outer, mut inner) = (None, None);
        while at < source.len() {
            if at >= full && (outer.is_some() || inner.is_some()) {
                break;
            }
            if at >= self.at + 4 * BYTES || lines >= 4 * LINES {
                return None;
            }
            let newline = memchr::memchr(b'\n', &bytes[at..]);
            let end = newline.map_or(bytes.len(), |i| at + i + 1);
            // What comes after `full` can still change, so it must not decide about
            // the lines before.
            let (line, unfinished) = match at < full {
                true => (&bytes[at..end.min(full)], false),
                false => (&bytes[at..end], newline.is_none()),
            };
            if at > self.at && !blocks.in_code() && is_item(line, unfinished) {
                let place = Some((at, lines));
                *(if indent(line) == 0 {
                    &mut outer
                } else {
                    &mut inner
                }) = place;
            }
            blocks.read(bytes, at, line);
            lines += 1;
            at = end;
        }
        // While text still comes, the row grows until the next item.
        outer.or(inner).or(Some((source.len(), lines)))
    }
}

/// How many spaces a line starts with.
pub(super) fn indent(line: &[u8]) -> usize {
    line.iter().take_while(|b| **b == b' ').count()
}

/// Whether a list item starts here that would still be one without the lines above it.
fn is_item(line: &[u8], unfinished: bool) -> bool {
    let indent = indent(line);
    indent < 4 && Line::of(&line[indent..], unfinished) == Line::Item
}

/// Whether this is the line of dashes between the heading of a table and its rows.
fn underlines_heading(line: &[u8]) -> bool {
    let line = line.trim_ascii();
    let has = |mark| line.contains(&mark);
    line.iter().all(|b| b"|-: \t".contains(b)) && has(b'-') && has(b'|')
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

pub(super) fn opens_fence(line: &[u8]) -> bool {
    let line = line.trim_ascii_start();
    line.starts_with(b"```") || line.starts_with(b"~~~")
}

/// Whether `line` ends the code block that `open` starts with. A shorter run of
/// marks inside the block does not.
pub(super) fn closes_fence(open: &[u8], line: &[u8]) -> bool {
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

    /// How much text a reply has in one table or list before it needs a second row.
    fn long_table() -> String {
        let row = |i| format!("| {i} | {} | {}.50 |\n", "word ".repeat(30), i * 1000);
        let rows: String = (0..60).map(row).collect();
        format!("Before.\n\n| Name | About | Total |\n|---|:--|--:|\n{rows}\nAfter.")
    }

    fn long_list() -> String {
        let item = |i| {
            let more = "    - a nested item with some words\n".repeat(9);
            format!("{i}. outer\n\n    ```sh\n    - not an item\n    ```\n{more}")
        };
        (1..30).map(item).collect()
    }

    #[test]
    fn a_long_table_repeats_its_heading_in_each_row() {
        let rows = rows(&long_table());
        assert!(rows.len() > 4, "{rows:?}");
        let mut seen = 0;
        for row in &rows[1..rows.len() - 1] {
            let mut lines = row.lines().filter(|line| !line.is_empty());
            assert_eq!(lines.next(), Some("| Name | About | Total |"));
            assert_eq!(lines.next(), Some("|---|:--|--:|"));
            for line in lines {
                assert!(line.starts_with(&format!("| {seen} |")), "{line}");
                seen += 1;
            }
        }
        assert_eq!(seen, 60);
        assert_eq!(rows.last().unwrap(), "After.");
        // What the rows add is known, so that nothing counts twice.
        let body = settled(&long_table());
        let own: String = (0..body.len())
            .map(|i| body.part(i)[body.place(i).1..].to_owned())
            .collect();
        assert_eq!(own, long_table());
    }

    #[test]
    fn a_long_list_is_cut_where_an_item_starts() {
        let starts = |text: &str, starts: &[&str]| {
            let rows = rows(text);
            assert!(rows.len() > 2, "{}", rows.len());
            for row in &rows {
                let line = row.lines().next().unwrap();
                assert!(starts.iter().any(|s| line.contains(s)), "{line:?}");
                assert!(super::indent(line.as_bytes()) < 4, "{line:?}");
            }
            assert_eq!(rows.concat(), text);
        };
        starts(&long_list(), &[". outer"]);
        // One item with a long list in it.
        let inner = "   - inner item\n     more of it\n".repeat(200);
        starts(&format!("1. outer\n{inner}"), &["1. outer", "- inner"]);
        // Nothing to cut at for a while, and then too much to wait for.
        let deep = |n| format!("- outer\n{}- next\n", "    - deep\n".repeat(n));
        assert_eq!(rows(&deep(100)).len(), 2);
        assert!(rows(&deep(2000)).len() > 10);
    }

    #[test]
    fn a_growing_table_or_list_never_moves_rows_that_are_done() {
        let inner = "   - inner item\n     more of it\n".repeat(90);
        for text in [long_table(), long_list(), format!("- outer\n{inner}")] {
            let mut chunks = Chunks::default();
            let mut done: Vec<gpui::SharedString> = Vec::new();
            for end in (1..text.len()).step_by(3) {
                chunks.extend(&text[..end], true);
                let finished = &chunks.parts[..chunks.parts.len() - 1];
                assert_eq!(done, finished[..done.len()], "at {end}");
                done = finished.to_vec();
            }
            chunks.extend(&text, true);
            assert_eq!(chunks.parts, rows(&text));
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
