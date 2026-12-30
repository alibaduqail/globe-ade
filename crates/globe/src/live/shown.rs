//! What the text view gets for a row of a reply.
//!
//! It is the row's own text with a few additions, so that everything the agent wrote can be read
//! and a click on it goes where it should: tags show as text, the path of a file becomes a link,
//! hidden characters show as marks, and a picture from elsewhere becomes a link to it.
use super::{
    chunks::{closes_fence, indent, opens_fence},
    links::{Target, is_disguised, names_file, says_another},
};
use globe_core::readable::visible;
use gpui::SharedString;
use std::{ops::Range, path::Path};

pub(crate) struct Shown {
    pub text: SharedString,
    edits: Vec<Edit>,
    /// The address of each link, and whether its words give another one.
    links: Vec<(String, bool)>,
    /// Addresses that stand in the text themselves.
    bare: Vec<String>,
}

/// Some bytes of the row, and how many the text view gets for them.
struct Edit {
    at: Range<usize>,
    len: usize,
}

/// Which side of something added at a place is meant.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Side {
    Before,
    After,
}

impl Shown {
    /// `folder` is where the agent works. The paths of its files become links.
    pub fn new(text: SharedString, folder: &Path) -> Self {
        let mut writer = Writer {
            text: &text,
            folder,
            out: String::new(),
            copied: 0,
            edits: Vec::new(),
            links: Vec::new(),
            bare: Vec::new(),
        };
        writer.read();
        let Writer {
            mut out,
            copied,
            edits,
            links,
            bare,
            ..
        } = writer;
        let text = match edits.is_empty() {
            true => text,
            false => {
                out.push_str(&text[copied..]);
                out.into()
            }
        };
        Self {
            text,
            edits,
            links,
            bare,
        }
    }

    /// Where a byte of the row is in the text.
    pub fn at(&self, place: usize, side: Side) -> usize {
        let mut shown = place;
        for edit in &self.edits {
            let added = edit.at.is_empty() && edit.at.start == place;
            if edit.at.start > place || added && side == Side::Before {
                break;
            }
            if place < edit.at.end {
                shown -= place - edit.at.start;
                break;
            }
            shown = shown + edit.len - edit.at.len();
        }
        shown
    }

    /// Whether the reader knows where a link to `address` leads, because the text says so or
    /// doesn't say anything else.
    pub fn is_clear(&self, address: &str) -> bool {
        let mut links = self.links.iter().filter(|(link, _)| link == address);
        let plain = address.strip_prefix("mailto:").unwrap_or(address);
        let plain =
            |text: &String| text.contains(plain) || format!("http://{text}").starts_with(address);
        match links.next() {
            Some((_, other)) => !other && links.all(|(_, other)| !other),
            None => !is_disguised(address) && self.bare.iter().any(plain),
        }
    }
}

struct Writer<'a> {
    text: &'a str,
    folder: &'a Path,
    out: String,
    /// How much of `text` is in `out`.
    copied: usize,
    edits: Vec<Edit>,
    links: Vec<(String, bool)>,
    bare: Vec<String>,
}

/// `[words](address)`, or the same for a picture.
struct Link {
    words: Range<usize>,
    address: String,
    end: usize,
}

