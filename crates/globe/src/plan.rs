//! A plan on its card and in the thread, easier to read than its Markdown. The user
//! agrees to what it says, so this takes away only four signs, each where it can
//! mean nothing else: the `#` of a heading, the `**` around bold words, the ticks
//! around code and the bullet of a list. Everything else stays as it was written.
use crate::ui;
use gpui::{prelude::*, *};
use std::ops::Range;

/// Spaces before a line that still move it to the right. More are drawn as they are.
const INDENT: usize = 16;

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
    kind: Kind,
    indent: usize,
    bullet: bool,
    text: SharedString,
    looks: Vec<(Range<usize>, Look)>,
}

/// The fence that a line opens or closes: its sign and how many of them.
fn fence(line: &str) -> Option<(char, usize)> {
    let line = line.trim_start();
    let sign = line.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let count = line.chars().take_while(|c| *c == sign).count();
    (count >= 3).then_some((sign, count))
}

/// The lines of a plan.
pub(crate) fn lines(plan: &str) -> Vec<Line> {
    let mut open: Option<(char, usize)> = None;
    let line = |source: &str| {
        let inside = open.is_some();
        match (open, fence(source)) {
            (None, Some(new)) => open = Some(new),
            (Some((sign, count)), Some((closes, enough)))
                if sign == closes
                    && enough >= count
                    && source.trim().chars().all(|c| c == sign) =>
            {
                open = None;
            }
            _ => {}
        }
        let code = inside || open.is_some() || source.trim_start().starts_with('|');
        Line::new(source, code)
    };
    plan.trim_end().split('\n').map(line).collect()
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
            if !inner.contains('*') && ends_bold(inner.chars().next_back(), after.chars().next()) {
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
    fn new(source: &str, code: bool) -> Self {
        let line = |kind, indent, bullet, (text, looks): (String, _)| Self {
            source: source.to_owned().into(),
            kind,
            indent,
            bullet,
            text: text.into(),
            looks,
        };
        let spaces = source.len() - source.trim_start_matches(' ').len();
        if code || spaces > INDENT {
            return line(Kind::Code, 0, false, (source.to_owned(), Vec::new()));
        }
        let rest = &source[spaces..];
        let level = rest.len() - rest.trim_start_matches('#').len();
        if spaces == 0
            && (1..=6).contains(&level)
            && let Some(title) = rest[level..].strip_prefix(' ')
        {
            return line(Kind::Heading(level), 0, false, words(title));
        }
        let item = rest.strip_prefix("- ").or(rest.strip_prefix("* "));
        // A rule such as `- - -` is no list.
        let item = item.filter(|item| item.chars().any(char::is_alphanumeric));
        line(
            Kind::Text,
            spaces,
            item.is_some(),
            words(item.unwrap_or(rest)),
        )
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
            .when(self.bullet, |line| {
                line.child(div().flex_shrink_0().text_color(ui::MUTED).child("•"))
            })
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
        assert_eq!((item.indent, item.bullet), (2, true));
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
            "**",
            "",
        ] {
            let shown = only(line);
            assert_eq!((&*shown.text, shown.looks.len()), (line, 0));
            assert!(!shown.bullet, "{line}");
        }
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

    /// Whatever it holds, a line shows every letter and digit of its source.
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
            let letters = |text: &str| -> String {
                text.chars()
                    .filter(|c| c.is_alphanumeric() || "/.|\\<".contains(*c))
                    .collect()
            };
            assert_eq!(letters(&shown.text), letters(&line), "{line}");
        }
    }
}
