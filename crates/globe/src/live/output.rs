//! The output of a command, as its reader would have seen it in a terminal.
use globe_core::readable::visible;
use std::borrow::Cow;

/// Leaves out the codes that colour text and move the cursor, and lets a progress bar write over
/// itself. Whatever else doesn't show is written out.
pub(super) fn printed(output: &str) -> Cow<'_, str> {
    if !output.contains(['\u{1b}', '\u{9b}', '\r', '\u{8}']) {
        return visible(output);
    }
    let mut text = String::with_capacity(output.len());
    let mut line = 0;
    let mut rest = output;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        match c {
            '\u{1b}' => rest = after_code(rest),
            '\u{9b}' => rest = after_numbers(rest),
            // Back to the start of the line, which is then written again.
            '\r' if !rest.is_empty() && !rest.starts_with(['\n', '\r']) => text.truncate(line),
            '\r' => {}
            '\u{8}' if text.len() > line => {
                text.pop();
            }
            '\u{8}' => {}
            c => {
                text.push(c);
                if c == '\n' {
                    line = text.len();
                }
            }
        }
    }
    match visible(&text) {
        Cow::Borrowed(_) => text.into(),
        Cow::Owned(text) => text.into(),
    }
}

/// What follows a code that has begun with Escape.
fn after_code(rest: &str) -> &str {
    let Some(kind) = rest.chars().next() else {
        return rest;
    };
    let inside = &rest[kind.len_utf8()..];
    match kind {
        '[' => after_numbers(inside),
        // A title or the address of a link. One without an end takes nothing with it.
        ']' | 'P' | 'X' | '^' | '_' => {
            let line = inside.lines().next().unwrap_or_default();
            let bell = line.find('\u{7}').map(|at| at + 1);
            let end = line.find("\u{1b}\\").map(|at| at + 2);
            let end = bell.into_iter().chain(end).min();
            &inside[end.unwrap_or(0)..]
        }
        // The byte that ends it is missing if the code was cut off.
        ' '..='/' => inside
            .strip_prefix(|c| matches!(c, '0'..='~'))
            .unwrap_or(inside),
        '0'..='~' => inside,
        _ => rest,
    }
}

/// What follows `31m` and the like.
fn after_numbers(rest: &str) -> &str {
    let numbers = rest.find(|c| !matches!(c, ' '..='?')).unwrap_or(rest.len());
    match rest[numbers..].chars().next() {
        Some('@'..='~') => &rest[numbers + 1..],
        _ => &rest[numbers..],
    }
}

#[cfg(test)]
mod tests {
    use super::printed;

    #[test]
    fn terminal_codes_do_not_show_as_text() {
        for (output, shown) in [
            ("plain\ttext\n", "plain\ttext\n"),
            ("\u{1b}[32mAUC 0.84\u{1b}[0m\n", "AUC 0.84\n"),
            ("\u{1b}[1;38;5;208mbold\u{1b}[K\u{1b}(B é", "bold é"),
            (
                "\u{1b}]8;;https://x.dev\u{1b}\\link\u{1b}]8;;\u{7} end",
                "link end",
            ),
            // Codes that were cut off hide nothing.
            ("\u{1b}]0;no end\nnext", "0;no end\nnext"),
            ("\u{1b}(é and the rest\n", "é and the rest\n"),
            ("\u{1b}(\nnext", "\nnext"),
            ("end\u{1b}", "end"),
            ("end\u{1b}[3", "end"),
            ("a\r\nb\r\n", "a\nb\n"),
            ("10%\r50%\r100%\ndone\r", "100%\ndone"),
            ("N\u{8}NA\u{8}A", "NA"),
            ("a\u{202e}b\u{7}", "a\\u{202e}b\\u{7}"),
        ] {
            assert_eq!(printed(output), shown, "{output:?}");
        }
    }
}
