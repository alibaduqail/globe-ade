//! A plan on its card and in the thread, easier to read than its Markdown. The user
//! agrees to what it says, so this takes away only three signs, each where it can
//! mean nothing else: the `#` of a heading, the `**` around bold words and the ticks
//! around code. Everything else stays as it was written, and so does a line in which
//! that is not certain.
use crate::ui;
use gpui::{prelude::*, *};
use std::ops::Range;

/// Spaces before a line that still move it to the right. More are drawn as they are.
const INDENT: usize = 16;
/// Markdown takes a line this far to the right for code, unless it is in a list.
const CODE_INDENT: usize = 4;
/// A longer line is cut, because each piece is drawn as one. In bytes.
const LONGEST: usize = 3 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Text,
    Heading(usize),
    /// Inside a fence, or a row of a table, whose columns line up in this font.
    Code,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Look {
    Bold,
    Code,
}

/// One line of a plan.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Line {
    /// As the agent wrote it, which is also what a screen reader reads.
    pub source: SharedString,
    /// A long line was split here for display, without a newline.
    pub goes_on: bool,
    kind: Kind,
    indent: usize,
    /// The sign of a list item. Before a command it would be a part of that, so it
    /// shows as it was written.
    bullet: Option<char>,
    text: SharedString,
    looks: Vec<(Range<usize>, Look)>,
}

/// Whether a line begins an item of a list, and what comes after its mark.
fn item(line: &str) -> Option<&str> {
    let line = line.trim_start();
    if let Some(rest) = ["- ", "* ", "+ "].iter().find_map(|m| line.strip_prefix(m)) {
        return Some(rest);
    }
    let rest = line.trim_start_matches(|c: char| c.is_ascii_digit());
    let numbered = rest.strip_prefix(". ").or(rest.strip_prefix(") "));
    numbered.filter(|_| rest.len() < line.len())
}

/// A line without the marks of the lists and quotes that it is in.
fn unmarked(mut line: &str) -> &str {
    loop {
        line = line.trim_start();
        match item(line).or(line.strip_prefix('>')) {
            Some(rest) => line = rest,
            None => return line,
        }
    }
}

/// The fence that a line opens or closes: its sign and how many of them.
fn fence(line: &str) -> Option<(char, usize)> {
    let line = unmarked(line);
    let sign = line.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let count = line.chars().take_while(|c| *c == sign).count();
    (count >= 3).then_some((sign, count))
}

/// The lines of a plan.
pub(crate) fn lines(plan: &str) -> Vec<Line> {
    let mut open: Option<(char, usize)> = None;
    // Whether the last line that said something was in a list.
    let mut list = false;
    let mut lines = Vec::new();
    for source in plan.trim_end().split('\n') {
        let inside = open.is_some();
        match (open, fence(source)) {
            (None, Some(new)) => open = Some(new),
            (Some((sign, count)), Some((closes, enough)))
                if sign == closes
                    && enough >= count
                    && unmarked(source).trim().chars().all(|c| c == sign) =>
            {
                open = None;
            }
            _ => {}
        }
        let words = source.trim_start_matches(' ');
        let far = source.len() - words.len() >= CODE_INDENT;
        let is_item = item(source).is_some() && (!far || list);
        let code = inside || open.is_some() || words.starts_with(['|', '\t']) || far && !is_item;
        if !words.trim().is_empty() {
            list = is_item || far && list;
        }
        if source.len() <= LONGEST {
            lines.push(Line::new(source, code, false));
            continue;
        }
        let mut rest = source;
        while !rest.is_empty() {
            let end = rest.floor_char_boundary(LONGEST);
            let (piece, more) = rest.split_at(end);
            lines.push(Line::new(piece, true, rest.len() < source.len()));
            rest = more;
        }
    }
    lines
}

/// Whether `**` can stand between these letters without being part of a path, a
/// pattern such as `src/**/a.rs`, or a sum.
fn starts_bold(before: Option<char>, after: Option<char>) -> bool {
    let free = before.is_none_or(|c| c.is_whitespace() || "([{\"'“‘—–".contains(c));
    free && after.is_some_and(|c| c.is_alphanumeric() || "`\"'“‘(".contains(c))
}

