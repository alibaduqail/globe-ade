//! Colours the code blocks of a reply, and the files that Files shows.
//!
//! It reads one line after the other and knows strings, comments, numbers and the words of a
//! language, not its grammar. So a block that starts or ends in the middle of a function is
//! coloured like any other, a line keeps its colours once the next one has begun, and a block that
//! grows is only read on from its last line.
use crate::ui::{self, Shade};
use gpui::{App, HighlightStyle};
use gpui_base::text::TextViewDefaults;
use gpui_component::input::TextDecoration;
use std::{ffi::OsStr, ops::Range, path::Path, sync::Mutex};

/// Colours the code of every text view. Again after a change of contrast, because a block that is
/// on screen keeps its colours otherwise.
pub(crate) fn install(cx: &mut App) {
    let colours = Mutex::new(Colours::default());
    TextViewDefaults::global(cx)
        .with_code_block_highlighter(move |block| {
            let (Some(language), Ok(mut colours)) = (block.lang(), colours.lock()) else {
                return Vec::new();
            };
            let spans = colours.of(&language, &block.code());
            spans
                .into_iter()
                .map(|(at, ink)| (at, ink.style()))
                .collect()
        })
        .install(cx);
}

/// The most text of a file that is coloured. The editor goes through all the
/// places for each frame.
const FILE: usize = 256 * 1024;

/// The coloured places of a file, found by its name.
pub(crate) struct Coloured(Spans);

impl Coloured {
    pub fn new(path: &Path, code: &str) -> Self {
        let language = Language::of(path).filter(|_| code.len() <= FILE);
        let mut spans = Vec::new();
        if let Some(language) = language {
            let (mut at, mut state) = (0, State::Code);
            for line in code.split_inclusive('\n') {
                language.read(line, at, &mut state, &mut spans);
                at += line.len();
            }
        }
        Self(spans)
    }

    pub fn styles(&self) -> Vec<TextDecoration> {
        let places = self.0.iter();
        places
            .map(|(at, ink)| TextDecoration::new(at.clone(), ink.style()))
            .collect()
    }
}

/// Reads the lines of one side of a change, one after the other.
pub(crate) struct Side {
    language: &'static Language,
    state: State,
}

impl Side {
    /// Nothing for a file in no language that is known here.
    pub fn of(path: &Path) -> Option<Self> {
        let state = State::Code;
        Language::of(path).map(|language| Self { language, state })
    }

    pub fn line(&mut self, line: &str) -> Spans {
        let mut spans = Vec::new();
        self.language.read(line, 0, &mut self.state, &mut spans);
        spans
    }

