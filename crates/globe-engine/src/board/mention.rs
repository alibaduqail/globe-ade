//! Who a text mentions with `@name`. Code, addresses and links mention nobody.

use std::ops::Range;

/// Whether `text` mentions `name`.
pub(super) fn mentions(text: &str, name: &str) -> bool {
    find(text).iter().any(|(_, found)| is(found, name))
}

/// Whether a name that was found means `name`.
pub(super) fn is(found: &str, name: &str) -> bool {
    found.to_lowercase() == name.to_lowercase()
}

/// Every `@name` in `text`, with where it stands. Nobody may go by that name.
pub(super) fn find(text: &str) -> Vec<(Range<usize>, &str)> {
    if !text.contains('@') {
        return Vec::new();
    }
    let prose = without_code(text);
    let mut found = Vec::new();
    let mut from = 0;
    for word in prose.split_inclusive(char::is_whitespace) {
        let start = from;
        from += word.len();
        let word = word.trim_end();
        for (at, _) in word.match_indices('@') {
            let (before, after) = (
                word.get(..at).unwrap_or(""),
                word.get(at + 1..).unwrap_or(""),
            );
            // An address, a link, or a path has text right before the sign.
            if before.contains("://")
                || before.starts_with("www.")
                || before.ends_with(|c: char| joins(c) || "./+%=&?#@".contains(c))
            {
                continue;
            }
            let end = after.find(|c| !joins(c)).unwrap_or(after.len());
            // `@name.example`, `@name/package` and `@name@host` are other things.
            let mut rest = after.get(end..).unwrap_or("").chars();
            let longer =
                matches!(rest.next(), Some('.' | '/' | '@')) && rest.next().is_some_and(joins);
            let name = start + at + 1..start + at + 1 + end;
            if let Some(name) = text.get(name.clone()).filter(|_| end > 0 && !longer) {
                found.push((start + at..start + at + 1 + end, name));
            }
        }
    }
    found
}

fn joins(c: char) -> bool {
    c.is_alphanumeric() || c == '-' || c == '_'
}

/// The text with its code blocks and code spans painted over, so that what is
/// left stands where it did.
// ponytail: knows fences, indented blocks and spans, not nesting in lists. A
// mention it misses waits for the next read. Use a Markdown parser if that hurts.
fn without_code(text: &str) -> String {
    let mut prose = String::with_capacity(text.len());
    // Where the open paragraph began. An indented line is code only where none is.
    let mut open: Option<usize> = None;
    let mut fence: Option<(char, usize)> = None;
    let mut at = 0;
    let close = |open: &mut Option<usize>, at: usize, prose: &mut String| {
        if let Some(paragraph) = open.take().and_then(|start| text.get(start..at)) {
            spans(paragraph, prose);
        }
    };
    for line in text.split_inclusive('\n') {
        let start = at;
        at += line.len();
        let bare = line.trim_start_matches(['>', ' ', '\t']).trim_end();
        let mark = bare.chars().next().filter(|c| *c == '`' || *c == '~');
        let run = mark.map_or(0, |mark| bare.chars().take_while(|c| *c == mark).count());
        let rest = bare.get(run..).unwrap_or("");
        let code = if let Some((mark_of, length)) = fence {
            if mark == Some(mark_of) && run >= length && rest.trim().is_empty() {
                fence = None;
            }
            true
        } else if let Some(mark) = mark
            && run >= 3
            && !(mark == '`' && rest.contains('`'))
        {
            fence = Some((mark, run));
            true
        } else {
            bare.is_empty()
                || open.is_none() && (line.starts_with("    ") || line.starts_with('\t'))
        };
        if code {
            close(&mut open, start, &mut prose);
            prose.extend(line.bytes().map(|_| ' '));
        } else {
            open.get_or_insert(start);
        }
    }
    close(&mut open, at, &mut prose);
    prose
}

/// Adds a paragraph with its code spans painted over. A span ends at a run of as
/// many backticks as it began with. Without one, the backticks are plain text.
fn spans(mut text: &str, prose: &mut String) {
    while let Some(start) = text.find('`') {
        let (before, rest) = text.split_at(start);
        prose.push_str(before);
        let inside = rest.trim_start_matches('`');
        let length = rest.len() - inside.len();
        text = after_run(inside, length).unwrap_or(inside);
        // Stands for the code, so that what is around it stays apart.
        prose.extend(std::iter::repeat_n('`', rest.len() - text.len()));
    }
    prose.push_str(text);
}

/// What follows the first run of exactly `length` backticks.
fn after_run(mut text: &str, length: usize) -> Option<&str> {
    loop {
        let (_, run) = text.split_at(text.find('`')?);
        let rest = run.trim_start_matches('`');
        if run.len() - rest.len() == length {
            return Some(rest);
        }
        text = rest;
    }
}
