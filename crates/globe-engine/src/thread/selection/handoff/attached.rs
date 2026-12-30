//! Native review and terminal attachments are editable text in the saved prompt.
//! Preserve the user's edits verbatim unless a complete capture can be recognized.
use std::borrow::Cow;
use std::ops::Range;

// Long pastes are stored as @file mentions private to a thread. A mention may
// be JSON-quoted when the profile path contains spaces.
pub(super) fn pasted_files(text: &str) -> impl Iterator<Item = Range<usize>> {
    text.match_indices("/pasted/pasted-")
        .filter_map(|(at, marker)| {
            let start = text[..at].rfind(['@', '\n'])?;
            let prefix = &text[start..at];
            let quoted = prefix.starts_with("@\"/");
            if !quoted && (!prefix.starts_with("@/") || prefix.contains(char::is_whitespace)) {
                return None;
            }
            let after = at + marker.len();
            let digits = text[after..].bytes().take_while(u8::is_ascii_digit).count();
            let suffix = if quoted { ".txt\"" } else { ".txt" };
            (digits > 0 && text[after + digits..].starts_with(suffix))
                .then_some(start..after + digits + suffix.len())
        })
}

pub(super) fn without_pastes(text: &str) -> Cow<'_, str> {
    let mut body = String::new();
    let mut start = 0;
    for file in pasted_files(text) {
        if file.start < start {
            continue;
        }
        body.push_str(&text[start..file.start]);
        body.push_str("[pasted file omitted]");
        start = file.end;
    }
    if start == 0 {
        return text.into();
    }
    body.push_str(&text[start..]);
    body.into()
}

pub(super) struct Capture<'a> {
    pub label: &'a str,
    pub text: &'a str,
}

fn terminal<'a>(line: &'a str, rest: &'a str) -> Option<(Capture<'a>, &'a str)> {
    let label = &line[line.rfind("Terminal ")?..];
    let mut pieces = label.split_whitespace();
    pieces.next()?;
    pieces.next()?.parse::<usize>().ok()?;
    let numbers = match pieces.next()? {
        "line" => (pieces.next()?, "0"),
        "lines" => pieces.next()?.split_once('-')?,
        _ => return None,
    };
    numbers.0.parse::<usize>().ok()?;
    numbers.1.parse::<usize>().ok()?;
    if pieces.next().is_some() {
        return None;
    }
    let (first, body) = rest.split_once('\n')?;
    let fence = first.strip_suffix("text")?;
    if fence.len() < 3 || !fence.bytes().all(|byte| byte == b'`') {
        return None;
    }
    let mut pos = 0;
    for line in body.split_inclusive('\n') {
        if line.trim_end_matches('\n') == fence {
            let text = body[..pos].trim_end_matches('\n');
            return Some((Capture { label, text }, &body[pos + line.len()..]));
        }
        pos += line.len();
    }
    None
}

fn review<'a>(line: &'a str, rest: &'a str) -> Option<(Capture<'a>, &'a str)> {
    let (quoted, after) = rest.split_once('\n')?;
    let text = quoted.strip_prefix("> ")?;
    let place = line.split_once(" (").map_or(line, |(start, _)| start);
    let (path, number) = place.rsplit_once(':')?;
    if path.is_empty()
        || after.trim_start_matches([' ', '\t']).starts_with('\n')
        || after.is_empty()
    {
        return None;
    }
    number.parse::<usize>().ok()?;
    Some((Capture { label: line, text }, after))
}

pub(super) fn split(text: &str) -> (Cow<'_, str>, Vec<Capture<'_>>) {
    if !text.contains("Terminal ") && !text.contains("\n> ") {
        return (text.into(), Vec::new());
    }
    let mut body = String::new();
    let mut start = text;
    let mut next = text;
    let mut captures = Vec::new();
    while let Some((line, rest)) = next.split_once('\n') {
        next = rest;
        if let Some((capture, after)) = terminal(line, rest).or_else(|| review(line, rest)) {
            body.push_str(&start[..start.len() - rest.len()]);
            captures.push(capture);
            start = after;
            next = after;
        }
    }
    if captures.is_empty() {
        return (text.into(), captures);
    }
    body.push_str(start);
    (body.into(), captures)
}

pub(super) fn excerpt(text: &str, bytes: usize) -> String {
    let head = &text[..text.floor_char_boundary(bytes / 2)];
    let tail = &text[text.ceil_char_boundary(text.len().saturating_sub(bytes / 2))..];
    let head = head.lines().take(20).collect::<Vec<_>>().join("\n");
    let mut tail = tail.lines().rev().take(20).collect::<Vec<_>>();
    tail.reverse();
    format!("{head}\n[… shortened …]\n{}", tail.join("\n"))
}