impl Writer<'_> {
    fn put(&mut self, at: Range<usize>, new: &str) {
        self.out.push_str(&self.text[self.copied..at.start]);
        self.out.push_str(new);
        self.copied = at.end;
        let len = new.len();
        self.edits.push(Edit { at, len });
    }

    fn read(&mut self) {
        let bytes = self.text.as_bytes();
        // The start of the open fence, and whether a list or indented code goes on.
        let (mut fence, mut list, mut code, mut blank) = (None, false, false, true);
        let (mut at, mut prose) = (0, 0);
        for line in self.text.split_inclusive('\n') {
            let (from, line) = (at, line.as_bytes());
            at += line.len();
            let is_blank = line.trim_ascii().is_empty();
            let as_is = match fence {
                Some(open) => {
                    if closes_fence(&bytes[open..], line) {
                        fence = None;
                    }
                    true
                }
                None if opens_fence(line) => {
                    fence = Some(from);
                    true
                }
                None => {
                    list |= line.trim_ascii_start().starts_with(b"- ")
                        || line.first().is_some_and(u8::is_ascii_digit)
                        || line.first().is_some_and(|b| b"-*+".contains(b));
                    code = !is_blank && !list && indent(line) >= 4 && (blank || code);
                    code
                }
            };
            blank = is_blank;
            if as_is {
                self.prose(prose..from);
                self.marks(from..at);
                prose = at;
            }
        }
        self.prose(prose..at);
    }

    /// Writes out what doesn't show, in text that needs nothing else.
    fn marks(&mut self, part: Range<usize>) {
        if self.text[part.clone()].is_ascii() && !self.text[part.clone()].contains(is_control) {
            return;
        }
        for (i, c) in self.text[part.clone()].char_indices() {
            self.mark(part.start + i, c);
        }
    }

    fn mark(&mut self, at: usize, c: char) {
        let end = at + c.len_utf8();
        if c == '\r' && self.text[end..].starts_with('\n') || joins(self.text, at, c) {
            return;
        }
        let shown = visible(&self.text[at..end]);
        if shown != self.text[at..end] {
            self.put(at..end, &shown);
        }
    }

    fn prose(&mut self, part: Range<usize>) {
        let bytes = self.text.as_bytes();
        let mut at = part.start;
        while at < part.end {
            let word = at == part.start || !bytes[at - 1].is_ascii_alphanumeric();
            at = match bytes[at] {
                b'\\' if at + 1 < part.end && bytes[at + 1].is_ascii() => at + 2,
                b'`' => self.code(at, part.end, true),
                b'<' => self.tag(at, part.end),
                b'!' if bytes[at + 1..part.end].starts_with(b"[") => self.picture(at, part.end),
                b'[' => match self.link(at, part.end) {
                    Some(link) => {
                        self.words(link.words.clone());
                        self.know(&link);
                        link.end
                    }
                    None => self.definition(at, part.end).unwrap_or(at + 1),
                },
                byte if word && (byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'/') => {
                    self.word(at, part.end)
                }
                _ => {
                    let c = self.text[at..].chars().next().unwrap_or(' ');
                    self.mark(at, c);
                    at + c.len_utf8()
                }
            };
        }
    }

    /// The words of a link. There is no link in a link.
    fn words(&mut self, part: Range<usize>) {
        let mut at = part.start;
        while at < part.end {
            at = match self.text.as_bytes()[at] {
                b'`' => self.code(at, part.end, false),
                b'<' => self.tag(at, part.end),
                _ => {
                    let c = self.text[at..].chars().next().unwrap_or(' ');
                    self.mark(at, c);
                    at + c.len_utf8()
                }
            };
        }
    }

    /// Code in a sentence. The path of a file becomes a link.
    fn code(&mut self, at: usize, limit: usize, link: bool) -> usize {
        let text = self.text;
        let ticks = |from: usize| text[from..limit].bytes().take_while(|b| *b == b'`').count();
        let open = ticks(at);
        let (inside, mut close) = (at + open, at + open);
        loop {
            let Some(next) = text[close..limit].find('`') else {
                return inside;
            };
            close += next;
            match ticks(close) {
                n if n == open => break,
                n => close += n,
            }
        }
        let end = close + open;
        if text[inside..close].contains("\n\n") {
            return inside;
        }
        let path = &text[inside..close];
        let target = (link && names_file(path)).then(|| Target::of(path, self.folder));
        let opens = matches!(target, Some(Some(Target::File { .. })));
        if opens {
            self.put(at..at, "[");
        }
        self.marks(inside..close);
        if opens {
            self.put(end..end, &format!("](<{path}>)"));
        }
        end
    }

    /// A tag shows as it was written. The Markdown view would swallow one it doesn't know, such as
    /// the type in `Vec<String>`.
    fn tag(&mut self, at: usize, limit: usize) -> usize {
        let rest = &self.text[at + 1..limit];
        if let Some(inside) = rest.split_once('>').map(|(inside, _)| inside) {
            let end = at + inside.len() + 2;
            let name = inside.trim_end_matches(['/', ' ']);
            // Only this one is of use to a reader, in the cell of a table.
            if name.eq_ignore_ascii_case("br") {
                return end;
            }
            let link = ["http://", "https://", "mailto:"];
            if link.iter().any(|scheme| inside.starts_with(scheme))
                && !inside.contains(char::is_whitespace)
            {
                self.bare.push(inside.to_owned());
                return end;
            }
        }
        self.put(at..at, "\\");
        at + 1
    }

    /// A file of the project stays a picture. Anything else is never loaded, and becomes a link.
    fn picture(&mut self, at: usize, limit: usize) -> usize {
        let Some(link) = self.link(at + 1, limit) else {
            return at + 1;
        };
        let target = Target::of(&link.address, self.folder);
        if target.as_ref().is_some_and(Target::is_picture) {
            return link.end;
        }
        self.put(at..at + 1, "");
        if link.words.is_empty() {
            let name = link.address.rsplit('/').next().unwrap_or_default();
            let name = name.replace(['[', ']', '`', '<', '\\'], "");
            self.put(
                link.words.clone(),
                if name.is_empty() { "Picture" } else { &name },
            );
        } else {
            self.words(link.words.clone());
        }
        self.know(&link);
        link.end
    }

    fn link(&self, at: usize, limit: usize) -> Option<Link> {
        let text = &self.text[..limit];
        let bytes = text.as_bytes();
        // The bracket that closes this one. Code inside can have its own.
        let (mut close, mut depth, mut code) = (at, 0, false);
        loop {
            match *bytes.get(close)? {
                b'\\' => close += 1,
                b'`' => code = !code,
                b'\n' if bytes.get(close + 1) == Some(&b'\n') => return None,
                b'[' if !code => depth += 1,
                b']' if !code => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                break;
            }
            close += 1;
        }
        let rest = text.get(close + 1..)?.strip_prefix('(')?;
        let from = close + 2;
        let (address, after) = match rest.strip_prefix('<') {
            Some(rest) => {
                let end = rest
                    .find(['>', '\n'])
                    .filter(|end| rest[*end..].starts_with('>'))?;
                (&rest[..end], from + end + 2)
            }
            None => {
                let mut depth = 0;
                let end = rest.find(|c: char| {
                    depth += i32::from(c == '(') - i32::from(c == ')');
                    c.is_whitespace() || depth < 0
                })?;
                (&rest[..end], from + end)
            }
        };
        // A title can follow.
        let end = after
            + text[after..]
                .find([')', '\n'])
                .filter(|n| text[after + n..].starts_with(')'))?;
        Some(Link {
            words: at + 1..close,
            address: address.to_owned(),
            end: end + 1,
        })
    }

    /// The end of a line like `[id]: address`, which nobody sees.
    fn definition(&self, at: usize, limit: usize) -> Option<usize> {
        let line = self.text[at..limit].lines().next()?;
        let starts = self.text[..at].rsplit('\n').next()?.trim().is_empty();
        let (id, _) = line.split_once("]:")?;
        (starts && !id[1..].contains(['[', ']'])).then_some(at + line.len())
    }

    fn know(&mut self, link: &Link) {
        let other = says_another(&self.text[link.words.clone()], &link.address);
        self.links.push((link.address.clone(), other));
    }

    /// An address, or a path with a line such as `src/store.ts:12`.
    fn word(&mut self, at: usize, limit: usize) -> usize {
        let rest = &self.text[at..limit];
        let end = |c: char| c.is_whitespace() || "<>`[]|*\"".contains(c);
        let word = &rest[..rest.find(end).unwrap_or(rest.len())];
        if ["http://", "https://", "www."]
            .iter()
            .any(|start| word.starts_with(start))
        {
            self.bare.push(word.to_owned());
            self.marks(at..at + word.len());
            return at + word.len();
        }
        let path = word.trim_end_matches(['.', ',', ';', ':', ')', '!', '?', '\'']);
        let has_line = path.rsplit_once(':').is_some_and(|(file, line)| {
            file.contains('/') && line.starts_with(|c: char| c.is_ascii_digit())
        });
        if has_line
            && names_file(path)
            && let Some(Target::File { .. }) = Target::of(path, self.folder)
        {
            self.put(at..at, "[");
            self.put(at + path.len()..at + path.len(), &format!("](<{path}>)"));
            return at + path.len();
        }
        if word.contains('@') {
            self.bare.push(word.to_owned());
        }
        // The rest of the word can hold anything.
        let plain = word.bytes().take_while(u8::is_ascii_alphanumeric).count();
        at + plain.max(1)
    }
}

