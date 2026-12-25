//! Finds the words that differ between the lines an edit takes out and the
//! lines it puts in, so that one word in a long paragraph can be found.
use std::ops::Range;

/// Where the text differs, on the side that goes and on the side that comes.
pub type Marks = [Vec<Range<usize>>; 2];

/// Comparing takes this many steps at most, which is well under a millisecond.
const STEPS: usize = 250_000;

/// The parts of `old` and `new` that differ, or nothing if they have too little
/// in common for that to help. Both can have several lines: a word that only
/// moved to the next line of a paragraph is not a difference.
pub fn changed_words(old: &str, new: &str) -> Option<Marks> {
    let whole = compare(old, new, true);
    if whole.is_some() || !(old.contains('\n') || new.contains('\n')) {
        return whole;
    }
    // Much was added around a small edit. Look for the line that each one became.
    let (old, new) = (lines(old), lines(new));
    let mut marks = Marks::default();
    let (mut next, mut found) = (0, false);
    // Beyond this it is another text and not an edit.
    if old.len() * new.len() > 400 {
        return None;
    }
    for (start, line) in old {
        let pair = new[next..].iter().enumerate().find_map(|(i, (at, other))| {
            compare(line, other, false).map(|marks| (next + i, *at, marks))
        });
        let Some((i, at, [gone, came])) = pair else {
            continue;
        };
        (next, found) = (i + 1, true);
        marks[0].extend(gone.into_iter().map(|r| start + r.start..start + r.end));
        marks[1].extend(came.into_iter().map(|r| at + r.start..at + r.end));
    }
    found.then_some(marks)
}

/// Each line with the place it starts at.
fn lines(text: &str) -> Vec<(usize, &str)> {
    let start = |line: &str| line.as_ptr() as usize - text.as_ptr() as usize;
    text.split('\n').map(|line| (start(line), line)).collect()
}

/// A word, a run of spaces, or any other single character.
fn tokens(text: &str) -> Vec<&str> {
    #[derive(PartialEq)]
    enum Kind {
        Word,
        Space,
        Alone,
    }
    let kind = |c: char| match c {
        c if c.is_whitespace() => Kind::Space,
        // Thai, Chinese, Japanese and others don't put spaces between words.
        '\u{e00}'..='\u{109f}' | '\u{1780}'..='\u{17ff}' | '\u{2e80}'..='\u{ffef}' => Kind::Alone,
        '_' => Kind::Word,
        c if c.is_alphanumeric() && c < '\u{20000}' => Kind::Word,
        _ => Kind::Alone,
    };
    let mut tokens = Vec::new();
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let first_kind = kind(first);
        let end = match first_kind {
            Kind::Alone => first.len_utf8(),
            _ => rest.find(|c| kind(c) != first_kind).unwrap_or(rest.len()),
        };
        let (token, after) = rest.split_at(end);
        tokens.push(token);
        rest = after;
    }
    tokens
}

fn compare(old: &str, new: &str, whole: bool) -> Option<Marks> {
    if old == new {
        return None;
    }
    let (a, b) = (tokens(old), tokens(new));
    let space = |token: &str| token.starts_with(char::is_whitespace);
    let same = |a: &str, b: &str| a == b || space(a) && space(b);
    let start = a.iter().zip(&b).take_while(|(a, b)| same(a, b)).count();
    let end = a[start..].iter().rev().zip(b[start..].iter().rev());
    let end = end.take_while(|(a, b)| same(a, b)).count();
    let (inner_a, inner_b) = (&a[start..a.len() - end], &b[start..b.len() - end]);
    let mut kept = [vec![true; a.len()], vec![true; b.len()]];
    kept[0][start..a.len() - end].fill(false);
    kept[1][start..b.len() - end].fill(false);
    if inner_a.len() * inner_b.len() <= STEPS {
        for (i, j) in common(inner_a, inner_b, same) {
            kept[0][start + i] = true;
            kept[1][start + j] = true;
        }
    }

    // Only words count, because all code shares its brackets and spaces.
    let weigh = |tokens: &[&str], kept: Option<&[bool]>| -> usize {
        let counted = |i: usize| kept.is_none_or(|kept| kept[i]);
        let words = tokens.iter().enumerate().filter(|(i, token)| {
            token.chars().next().is_some_and(char::is_alphanumeric) && counted(*i)
        });
        words.map(|(_, token)| token.len()).sum()
    };
    let shared = weigh(&a, Some(&kept[0]));
    let (all_a, all_b) = (weigh(&a, None), weigh(&b, None));
    let block = old.contains('\n') || new.contains('\n');
    // A line may become longer. A whole block that did is new text around it.
    let alike = if whole && block {
        shared * 2 >= all_a.max(all_b)
    } else {
        shared * 3 >= all_a.min(all_b)
    };
    if !alike || shared == 0 {
        return None;
    }
    let marks = [ranges(&a, &kept[0]), ranges(&b, &kept[1])];
    if marks.iter().any(|side| !side.is_empty()) {
        return Some(marks);
    }
    // Only spaces differ, which nobody sees. The lines of a paragraph may break
    // elsewhere, but within a line it is the whole edit.
    (!block).then(|| edges(old, new))
}