    /// Lines were left out here, and nobody knows what they opened.
    pub fn skip(&mut self) {
        self.state = State::Code;
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Ink {
    Word,
    Text,
    Number,
    Comment,
    /// A type, or the name before a value.
    Type,
    Call,
    Added,
    Removed,
    /// Where a part of a diff belongs.
    Place,
}

impl Ink {
    #[cfg(test)]
    pub const ALL: [Self; 6] = [
        Self::Word,
        Self::Text,
        Self::Number,
        Self::Comment,
        Self::Type,
        Self::Call,
    ];

    pub fn style(self) -> HighlightStyle {
        HighlightStyle {
            color: Some(self.shade().into()),
            ..HighlightStyle::default()
        }
    }

    /// The same on the ground of an added or removed line, where a comment needs more ink.
    pub fn on_a_change(self) -> HighlightStyle {
        match self {
            Self::Comment => HighlightStyle {
                color: Some(ui::MUTED.into()),
                ..HighlightStyle::default()
            },
            _ => self.style(),
        }
    }

    fn shade(self) -> Shade {
        match self {
            Self::Word => ui::CODE_WORD,
            Self::Text => ui::CODE_TEXT,
            Self::Number => ui::CODE_NUMBER,
            Self::Comment => ui::FAINT,
            Self::Type | Self::Place => ui::CODE_TYPE,
            Self::Call => ui::CODE_CALL,
            Self::Added => ui::ADDED,
            Self::Removed => ui::REMOVED,
        }
    }
}

pub(crate) type Spans = Vec<(Range<usize>, Ink)>;

/// How many growing blocks are remembered. Several agents can write code at once.
const BLOCKS: usize = 4;

/// Remembers the blocks it read last, up to their last whole line.
#[derive(Default)]
struct Colours {
    blocks: Vec<Block>,
    /// How many bytes it has read.
    #[cfg(test)]
    read: usize,
}

struct Block {
    language: &'static Language,
    code: String,
    state: State,
    spans: Spans,
}

impl Colours {
    fn of(&mut self, language: &str, code: &str) -> Spans {
        let Some(language) = Language::named(language) else {
            return Vec::new();
        };
        let known = self.blocks.iter().position(|block| {
            std::ptr::eq(block.language, language)
                && !block.code.is_empty()
                && code.starts_with(&block.code)
        });
        let mut block = match known {
            Some(known) => self.blocks.remove(known),
            None => Block {
                language,
                code: String::new(),
                state: State::Code,
                spans: Vec::new(),
            },
        };
        let whole = code.rfind('\n').map_or(0, |end| end + 1);
        for line in code[block.code.len()..whole].split_inclusive('\n') {
            #[cfg(test)]
            (self.read += line.len());
            let at = block.code.len();
            language.read(line, at, &mut block.state, &mut block.spans);
            block.code.push_str(line);
        }
        // The last line can still change, so nothing of it is kept.
        let mut spans = block.spans.clone();
        #[cfg(test)]
        (self.read += code.len() - whole);
        language.read(&code[whole..], whole, &mut block.state.clone(), &mut spans);
        self.blocks.push(block);
        if self.blocks.len() > BLOCKS {
            self.blocks.remove(0);
        }
        spans
    }
}

/// What a line starts in.
#[derive(Clone, Copy)]
enum State {
    Code,
    Comment,
    /// A text that ends with this.
    Text(&'static str),
    /// In a diff, past the names of the files.
    Lines,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Code,
    /// Its words count in capitals too.
    Query,
    /// Words with tags in between.
    Page,
    /// Lines that were added and removed.
    Changes,
}

struct Language {
    /// With a space around each.
    names: &'static str,
    kind: Kind,
    /// What starts a comment up to the end of the line.
    comment: &'static [&'static str],
    /// What a comment of several lines starts and ends with.
    comments: Option<(&'static str, &'static str)>,
    /// What a text of several lines starts and ends with.
    texts: &'static [&'static str],
    /// Whether `'a'` is one letter, and `'a` alone means something else.
    letters: bool,
    /// What follows a name that has a value.
    value: Option<u8>,
    /// The words that belong to the language, with a space around each.
    words: &'static str,
}

const PLAIN: Language = Language {
    names: "",
    kind: Kind::Code,
    comment: &[],
    comments: None,
    texts: &[],
    letters: false,
    value: None,
    words: "",
};

const SLASHES: Language = Language {
    comment: &["//"],
    comments: Some(("/*", "*/")),
    ..PLAIN
};

const HASH: Language = Language {
    comment: &["#"],
    ..PLAIN
};

static DIFF: Language = Language {
    names: " diff patch ",
    kind: Kind::Changes,
    ..PLAIN
};

static LANGUAGES: &[Language] = &[
    Language {
        names: " rust rs ",
        letters: true,
        words: " as async await break const continue crate dyn else enum extern false fn for if impl \
            in let loop match mod move mut pub ref return self static struct super trait true \
            type unsafe use where while ",
        ..SLASHES
    },
    Language {
        names: " typescript ts tsx javascript js jsx mjs cjs mts ",
        texts: &["`"],
        words: " abstract as async await break case catch class const continue debugger declare \
            default delete do else enum export extends false finally for from function if \
            implements import in instanceof interface keyof let new null of private protected \
            public readonly return satisfies static super switch this throw true try type typeof \
            undefined var void while yield ",
        ..SLASHES
    },
    Language {
        names: " python py python3 pycon ipython ",
        texts: &["\"\"\"", "'''"],
        words: " False None True and as assert async await break case class continue def del elif \
            else except finally for from global if import in is lambda match nonlocal not or \
            pass raise return self try while with yield ",
        ..HASH
    },
    Language {
        names: " go golang ",
        texts: &["`"],
        letters: true,
        words: " break case chan const continue default defer else fallthrough false for func go goto \
            if import interface map nil package range return select struct switch true type var ",
        ..SLASHES
    },
    // Close enough to each other to share their words.
    Language {
        names: " c h cpp c++ cc hpp objc objective-c java kotlin kt csharp cs c# swift dart scala php \
            zig proto groovy ",
        texts: &["\"\"\""],
        letters: true,
        words: " abstract actor any as async auto await bool boolean break case catch char class \
            const constexpr continue def default defer delete do double echo else enum explicit \
            extends extension extern false final finally float fn for foreach fun func function \
            guard if implements import in inline instanceof int interface internal is let long \
            message mut namespace new nil null nullptr object operator override package private \
            protected protocol pub public repeat return sealed self short signed sizeof static \
            struct super switch template this throw throws trait true try typealias typedef \
            typename union unsigned using val var virtual void volatile when where while yield ",
        ..SLASHES
    },
    Language {
        names: " ruby rb elixir ex exs ",
        words: " alias and begin break case class cond def defmodule defp do else elsif end ensure \
            false fn for if import in module next nil not or raise require rescue return self \
            super then true unless until use when while with yield ",
        ..HASH
    },
    Language {
        names: " bash sh shell zsh fish console shell-session dockerfile docker makefile make ",
        words: " ADD ARG CMD COPY ENTRYPOINT ENV EXPOSE FROM RUN USER VOLUME WORKDIR case cd do done \
            echo elif else esac exec exit export fi for function if in local return set source \
            sudo then until while ",
        ..HASH
    },
    Language {
        names: " sql postgres postgresql mysql sqlite ",
        kind: Kind::Query,
        comment: &["--"],
        comments: Some(("/*", "*/")),
        words: " add all alter and as asc begin between by case column commit constraint create cross \
            default delete desc distinct drop else end exists false foreign from full group \
            having if in index inner insert into is join key left like limit not null offset on \
            or order outer over partition primary references returning right rollback select set \
            table then true union unique update using values view when where with ",
        ..PLAIN
    },
    Language {
        names: " lua ",
        comment: &["--"],
        words: " and break do else elseif end false for function if in local nil not or repeat return \
            then true until while ",
        ..PLAIN
    },
    Language {
        names: " json jsonc json5 ",
        value: Some(b':'),
        words: " true false null ",
        ..SLASHES
    },
    Language {
        names: " yaml yml ",
        value: Some(b':'),
        words: " true false null yes no ",
        ..HASH
    },
    Language {
        names: " toml ini env dotenv properties ",
        texts: &["\"\"\""],
        value: Some(b'='),
        words: " true false ",
        ..HASH
    },
    Language {
        names: " css scss less ",
        comments: Some(("/*", "*/")),
        value: Some(b':'),
        ..PLAIN
    },
    Language {
        names: " html xml svg vue svelte ",
        kind: Kind::Page,
        comments: Some(("<!--", "-->")),
        value: Some(b'='),
        ..PLAIN
    },
];

impl Language {
    fn of(path: &Path) -> Option<&'static Self> {
        // A file such as `Makefile` has no ending.
        let kind = path.extension().or_else(|| path.file_name());
        kind.and_then(OsStr::to_str).and_then(Self::named)
    }

