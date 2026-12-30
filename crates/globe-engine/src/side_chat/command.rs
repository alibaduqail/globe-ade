/// A bare command opens a draft. Repeated /btw on the same line is one
/// command, while /side can ask about a literal /btw route.
pub fn question(draft: &str) -> Option<&str> {
    fn after<'a>(text: &'a str, command: &str) -> Option<&'a str> {
        let text = text.strip_prefix(['/', '／'])?;
        let (name, rest) = text.split_at_checked(command.len())?;
        (name.eq_ignore_ascii_case(command)
            && (rest.is_empty() || rest.starts_with(char::is_whitespace)))
        .then(|| rest.trim_start_matches(|c: char| c != '\n' && c.is_whitespace()))
    }

    let draft = draft.trim();
    let mut body = if let Some(rest) = after(draft, "side") {
        rest
    } else {
        let mut rest = after(draft, "btw")?;
        while let Some(next) = after(rest, "btw") {
            rest = next;
        }
        rest
    };
    while let Some((line, rest)) = body.split_once('\n')
        && line.trim().is_empty()
    {
        body = rest;
    }
    let trimmed = body.trim_start();
    Some(
        if body.contains('\n') && !trimmed.starts_with(['/', '／']) {
            body
        } else {
            trimmed
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_leading_side_or_btw_command_redirects_the_message() {
        for (draft, expected) in [
            ("/side", Some("")),
            ("  /SiDe   Why?\nMore", Some("Why?\nMore")),
            ("／btw check @src/a.rs", Some("check @src/a.rs")),
            ("/btw /BTW why?", Some("why?")),
            ("/side /btw returns 404", Some("/btw returns 404")),
            ("/btw\n/btw returns 404", Some("/btw returns 404")),
            ("/side \n\n  a: 1\n  b: 2  ", Some("  a: 1\n  b: 2")),
            ("/sidecar", None),
            ("/btw/file", None),
            ("look at /side", None),
        ] {
            assert_eq!(question(draft), expected, "{draft:?}");
        }
    }
}
