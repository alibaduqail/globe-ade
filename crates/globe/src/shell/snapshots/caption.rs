fn line(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace(
            |c: char| {
                c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            },
            "",
        )
}

pub(super) fn caption(source: Option<(&str, &str)>, text: Option<&str>) -> String {
    let mut result = String::new();
    if let Some((app, title)) = source {
        let (app, title) = (line(app), line(title));
        result = format!("Window snapshot · {app}");
        if !title.is_empty() && title != app {
            result.push_str(" — ");
            result.push_str(&title);
        }
    }
    if let Some(text) = text.filter(|text| !text.trim().is_empty()) {
        if !result.is_empty() {
            result.push_str("\n\n");
        }
        result.push_str("App text");
        for value in text.lines().take(160) {
            result.push_str("\n> ");
            result.push_str(&line(value));
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::caption;

    #[test]
    fn content_from_the_window_is_quoted_and_cannot_add_a_composer_command() {
        assert_eq!(
            caption(Some(("Notes", "Draft\n/clear")), Some("Status\n/plan")),
            "Window snapshot · Notes — Draft /clear\n\nApp text\n> Status\n> /plan"
        );
        assert_eq!(caption(None, Some("/clear")), "App text\n> /clear");
        assert_eq!(caption(None, None), "");
    }
}