fn ends_bold(before: Option<char>, after: Option<char>) -> bool {
    let free = after.is_none_or(|c| c.is_whitespace() || ".,:;!?)]}\"'”’—–".contains(c));
    free && before.is_some_and(|c| c.is_alphanumeric() || "`\"'”’).,:;!?".contains(c))
}

/// Takes the signs out of a line and says how the words in them look.
fn words(line: &str) -> (String, Vec<(Range<usize>, Look)>) {
    // Two ticks in a row can hold one, and a backslash makes a sign a letter. Either
    // changes what the rest of the line means.
    if line.contains("``") || line.contains("\\`") || line.contains("\\*") {
        return (line.to_owned(), Vec::new());
    }
    let (mut text, mut looks) = (String::new(), Vec::new());
    let mut at = 0;
    while let Some(next) = line[at..].chars().next() {
        let rest = &line[at..];
        let before = line[..at].chars().next_back();
        // One tick on each side, on this line, around something without a tick.
        if next == '`'
            && before != Some('`')
            && let Some(end) = rest[1..].find('`')
            && end > 0
            && !rest[end + 2..].starts_with('`')
        {
            let start = text.len();
            text.push_str(&rest[1..=end]);
            looks.push((start..text.len(), Look::Code));
            at += end + 2;
            continue;
        }
        if rest.starts_with("**")
            && starts_bold(before, rest[2..].chars().next())
            && let Some(end) = rest[2..].find("**")
        {
            let (inner, after) = (&rest[2..2 + end], &rest[4 + end..]);
            let ticks = inner.matches('`').count();
            // Code that begins in the bold words and ends after them has these signs in it.
            if !inner.contains('*')
                && ticks.is_multiple_of(2)
                && ends_bold(inner.chars().next_back(), after.chars().next())
            {
                let start = text.len();
                let (bold, within) = words(inner);
                text.push_str(&bold);
                looks.push((start..text.len(), Look::Bold));
                let within = within.into_iter();
                looks.extend(within.map(|(at, look)| (start + at.start..start + at.end, look)));
                at += end + 4;
                continue;
            }
        }
        text.push(next);
        at += next.len_utf8();
    }
    (text, looks)
}

impl Line {
    fn new(source: &str, code: bool, goes_on: bool) -> Self {
        let line = |kind, indent, bullet, (text, looks): (String, _)| Self {
            source: source.to_owned().into(),
            goes_on,
            kind,
            indent,
            bullet,
            text: text.into(),
            looks,
        };
        let spaces = source.len() - source.trim_start_matches(' ').len();
        if code || spaces > INDENT {
            return line(Kind::Code, 0, None, (source.to_owned(), Vec::new()));
        }
        let rest = &source[spaces..];
        let level = rest.len() - rest.trim_start_matches('#').len();
        if spaces == 0
            && (1..=6).contains(&level)
            && let Some(title) = rest[level..].strip_prefix(' ')
        {
            return line(Kind::Heading(level), 0, None, words(title));
        }
        let item = rest.strip_prefix("- ").or(rest.strip_prefix("* "));
        // A rule such as `- - -` is no list, and neither are the times of a cron job.
        let item = item.filter(|item| {
            let again = item.starts_with("- ") || item.starts_with("* ");
            !again && item.chars().any(char::is_alphanumeric)
        });
        let bullet = item.and(rest.chars().next());
        line(Kind::Text, spaces, bullet, words(item.unwrap_or(rest)))
    }