fn is_control(c: char) -> bool {
    c.is_control() && !matches!(c, '\n' | '\t')
}

/// Whether this invisible character does its work: it joins two parts of an emoji, or shapes the
/// letters of a script that needs it.
fn joins(text: &str, at: usize, c: char) -> bool {
    let joined = |c: Option<char>| {
        c.is_some_and(|c| c >= '\u{300}' && visible(c.encode_utf8(&mut [0; 4])).chars().eq([c]))
    };
    matches!(c, '\u{200c}' | '\u{200d}')
        && joined(text[..at].chars().next_back())
        && joined(text[at + c.len_utf8()..].chars().next())
}

#[cfg(test)]
mod tests {
    use super::{Shown, Side};
    use std::path::Path;

    fn shown(text: &str) -> Shown {
        Shown::new(text.to_owned().into(), Path::new("/work/bakery"))
    }

    #[test]
    fn everything_the_agent_wrote_can_be_read() {
        for (text, expected) in [
            // The Markdown view leaves out tags that it doesn't know.
            ("A Vec<String> of names", "A Vec\\<String> of names"),
            ("<OrderForm />\n", "\\<OrderForm />\n"),
            ("[a <b> c](https://x.dev)", "[a \\<b> c](https://x.dev)"),
            // Code shows them already, and a backslash there would show too.
            (
                "`Vec<String>` and ``a ` <b>``",
                "`Vec<String>` and ``a ` <b>``",
            ),
            ("```rust\nVec<u8>\n```\n<b>", "```rust\nVec<u8>\n```\n\\<b>"),
            ("See:\n\n    Vec<u8>\n\n<b>", "See:\n\n    Vec<u8>\n\n\\<b>"),
            ("- a\n\n    b <c>", "- a\n\n    b \\<c>"),
            // Code that has no end yet is no code.
            ("`Vec<Str", "`Vec\\<Str"),
            ("\\<b> <https://x.dev>", "\\<b> <https://x.dev>"),
            ("| a<br>b | c<BR/>d |", "| a<br>b | c<BR/>d |"),
            // Hidden characters, but not the ones in an emoji or a word.
            ("a\u{202e}b `c\u{200b}`", "a\\u{202e}b `c\\u{200b}`"),
            ("```\n\u{2066}x\n```", "```\n\\u{2066}x\n```"),
            (
                "👩\u{200d}💻 می\u{200c}خواهم",
                "👩\u{200d}💻 می\u{200c}خواهم",
            ),
            ("a\u{200d}b", "a\\u{200d}b"),
            ("a\r\nb\u{1b}", "a\r\nb\\u{1b}"),
        ] {
            assert_eq!(shown(text).text, expected, "{text:?}");
        }
    }

