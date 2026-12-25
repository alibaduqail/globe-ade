//! Who a text mentions with `@name`. Code, addresses and links mention nobody.

/// Whether `text` mentions `name`.
pub(super) fn mentions(text: &str, name: &str) -> bool {
    let prose = without_code(text);
    prose.split(char::is_whitespace).any(|word| {
        word.match_indices('@').any(|(at, _)| {
            let (before, after) = (
                word.get(..at).unwrap_or(""),
                word.get(at + 1..).unwrap_or(""),
            );
            // An address, a link, or a path has text right before the sign.
            if before.contains("://")
                || before.starts_with("www.")
                || before.ends_with(|c: char| joins(c) || "./+%=&?#@".contains(c))
            {
                return false;
            }
            let end = after.find(|c| !joins(c)).unwrap_or(after.len());
            let (found, rest) = after.split_at(end);
            // `@name.example`, `@name/package` and `@name@host` are other things.
            let mut rest = rest.chars();
            let longer =
                matches!(rest.next(), Some('.' | '/' | '@')) && rest.next().is_some_and(joins);
            !name.is_empty() && !longer && found.to_lowercase() == name.to_lowercase()
        })
    })
}

fn joins(c: char) -> bool {
    c.is_alphanumeric() || c == '-' || c == '_'
}

/// The text with its code blocks and code spans taken out.
// ponytail: knows fences, indented blocks and spans, not nesting in lists. A
// mention it misses waits for the next read. Use a Markdown parser if that hurts.
fn without_code(text: &str) -> String {
    let mut prose = String::new();
    let mut paragraph = String::new();
    let mut fence: Option<(char, usize)> = None;
    // An indented line is code only where no paragraph is open.
    let mut open = false;
    for line in text.lines() {
        let bare = line.trim_start_matches(|c| c == '>' || c == ' ' || c == '\t');
        let mark = bare.chars().next().filter(|c| *c == '`' || *c == '~');
        let run = mark.map_or(0, |mark| bare.chars().take_while(|c| *c == mark).count());
        let rest = bare.get(run..).unwrap_or("");
        if let Some((open, length)) = fence {
            if mark == Some(open) && run >= length && rest.trim().is_empty() {
                fence = None;
            }
            continue;
        }
        if let Some(mark) = mark
            && run >= 3
            && !(mark == '`' && rest.contains('`'))
        {
            fence = Some((mark, run));
            spans(&std::mem::take(&mut paragraph), &mut prose);
            open = false;
            continue;
        }
        if bare.is_empty() {
            spans(&std::mem::take(&mut paragraph), &mut prose);
            open = false;
            continue;
        }
        if !open && (line.starts_with("    ") || line.starts_with('\t')) {
            continue;
        }
        open = true;
        paragraph.push_str(line);
        paragraph.push('\n');
    }
    spans(&paragraph, &mut prose);
    prose
}

/// Adds a paragraph without its code spans. A span ends at a run of as many
/// backticks as it began with. Without one, the backticks are plain text.
fn spans(mut text: &str, prose: &mut String) {
    while let Some(start) = text.find('`') {
        let (before, rest) = text.split_at(start);
        prose.push_str(before);
        let inside = rest.trim_start_matches('`');
        let length = rest.len() - inside.len();
        // Stands for the code, so that what is around it stays apart.
        prose.push('`');
        text = after_run(inside, length).unwrap_or(inside);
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
