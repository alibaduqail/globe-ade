//! Turns a unified diff into rows that are each short enough to draw alone.
use crate::{
    live::{CodeSide, Ink},
    readable::{Side, inside},
    split_diff::{Kind, Split, hunk},
};
use globe_core::readable::{changed_words, written_out};
use gpui::SharedString;
use std::{ops::Range, path::Path, sync::Arc};

/// A row of a minified file has no more than this.
const BYTES: usize = 2048;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Row {
    /// Lines were left out here. Says which function comes next, if Git can tell.
    Gap(SharedString),
    /// Something about the file and not in it.
    Note(SharedString),
    Line(Line),
}

impl Row {
    fn kind(&self) -> Kind {
        match self {
            Self::Gap(_) | Self::Note(_) => Kind::Header,
            Self::Line(line) if line.old.is_none() && line.new.is_none() => Kind::Continuation,
            Self::Line(line) => match line.side {
                Side::Same => Kind::Context,
                Side::Removed => Kind::Removed,
                Side::Added => Kind::Added,
            },
        }
    }

    pub(super) fn text(&self) -> &SharedString {
        match self {
            Self::Gap(text) | Self::Note(text) => text,
            Self::Line(line) => &line.text,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Line {
    pub side: Side,
    /// The number before and after the change. A row that goes on with a long
    /// line has none, and no sign either.
    pub old: Option<u32>,
    pub new: Option<u32>,
    pub text: SharedString,
    /// What differs from the other side.
    pub words: Vec<Range<usize>>,
    /// What was written out because nobody could see it.
    pub odd: Vec<Range<usize>>,
    /// The parts that have a colour in the language of the file.
    pub code: Vec<(Range<usize>, Ink)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Patch {
    pub rows: Arc<[Row]>,
    pub split: Split,
    pub bytes: usize,
    /// How many digits the largest line number has.
    pub digits: usize,
}

/// A line of the file, as long as it is.
struct Whole {
    side: Side,
    old: Option<u32>,
    new: Option<u32>,
    text: String,
    words: Vec<Range<usize>>,
    odd: Vec<Range<usize>>,
    code: Vec<(Range<usize>, Ink)>,
}

enum Part {
    Row(Row),
    Line(Whole),
}

impl Part {
    fn line(&mut self) -> Option<&mut Whole> {
        match self {
            Self::Line(line) => Some(line),
            Self::Row(_) => None,
        }
    }
}

impl Patch {
    pub fn new(path: &Path, diff: &str) -> Self {
        let mut parts = read(diff);
        mark(&mut parts);
        colour(path, &mut parts);
        let mut rows = Vec::with_capacity(parts.len());
        let mut last = 0;
        for part in parts {
            match part {
                Part::Row(row) => rows.push(row),
                Part::Line(line) => {
                    last = last.max(line.old.max(line.new).unwrap_or(0));
                    line.rows(&mut rows);
                }
            }
        }
        Self {
            split: Split::new(rows.iter().map(Row::kind)),
            rows: rows.into(),
            bytes: diff.len(),
            digits: last.max(1).ilog10() as usize + 1,
        }
    }
}

impl Whole {
    fn rows(self, rows: &mut Vec<Row>) {
        let mut start = 0;
        loop {
            let end = self.text.floor_char_boundary(start + BYTES);
            let first = start == 0;
            rows.push(Row::Line(Line {
                side: self.side,
                old: self.old.filter(|_| first),
                new: self.new.filter(|_| first),
                text: self.text[start..end].to_owned().into(),
                words: inside(&self.words, start..end),
                odd: inside(&self.odd, start..end),
                code: self
                    .code
                    .iter()
                    .filter_map(|(at, ink)| {
                        let (from, to) = (at.start.max(start), at.end.min(end));
                        (from < to).then(|| (from - start..to - start, *ink))
                    })
                    .collect(),
            }));
            if end == self.text.len() {
                break;
            }
            start = end;
        }
    }
}

fn read(diff: &str) -> Vec<Part> {
    let mut parts = Vec::new();
    let note = |text: &str| Part::Row(Row::Note(text.to_owned().into()));
    let mut old_mode = "";
    // The next line on each side, and how many are left of this hunk. Counting
    // tells a removed line `-- a` from the `--- a` above a file.
    let ([mut old, mut new], mut left) = ([0, 0], [0, 0]);
    for line in diff.split('\n') {
        if line.starts_with('\\') {
            parts.push(note("No line break at the end of the file"));
        } else if left != [0, 0] {
            let (sign, text) = line.split_at(line.len().min(1));
            let side = match sign {
                "+" => Side::Added,
                "-" => Side::Removed,
                _ => Side::Same,
            };
            let number = |on: bool, next: &mut u32, left: &mut u32| {
                on.then(|| {
                    (*next, *left) = (*next + 1, left.saturating_sub(1));
                    *next - 1
                })
            };
            parts.push(Part::Line(Whole {
                side,
                old: number(side != Side::Added, &mut old, &mut left[0]),
                new: number(side != Side::Removed, &mut new, &mut left[1]),
                text: text.to_owned(),
                words: Vec::new(),
                odd: Vec::new(),
                code: Vec::new(),
            }));
        } else if let Some(([(first, removed), (second, added)], name)) = hunk(line) {
            if first > 1 || second > 1 || !name.is_empty() {
                let (name, _) = written_out(name);
                parts.push(Part::Row(Row::Gap(name.into())));
            }
            ([old, new], left) = ([first, second], [removed, added]);
        } else if let Some(mode) = line.strip_prefix("old mode ") {
            old_mode = mode;
        } else if let Some(mode) = line.strip_prefix("new mode ") {
            parts.push(match (old_mode, mode) {
                ("100644", "100755") => note("Can now be run as a program"),
                ("100755", "100644") => note("Can no longer be run as a program"),
                (old, new) => note(&format!("Mode {old} → {new}")),
            });
        } else if let Some(mode) = line.strip_prefix("new file mode ") {
            match mode {
                "100755" => parts.push(note("Can be run as a program")),
                "120000" => parts.push(note("A link to")),
                "160000" => parts.push(note("A submodule")),
                _ => {}
            }
        }
    }
    let mut lines: Vec<_> = parts.iter_mut().filter_map(Part::line).collect();
    // A file with Windows line ends has one on every line. Only one that comes
    // or goes is worth showing.
    let windows = lines.iter().all(|line| line.text.ends_with('\r'));
    for line in &mut lines {
        let end = line.text.len() - usize::from(windows);
        let text = line.text[..end].replace('\t', "    ");
        (line.text, line.odd) = written_out(&text);
    }
    parts
}

/// Compares each run of removed lines with the added ones that follow it.
fn mark(parts: &mut [Part]) {
    let side = |part: &Part| match part {
        Part::Line(line) => line.side,
        Part::Row(_) => Side::Same,
    };
    let run = |parts: &[Part], from: usize, wanted: Side| {
        let more = parts[from..].iter().take_while(|part| side(part) == wanted);
        from + more.count()
    };
    let mut at = 0;
    while at < parts.len() {
        let middle = run(parts, at, Side::Removed);
        let end = run(parts, middle, Side::Added);
        if middle > at && end > middle {
            let text = |parts: &[Part]| {
                let lines = parts.iter().map(|part| match part {
                    Part::Line(line) => line.text.as_str(),
                    Part::Row(_) => "",
                });
                lines.collect::<Vec<_>>().join("\n")
            };
            let (old, new) = (text(&parts[at..middle]), text(&parts[middle..end]));
            let marks = changed_words(&old, &new).unwrap_or_default();
            for (range, words) in [at..middle, middle..end].into_iter().zip(marks) {
                let mut start = 0;
                for line in parts[range].iter_mut().filter_map(Part::line) {
                    let end = start + line.text.len();
                    line.words = inside(&words, start..end);
                    start = end + 1;
                }
            }
        }
        at = end.max(at + 1);
    }
}

/// Colours the code. What was there and what is there now are two texts, so a comment that
/// was opened in a removed line doesn't go on in the lines that stay.
fn colour(path: &Path, parts: &mut [Part]) {
    let (Some(mut old), Some(mut new)) = (CodeSide::of(path), CodeSide::of(path)) else {
        return;
    };
    for part in parts {
        match part {
            Part::Row(Row::Gap(_)) => {
                old.skip();
                new.skip();
            }
            Part::Row(_) => {}
            Part::Line(line) => {
                line.code = match line.side {
                    Side::Removed => old.line(&line.text),
                    Side::Added => new.line(&line.text),
                    Side::Same => {
                        old.line(&line.text);
                        new.line(&line.text)
                    }
                };
                line.code = apart(std::mem::take(&mut line.code), &line.words);
            }
        }
    }
}

/// The coloured parts without the words that changed. Those have a ground of their own, on
/// which only the colour of plain text can be read.
fn apart(code: Vec<(Range<usize>, Ink)>, words: &[Range<usize>]) -> Vec<(Range<usize>, Ink)> {
    let mut left = Vec::with_capacity(code.len());
    for (mut at, ink) in code {
        for word in words {
            if word.end <= at.start || word.start >= at.end {
                continue;
            }
            if at.start < word.start {
                left.push((at.start..word.start, ink));
            }
            at.start = word.end.min(at.end);
        }
        if at.start < at.end {
            left.push((at, ink));
        }
    }
    left
}

#[cfg(test)]
mod tests {
    use super::Row;
    use crate::{live::Ink, readable::Side};
    use std::path::Path;

    struct Patch;

    impl Patch {
        /// Most tests are about lines and not about a language.
        #[expect(clippy::new_ret_no_self)]
        fn new(diff: &str) -> super::Patch {
            super::Patch::new(Path::new("notes"), diff)
        }
    }

    #[test]
    fn code_has_colours_and_each_side_goes_on_with_its_own() {
        let diff = "@@ -1,4 +1,3 @@\n fn bake() {\n-    /* old\n-    still old */\n\
            +    let n = 1;\n }\n@@ -40,0 +39,1 @@\n+// \u{202e}more\n";
        let rows = super::Patch::new(Path::new("src/a.rs"), diff).rows;
        let inks = |row: &Row| match row {
            Row::Line(line) => {
                let code = line.code.iter();
                code.map(|(at, ink)| (line.text[at.clone()].to_owned(), *ink))
                    .collect()
            }
            _ => Vec::new(),
        };
        let ink = |text: &str, ink| (text.to_owned(), ink);
        let drawn: Vec<_> = rows.iter().map(inks).collect();
        assert_eq!(
            drawn,
            [
                vec![ink("fn", Ink::Word), ink("bake", Ink::Call)],
                vec![ink("/* old", Ink::Comment)],
                vec![ink("    still old */", Ink::Comment)],
                vec![ink("let", Ink::Word), ink("1", Ink::Number)],
                vec![],
                vec![],
                vec![ink("// \\u{202e}more", Ink::Comment)],
            ]
        );
        // The words that changed keep the colour of plain text.
        let diff = "@@ -1 +1 @@\n-let loaf = \"rye bread\";\n+let loaf = \"oat bread\";\n";
        let rows = super::Patch::new(Path::new("a.rs"), diff).rows;
        let text = |text: &str| ink(text, Ink::Text);
        let own = vec![ink("let", Ink::Word), text("\""), text(" bread\"")];
        assert_eq!([inks(&rows[0]), inks(&rows[1])], [own.clone(), own]);
    }

    /// Each row as a person sees it, with brackets around the marked words.
    fn drawn(diff: &str) -> Vec<String> {
        let rows = Patch::new(diff).rows;
        let row = |row: &Row| match row {
            Row::Gap(name) => format!("… {name}"),
            Row::Note(note) => format!("({note})"),
            Row::Line(line) => {
                let mut text = line.text.to_string();
                for word in line.words.iter().rev() {
                    text.insert(word.end, ']');
                    text.insert(word.start, '[');
                }
                let number = |n: Option<u32>| n.map_or("·".into(), |n| n.to_string());
                let sign = match line.side {
                    Side::Same => " ",
                    side => side.sign(),
                };
                format!("{} {} {sign}{text}", number(line.old), number(line.new))
            }
        };
        rows.iter().map(row).collect()
    }

    #[test]
    fn lines_have_the_numbers_of_both_files_and_no_header() {
        let diff = "diff --git a/a.rs b/a.rs\nindex 1..2 100644\n--- a/a.rs\n+++ b/a.rs\n\
            @@ -1,3 +1,3 @@\n one\n--- two\n+++ 2\n three\n\
            @@ -10,2 +10,3 @@ fn bake(loaf: Loaf)\n ten\n+\televen\n twelve\n\
            \\ No newline at end of file\n";
        assert_eq!(
            drawn(diff),
            [
                "1 1  one",
                "2 · −-- two",
                "· 2 +++ 2",
                "3 3  three",
                "… fn bake(loaf: Loaf)",
                "10 10  ten",
                "· 11 +    eleven",
                "11 12  twelve",
                "(No line break at the end of the file)",
            ]
        );
        assert_eq!(Patch::new(diff).digits, 2);
    }

    #[test]
    fn permissions_are_told_in_words() {
        let mode = "diff --git a/run b/run\nold mode 100644\nnew mode 100755\n";
        assert_eq!(drawn(mode), ["(Can now be run as a program)"]);
        let moved = "similarity index 100%\nrename from a\nrename to b\n";
        assert!(drawn(moved).is_empty());
        let new = "new file mode 100644\n--- /dev/null\n+++ b/a\n@@ -0,0 +1 @@\n+one\n";
        assert_eq!(drawn(new), ["· 1 +one"]);
    }

    #[test]
    fn nothing_hides_in_a_line() {
        let diff = "@@ -1 +1 @@\n-if (user) {}\n+if (user\u{202e}) {} \\u{202e}\n";
        let rows = Patch::new(diff).rows;
        let Row::Line(line) = &rows[1] else {
            panic!("a line")
        };
        assert_eq!(line.text, "if (user\\u{202e}) {} \\u{202e}");
        // Only the one that was a hidden character.
        assert_eq!(line.odd.len(), 1);
        assert_eq!(&line.text[line.odd[0].clone()], "\\u{202e}");
        assert_eq!(line.odd[0].start, 8);
        // A Windows line end shows only where it comes or goes.
        assert_eq!(
            drawn("@@ -1,2 +1,2 @@\n one\r\n-two\r\n+2\r\n"),
            ["1 1  one", "2 · −two", "· 2 +2"]
        );
        assert_eq!(
            drawn("@@ -1 +1 @@\n-one\r\n+one\n"),
            ["1 · −one[\\r]", "· 1 +one"]
        );
    }

    #[test]
    fn a_long_line_is_drawn_in_parts_that_leave_nothing_out() {
        let long = "é".repeat(3000);
        let patch = Patch::new(&format!("@@ -0,0 +1 @@\n+{long}\n"));
        let lines = patch.rows.iter().map(|row| match row {
            Row::Line(line) => line,
            _ => panic!("a line"),
        });
        let lines: Vec<_> = lines.collect();
        let text: String = lines.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(text, long);
        let numbers: Vec<_> = lines.iter().map(|line| line.new).collect();
        assert_eq!(numbers, [Some(1), None, None]);
    }
}