    #[test]
    fn the_path_of_a_file_becomes_a_link() {
        for (text, expected) in [
            ("See `src/a.ts:12`.", "See [`src/a.ts:12`](<src/a.ts:12>)."),
            (
                "`/work/bakery/src/a.ts`",
                "[`/work/bakery/src/a.ts`](</work/bakery/src/a.ts>)",
            ),
            (
                "(src/a.ts:12, or so)",
                "([src/a.ts:12](<src/a.ts:12>), or so)",
            ),
        ] {
            assert_eq!(shown(text).text, expected, "{text:?}");
        }
        for same in [
            "`and/or`, `loaf.left` and `console.log`",
            "`cargo test -p globe`",
            "`../secret.txt` and `/etc/passwd.txt`",
            "`https://x.dev/a.html`",
            "src/a.ts and https://x.dev/a.ts:80 and localhost:3000",
            // There is no link in a link.
            "[`src/a.ts`](src/a.ts) [src/a.ts:12](src/a.ts#L12)",
            "```sh\ncat src/a.ts:12\n```",
        ] {
            assert_eq!(shown(same).text, same);
        }
    }

    #[test]
    fn only_a_picture_of_the_project_is_drawn() {
        for (text, expected) in [
            ("![Churn](out/churn.png)", "![Churn](out/churn.png)"),
            (
                "![Churn](https://x.dev/a.png)",
                "[Churn](https://x.dev/a.png)",
            ),
            ("![](https://x.dev/a.png)", "[a.png](https://x.dev/a.png)"),
            ("![a](../a.png) ![b](a.pdf)", "[a](../a.png) [b](a.pdf)"),
        ] {
            assert_eq!(shown(text).text, expected);
        }
    }