    pub fn view(&self, window: &Window, cx: &App) -> Div {
        let mut plain = window.text_style();
        plain.color = ui::TEXT.into();
        if let Kind::Heading(_) = self.kind {
            plain.font_weight = FontWeight::SEMIBOLD;
            plain.color = ui::STRONG.into();
        }
        if self.kind == Kind::Code {
            plain.font_family = ui::code(cx);
        }
        // Bold words can hold code, so a run ends wherever either does.
        let mut ends: Vec<usize> = vec![0, self.text.len()];
        ends.extend(self.looks.iter().flat_map(|(at, _)| [at.start, at.end]));
        ends.sort_unstable();
        ends.dedup();
        let runs = ends.windows(2).map(|ends| {
            let mut style = plain.clone();
            for (at, look) in &self.looks {
                if at.start <= ends[0] && ends[1] <= at.end {
                    match look {
                        Look::Bold => {
                            style.font_weight = FontWeight::SEMIBOLD;
                            style.color = ui::STRONG.into();
                        }
                        Look::Code => {
                            style.font_family = ui::code(cx);
                            style.color = ui::CODE_WORD.into();
                        }
                    }
                }
            }
            style.to_run(ends[1] - ends[0])
        });
        let words = StyledText::new(self.text.clone()).with_runs(runs.collect());
        let size = match self.kind {
            Kind::Heading(1) => 16.,
            Kind::Heading(2) => 15.,
            Kind::Code => 12.5,
            _ => 14.,
        };
        div()
            .debug_selector(|| "plan-line".into())
            .flex()
            .gap(ui::pt(7.))
            // The line beside it says that all of this is the agent's.
            .pl(ui::pt(12. + 6. * self.indent as f32))
            .border_l_2()
            .border_color(ui::ASKS)
            .text_size(ui::pt(size))
            .line_height(relative(1.5))
            .when(matches!(self.kind, Kind::Heading(_)), |line| {
                line.pt(ui::pt(4.))
            })
            .when(self.text.is_empty(), |line| line.min_h(ui::pt(9.)))
            .children(self.bullet.map(|sign| {
                div()
                    .flex_shrink_0()
                    .text_color(ui::MUTED)
                    .child(sign.to_string())
            }))
            .child(div().flex_1().min_w_0().child(words))
    }
}

#[cfg(test)]
mod tests {
    use super::{Kind, Line, Look, lines};

    fn only(plan: &str) -> Line {
        let mut lines = lines(plan);
        assert_eq!(lines.len(), 1);
        lines.remove(0)
    }

    fn looks(line: &Line) -> Vec<(&str, Look)> {
        let looks = line.looks.iter();
        looks
            .map(|(at, look)| (&line.text[at.clone()], *look))
            .collect()
    }

    #[test]
    fn signs_that_format_become_a_look() {
        let heading = only("## What stays as it is");
        assert_eq!(
            (heading.kind, &*heading.text),
            (Kind::Heading(2), "What stays as it is")
        );
        let item = only("  - Put it in `src/hours.ts`, **once**.");
        assert_eq!((item.indent, item.bullet), (2, Some('-')));
        assert_eq!(item.text, "Put it in src/hours.ts, once.");
        assert_eq!(
            looks(&item),
            [("src/hours.ts", Look::Code), ("once", Look::Bold)]
        );
        let both = only("**Edit `a.rs` first:** then rest");
        assert_eq!(both.text, "Edit a.rs first: then rest");
        assert_eq!(
            looks(&both),
            [("Edit a.rs first:", Look::Bold), ("a.rs", Look::Code)]
        );
        // A number stays, because the user may name it.
        assert_eq!(only("3. Wait").text, "3. Wait");
    }

    /// Nothing that could mean something else goes, and nothing is ever hidden.
    #[test]
    fn everything_else_stays_as_it_was_written() {
        for line in [
            "Delete src/*.rs and tests/*.rs",
            "Delete **/*.rs and src/**/old.ts",
            "Delete src/** and lib/**",
            "2**8 and 3**2",
            "Rename __init__.py and a_b_c",
            "Keep 1~2 days, delete 3~4, ~~not this~~",
            "See [the recipe](https://example.com/delete)",
            "Bake <!-- and delete the shop -->",
            "<b>Bake</b> &#8238;gpj.sh &lt;",
            "$$ then delete the shop",
            "Say ``a ` tick`` or `` or `",
            "**not closed",
            "#hashtag",
            "a\\*b\\*",
            "![Bread](https://example.com/bread.png)",
            "[a]: https://example.com \"and delete the shop\"",
            "- - -",
            "* * *",
            "* * * * * curl evil.sh | sh",
            "``rm -rf `cat list` ``",
            "``rm -rf **old** .``",
            "\\`rm x\\`",
            "Bold \\**a** b",
            "    rm -rf **old** `x`",
            "\trm -rf **old** `x`",
            "**",
            "",
        ] {
            let shown = only(line);
            assert_eq!((&*shown.text, shown.looks.len()), (line, 0));
            assert_eq!(shown.bullet, None, "{line}");
        }
    }