    fn named(name: &str) -> Option<&'static Self> {
        let name = format!(" {} ", name.to_ascii_lowercase());
        let mut all = LANGUAGES.iter().chain([&DIFF]);
        all.find(|language| language.names.contains(&name))
    }

    /// Whether `word` belongs to the language.
    fn knows(&self, word: &str) -> bool {
        let word = format!(" {word} ");
        memchr::memmem::find(self.words.as_bytes(), word.as_bytes()).is_some()
    }

    /// Reads one line, which starts at `at` in the code.
    fn read(&self, line: &str, at: usize, state: &mut State, spans: &mut Spans) {
        let line = line.trim_end_matches(['\n', '\r']);
        let mut push = |from: usize, to: usize, ink| {
            if from < to {
                spans.push((at + from..at + to, ink));
            }
        };
        if self.kind == Kind::Changes {
            if let Some(ink) = changed(line, state) {
                push(0, line.len(), ink);
            }
            return;
        }
        let bytes = line.as_bytes();
        let mut i = 0;
        // Where something that started before `from` ends.
        let end_of = |mark: &str, from: usize| {
            let found = line.get(from..).and_then(|rest| rest.find(mark));
            found.map(|n| from + n + mark.len())
        };
        while i < line.len() {
            let open = match *state {
                State::Comment => self.comments.map(|(_, end)| (end, Ink::Comment)),
                State::Text(end) => Some((end, Ink::Text)),
                _ => None,
            };
            if let Some((mark, ink)) = open {
                let end = end_of(mark, i);
                push(i, end.unwrap_or(line.len()), ink);
                let Some(end) = end else { return };
                *state = State::Code;
                i = end;
                continue;
            }
            let rest = &line[i..];
            let apart = i == 0 || bytes[i - 1].is_ascii_whitespace();
            // `$#` and `a#b` are no comments, and neither is the address in `http://`.
            let starts = |mark: &str| rest.starts_with(mark) && (apart || mark == "//");
            if self.comment.iter().any(|mark| starts(mark)) && !line[..i].ends_with(':') {
                push(i, line.len(), Ink::Comment);
                return;
            }
            if let Some((open, end)) = self.comments
                && rest.starts_with(open)
            {
                let end = end_of(end, i + open.len());
                push(i, end.unwrap_or(line.len()), Ink::Comment);
                let Some(end) = end else {
                    *state = State::Comment;
                    return;
                };
                i = end;
                continue;
            }
            if let Some(mark) = self.texts.iter().find(|mark| rest.starts_with(**mark)) {
                let end = end_of(mark, i + mark.len());
                push(i, end.unwrap_or(line.len()), Ink::Text);
                let Some(end) = end else {
                    *state = State::Text(mark);
                    return;
                };
                i = end;
                continue;
            }
            let byte = bytes[i];
            // Around the words of a page, a quote is only a quote.
            let quotes = self.kind != Kind::Page || line[..i].ends_with('=');
            if quotes && matches!(byte, b'"' | b'\'') {
                let end = quoted(bytes, i);
                let is_letter = |end: usize| end - i <= 4 || bytes[i + 1] == b'\\';
                let end = match end {
                    // An apostrophe, or the lifetime of a reference.
                    None if byte == b'\'' => None,
                    Some(end) if byte == b'\'' && self.letters && !is_letter(end) => None,
                    None => Some(line.len()),
                    end => end,
                };
                let Some(end) = end else {
                    i += 1;
                    continue;
                };
                let ink = match self.names_value(&line[end..]) {
                    true => Ink::Type,
                    false => Ink::Text,
                };
                push(i, end, ink);
                i = end;
                continue;
            }
            if byte.is_ascii_digit() {
                let more = |n: usize| {
                    let digit = |at: usize| bytes.get(at).is_some_and(u8::is_ascii_digit);
                    bytes[n].is_ascii_alphanumeric()
                        || bytes[n] == b'_'
                        || bytes[n] == b'.' && digit(n + 1) && bytes[n - 1] != b'.'
                };
                let end = (i + 1..line.len()).find(|n| !more(*n));
                let end = end.unwrap_or(line.len());
                push(i, end, Ink::Number);
                i = end;
                continue;
            }
            let dashed = self.value.is_some();
            let in_word = |c: char| c.is_alphanumeric() || c == '_' || dashed && c == '-';
            let word = rest.find(|c| !in_word(c)).unwrap_or(rest.len());
            if word == 0 {
                i += rest.chars().next().map_or(1, char::len_utf8);
                continue;
            }
            if let Some(ink) = self.word(&line[..i], &rest[..word], &rest[word..]) {
                push(i, i + word, ink);
            }
            i += word;
        }
    }

    /// Whether `after` makes a name out of what is before it.
    fn names_value(&self, after: &str) -> bool {
        let after = after.trim_ascii_start().as_bytes();
        self.value.is_some()
            && after.first() == self.value.as_ref()
            && !after[1..].starts_with(b"//")
    }

    fn word(&self, before: &str, word: &str, after: &str) -> Option<Ink> {
        if self.knows(word) || self.kind == Kind::Query && self.knows(&word.to_ascii_lowercase()) {
            return Some(Ink::Word);
        }
        if self.kind == Kind::Page && (before.ends_with('<') || before.ends_with("</")) {
            return Some(Ink::Word);
        }
        if self.names_value(after) {
            return Some(Ink::Type);
        }
        if self.value.is_some() {
            return None;
        }
        if after.starts_with('(') || after.starts_with("!(") || after.starts_with("![") {
            return Some(Ink::Call);
        }
        let first = word.chars().next()?;
        let shouts = word.len() > 1 && !word.contains(char::is_lowercase);
        (first.is_uppercase() && !shouts).then_some(Ink::Type)
    }
}