    #[test]
    fn a_link_that_hides_where_it_goes_is_not_clear() {
        for (text, address) in [
            ("See https://x.dev/a.", "https://x.dev/a"),
            ("<https://x.dev/a>", "https://x.dev/a"),
            ("www.x.dev", "http://www.x.dev"),
            ("[the docs](https://x.dev)", "https://x.dev"),
            ("[x.dev](https://www.x.dev/)", "https://www.x.dev/"),
            (
                "[**https://x.dev/a**](https://x.dev/a/b)",
                "https://x.dev/a/b",
            ),
            (
                "[`main.rs`](https://x.dev/main.rs)",
                "https://x.dev/main.rs",
            ),
            ("Mail a@x.dev", "mailto:a@x.dev"),
        ] {
            assert!(shown(text).is_clear(address), "{text}");
        }
        for (text, address) in [
            ("[https://x.dev](https://y.dev)", "https://y.dev"),
            ("[x.dev](https://x.dev.y.dev)", "https://x.dev.y.dev"),
            ("[open x.dev now](https://y.dev)", "https://y.dev"),
            ("[x.dev/a](https://x.dev/b)", "https://x.dev/b"),
            ("[docs](https://x.dev@y.dev)", "https://x.dev@y.dev"),
            ("[docs](https://\u{445}.dev)", "https://\u{445}.dev"),
            // One honest link doesn't speak for another.
            ("[a](https://y.dev) [x.dev](https://y.dev)", "https://y.dev"),
            ("[x.dev](https://y.dev), not https://y.dev", "https://y.dev"),
            // Nobody sees the address of a reference.
            ("[x.dev][1]\n\n[1]: https://y.dev", "https://y.dev"),
        ] {
            assert!(!shown(text).is_clear(address), "{text}");
        }
    }

    #[test]
    fn a_place_in_the_reply_is_found_in_what_is_shown() {
        let text = "a <b> `src/a.ts` c\u{200b}d ![x](https://x.dev) end";
        let shown = shown(text);
        let part = |words: &str| {
            let from = text.find(words).unwrap();
            let to = from + words.len();
            &shown.text[shown.at(from, Side::After)..shown.at(to, Side::Before)]
        };
        for words in ["a", "<b>", "`src/a.ts`", "end", "d"] {
            assert_eq!(part(words), words);
        }
        assert_eq!(part("c\u{200b}d"), "c\\u{200b}d");
        assert_eq!(shown.at(text.len(), Side::Before), shown.text.len());
    }

    #[test]
    fn any_text_can_be_shown() {
        let odd = "[a](b `c`` <d ![e](<f> \"g\")\n\n[é🍊]:x\\\u{200d}\r![](//h) www. a/b.c:1:";
        for (from, _) in odd.char_indices() {
            for (to, _) in odd.char_indices().filter(|(to, _)| *to >= from) {
                let text = &odd[from..to];
                let shown = shown(text);
                for (at, _) in text.char_indices() {
                    for side in [Side::Before, Side::After] {
                        assert!(shown.text.is_char_boundary(shown.at(at, side)));
                    }
                }
            }
        }
    }
}