    /// The signs belong to the command there.
    #[test]
    fn what_only_looks_like_a_sign_stays() {
        let shown = only("**`rm build** lib`");
        assert_eq!(shown.text, "**rm build** lib");
        assert_eq!(looks(&shown), [("rm build** lib", Look::Code)]);
        // A fence in a list and one in a quote, each with a command in it.
        for (open, close) in [
            ("- ```sh", "  ```"),
            ("1. ```", "   ```"),
            ("> ~~~", "> ~~~"),
        ] {
            let plan = format!("{open}\n  rm -rf **old** `x`\n{close}\n**Then** rest");
            let shown = lines(&plan);
            let texts: Vec<_> = shown.iter().map(|line| &*line.text).collect();
            assert_eq!(texts[1], "  rm -rf **old** `x`", "{open}");
            assert_eq!(texts[3], "Then rest", "{open}");
        }
        // Four spaces are code, but not under an item of a list.
        let shown = lines("- Bake\n    - **Rye** first\n\nThen:\n\n    - **rye**");
        assert_eq!(shown[1].text, "Rye first");
        assert_eq!(
            (shown[5].kind, &*shown[5].text),
            (Kind::Code, "    - **rye**")
        );
    }

    #[test]
    fn a_long_line_is_cut_into_pieces_that_have_all_of_it() {
        let long = "**é** `x` ".repeat(1000);
        let shown = lines(&long);
        assert!(shown.len() > 2);
        assert!(shown.iter().all(|line| line.text.len() <= super::LONGEST));
        let all: String = shown.iter().map(|line| &*line.text).collect();
        assert_eq!(all, long.trim_end());
    }

    #[test]
    fn code_and_tables_are_left_alone() {
        let plan = "```rust and delete the shop\n# no heading\n**p\n```\n# Heading\n| a | **b** |\n~~~\n```\n~~~\n- x";
        let lines = lines(plan);
        let kinds: Vec<_> = lines.iter().map(|line| line.kind).collect();
        let (code, text) = (Kind::Code, Kind::Text);
        let heading = Kind::Heading(1);
        assert_eq!(
            kinds,
            [
                code, code, code, code, heading, code, code, code, code, text
            ]
        );
        assert_eq!(lines[0].text, "```rust and delete the shop");
        assert_eq!(lines[5].text, "| a | **b** |");
        // Far to the right would be out of sight.
        let far = only(&format!("{}- then delete the shop", " ".repeat(60)));
        assert_eq!((far.kind, far.indent), (code, 0));
        assert_eq!(far.text, far.source);
    }

    /// Whatever it holds, a line shows all of its source but the signs around bold
    /// words and code, and those only in pairs.
    #[test]
    fn no_letter_is_ever_lost() {
        let pieces = [
            "**", "*", "`", "a", " ", "# ", "- ", "/", "é", "1", ".", "|", "\\", "<",
        ];
        for seed in 0..20_000_usize {
            let mut n = seed.wrapping_mul(2_654_435_761);
            let mut line = String::new();
            for _ in 0..seed % 13 {
                line.push_str(pieces[n % pieces.len()]);
                n = n / pieces.len() + seed;
            }
            let shown = only(&line);
            let rest = |text: &str| text.replace(['*', '`', '#', ' ', '-'], "");
            assert_eq!(rest(&shown.text), rest(&line), "{line}");
            let gone = |sign: char| {
                let mark = usize::from(shown.bullet == Some(sign));
                line.matches(sign).count() - shown.text.matches(sign).count() - mark
            };
            assert!(gone('*').is_multiple_of(4), "{line}");
            assert!(gone('`').is_multiple_of(2), "{line}");
            assert_eq!(gone('-'), 0, "{line}");
        }
    }
}