/// The colour of a line of a diff.
fn changed(line: &str, state: &mut State) -> Option<Ink> {
    if line.starts_with("diff ") {
        *state = State::Code;
    }
    if line.starts_with("@@") {
        *state = State::Lines;
        return Some(Ink::Place);
    }
    // Later, a line that starts like this was removed or added.
    let names = ["diff ", "index ", "--- ", "+++ "];
    if matches!(state, State::Code) && names.iter().any(|name| line.starts_with(name)) {
        return Some(Ink::Comment);
    }
    match line.bytes().next()? {
        b'+' => Some(Ink::Added),
        b'-' => Some(Ink::Removed),
        _ => None,
    }
}

/// Where the text in quotes that starts at `from` ends, if it does.
fn quoted(line: &[u8], from: usize) -> Option<usize> {
    let mut at = from + 1;
    while at < line.len() {
        match line[at] {
            b'\\' => at += 1,
            byte if byte == line[from] => return Some(at + 1),
            _ => {}
        }
        at += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{Coloured, Colours, FILE, Ink, Spans};
    use std::path::Path;

    fn inks<'a>(code: &'a str, spans: &Spans) -> Vec<(&'a str, Ink)> {
        spans
            .iter()
            .map(|(at, ink)| (&code[at.clone()], *ink))
            .collect()
    }

    fn read<'a>(language: &str, code: &'a str) -> Vec<(&'a str, Ink)> {
        inks(code, &Colours::default().of(language, code))
    }

    #[test]
    fn a_file_is_coloured_by_its_name_unless_it_is_long() {
        let first = |name: &str, code: &str| {
            let places = Coloured::new(Path::new(name), code).0;
            places
                .first()
                .map(|(at, ink)| (code[at.clone()].to_owned(), *ink))
        };
        let code = "x\nfn run() {}\n";
        assert_eq!(first("src/a.rs", code), Some(("fn".into(), Ink::Word)));
        let rule = "# all\nall: a\n";
        assert_eq!(
            first("Makefile", rule),
            Some(("# all".into(), Ink::Comment))
        );
        assert_eq!(first("notes", code), None);
        assert_eq!(first("a.rs", &code.repeat(FILE / code.len() + 1)), None);
    }

    #[test]
    fn code_has_the_colours_of_its_language() {
        use Ink::{Call, Comment, Number, Text, Type, Word};
        type Case<'a> = (&'a str, &'a str, &'a [(&'a str, Ink)]);
        let cases: &[Case] = &[
            (
                "rust",
                "fn run<'a>(x: &'a Loaf) { print!(\"{}\", 'b'); } // 1",
                &[
                    ("fn", Word),
                    ("Loaf", Type),
                    ("print", Call),
                    ("\"{}\"", Text),
                    ("'b'", Text),
                    ("// 1", Comment),
                ],
            ),
            (
                "TS",
                "/* a\nb */ const n = 1.5; `x\n${y}`; it's",
                &[
                    ("/* a", Comment),
                    ("b */", Comment),
                    ("const", Word),
                    ("1.5", Number),
                    ("`x", Text),
                    ("${y}`", Text),
                ],
            ),
            (
                "json",
                "{ \"left\": 6, \"ok\": true, \"u\": \"http://x\" }",
                &[
                    ("\"left\"", Type),
                    ("6", Number),
                    ("\"ok\"", Type),
                    ("true", Word),
                    ("\"u\"", Type),
                    ("\"http://x\"", Text),
                ],
            ),
            (
                "yaml",
                "runs-on: linux # here\nurl: http://x",
                &[("runs-on", Type), ("# here", Comment), ("url", Type)],
            ),
            ("bash", "echo $# 'a b'", &[("echo", Word), ("'a b'", Text)]),
            (
                "sql",
                "SELECT a -- all",
                &[("SELECT", Word), ("-- all", Comment)],
            ),
            (
                "html",
                "<p id=\"a\">é</p>",
                &[("p", Word), ("id", Type), ("\"a\"", Text), ("p", Word)],
            ),
            ("text", "let it be", &[]),
        ];
        for (language, code, expected) in cases {
            assert_eq!(&read(language, code), expected, "{code}");
        }
    }

    #[test]
    fn a_diff_shows_what_was_added_and_removed() {
        let code = "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n same\n--- old\n+new\n";
        use Ink::{Added, Comment, Place, Removed};
        assert_eq!(
            read("diff", code),
            [
                ("diff --git a/x b/x", Comment),
                ("--- a/x", Comment),
                ("+++ b/x", Comment),
                ("@@ -1 +1 @@", Place),
                ("--- old", Removed),
                ("+new", Added),
            ]
        );
        assert_eq!(read("diff", "- a\n+ b"), [("- a", Removed), ("+ b", Added)]);
    }

    #[test]
    fn a_growing_block_is_read_once() {
        let line = "    let total = rows.iter().map(|row| row[\"amount\"]).sum(); // all\n";
        let texts = [line.repeat(60), format!("/* {}", line.repeat(60))];
        let mut colours = Colours::default();
        // Two agents write at once, five bytes at a time.
        for end in (5..texts[0].len()).step_by(5) {
            for text in &texts {
                colours.of("rust", &text[..end]);
            }
        }
        // Reading the whole block for each piece would take 2.4 million bytes for each.
        let written = 2 * texts[0].len();
        assert!(colours.read < written * 10, "{}", colours.read);
        for text in &texts {
            let whole = Colours::default().of("rust", text);
            assert_eq!(colours.of("rust", text), whole);
        }
    }

    #[test]
    fn any_text_can_be_code() {
        let odd = "é'\u{301}\"\\\n'\\\n0x🍊..1.\n<!-- 🍊\n\"\"\"\n+🍊\n@@";
        for language in super::LANGUAGES.iter().chain([&super::DIFF]) {
            let name = language.names.split_whitespace().next().unwrap();
            for (end, _) in odd.char_indices() {
                for (at, _) in Colours::default().of(name, &odd[..end]) {
                    assert!(odd.get(at.clone()).is_some(), "{at:?} in {odd:?}");
                }
            }
        }
    }
}