/// What is left between the start and the end that both share.
fn edges(old: &str, new: &str) -> Marks {
    let start = old.chars().zip(new.chars()).take_while(|(a, b)| a == b);
    let start: usize = start.map(|(c, _)| c.len_utf8()).sum();
    let end = old[start..].chars().rev().zip(new[start..].chars().rev());
    let end = end.take_while(|(a, b)| a == b);
    let end: usize = end.map(|(c, _)| c.len_utf8()).sum();
    [old, new].map(|side| {
        let left = start..side.len() - end;
        if left.is_empty() {
            Vec::new()
        } else {
            vec![left]
        }
    })
}

/// The tokens that both sides have in the same order, as many as there are.
fn common(a: &[&str], b: &[&str], same: impl Fn(&str, &str) -> bool) -> Vec<(usize, usize)> {
    let width = b.len() + 1;
    // The longest that the rest of `a` from i and of `b` from j share.
    let mut longest = vec![0u32; (a.len() + 1) * width];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            longest[i * width + j] = if same(a[i], b[j]) {
                longest[(i + 1) * width + j + 1] + 1
            } else {
                longest[(i + 1) * width + j].max(longest[i * width + j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut pairs = Vec::new();
    while i < a.len() && j < b.len() {
        if same(a[i], b[j]) {
            pairs.push((i, j));
            (i, j) = (i + 1, j + 1);
        } else if longest[(i + 1) * width + j] >= longest[i * width + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    pairs
}

/// The places of the tokens that aren't kept. Two that are next to each other
/// with only a space between them are one place.
fn ranges(tokens: &[&str], kept: &[bool]) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = Vec::new();
    let mut at = 0;
    let mut only_space = false;
    for (token, kept) in tokens.iter().zip(kept) {
        let end = at + token.len();
        if *kept {
            only_space &= token.starts_with(' ') && !token.contains('\n');
        } else {
            match ranges.last_mut() {
                Some(last) if only_space => last.end = end,
                _ => ranges.push(at..end),
            }
            only_space = true;
        }
        at = end;
    }
    ranges
}

#[cfg(test)]
mod tests {
    use super::changed_words;

    /// Both sides with brackets around what differs.
    fn marked(old: &str, new: &str) -> Option<[String; 2]> {
        let marks = changed_words(old, new)?;
        let mut sides = [old, new].into_iter().zip(marks);
        Some(std::array::from_fn(|_| {
            let (text, ranges) = sides.next().unwrap();
            let mut text = text.to_owned();
            for range in ranges.into_iter().rev() {
                text.insert(range.end, ']');
                text.insert(range.start, '[');
            }
            text
        }))
    }

    fn is(old: &str, new: &str, expected: [&str; 2]) {
        assert_eq!(marked(old, new), Some(expected.map(str::to_owned)));
    }

    #[test]
    fn one_word_in_a_paragraph_is_found() {
        let long = "Bread needs flour, water, salt and time. ".repeat(20);
        let old = format!("{long}It rests for a night.{long}");
        let new = format!("{long}It rests for a whole night.{long}");
        let marks = changed_words(&old, &new).unwrap();
        assert!(marks[0].is_empty());
        assert_eq!(marks[1].len(), 1);
        assert_eq!(new[marks[1][0].clone()].trim(), "whole");
        // The same when the lines break in other places after it.
        is(
            "Bread needs flour and\nwater, and it rests\nfor a night.",
            "Bread needs fine flour\nand water, and it\nrests for a night.",
            [
                "Bread needs flour and\nwater, and it rests\nfor a night.",
                "Bread needs [fine ]flour\nand water, and it\nrests for a night.",
            ],
        );
        is(
            "営業時間は18時まで",
            "営業時間は16時まで",
            ["営業時間は[18]時まで", "営業時間は[16]時まで"],
        );
    }

    #[test]
    fn an_edited_line_is_found_among_new_ones() {
        is(
            "  if (level === \"user\") return null;",
            "  // Admins too.\n  if (level !== \"user\") return null;\n  log(level);\n  count += 1;",
            [
                "  if (level [=]== \"user\") return null;",
                "  // Admins too.\n  if (level [!]== \"user\") return null;\n  log(level);\n  count += 1;",
            ],
        );
    }

    #[test]
    fn spaces_are_marked_only_when_nothing_else_differs() {
        is(
            "let a = 1;",
            "let a = 1;  ",
            ["let a = 1;", "let a = 1;[  ]"],
        );
        is(
            "  let a = 1;",
            "    let a = 1;",
            ["  let a = 1;", "  [  ]let a = 1;"],
        );
    }

    #[test]
    fn another_text_has_no_marks() {
        assert_eq!(
            marked("return cents / 100;", "throw new Error(message);"),
            None
        );
        assert_eq!(marked("}", "{"), None);
        assert_eq!(marked("", "a"), None);
        assert_eq!(marked("same", "same"), None);
    }
}
