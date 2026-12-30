use std::ops::Range;

pub(super) struct Edit {
    pub replace: Range<usize>,
    pub insert: String,
    pub selection: Range<usize>,
}

pub(super) fn edit(
    before: &str,
    captured: Range<usize>,
    text: &str,
    selected: Range<usize>,
    transcript: &str,
    language: &str,
) -> Option<Edit> {
    before.get(captured.clone())?;
    text.get(selected.clone())?;
    let spoken = transcript.trim();
    if spoken.is_empty() {
        return None;
    }
    // A select-all often remains after copying. Edits made since Start are
    // never replaced, even when they overlap the original selection.
    let all = 0..text.len();
    let (replace, selected) = if before != text {
        let at = map_position(before, text, captured.end);
        (at..at, selected)
    } else if captured == all {
        let end = text.len()..text.len();
        (end.clone(), if selected == all { end } else { selected })
    } else {
        (captured, selected)
    };
    let mut insert = spoken.to_owned();
    let language = language.split(['-', '_']).next()?.to_ascii_lowercase();
    let lang = language.as_str();
    if replace.is_empty()
        && !matches!(
            lang,
            "ja" | "zh" | "cmn" | "yue" | "th" | "lo" | "km" | "my"
        )
    {
        let left = &text[..replace.start];
        let right = &text[replace.end..];
        if (right.is_empty() || right.starts_with(char::is_whitespace))
            && word_boundary(left, spoken, lang)
        {
            insert.insert(0, ' ');
        }
        if (left.is_empty() || left.ends_with(char::is_whitespace))
            && word_boundary(spoken, right, lang)
        {
            insert.push(' ');
        }
    }
    let cursor = replace.start + insert.len();
    let after = |at: usize| cursor + at.saturating_sub(replace.end);
    let selection = if selected.start >= replace.start {
        after(selected.start)..after(selected.end)
    } else if selected.end <= replace.start {
        selected
    } else {
        cursor..cursor
    };
    Some(Edit {
        replace,
        insert,
        selection,
    })
}

fn word_boundary(left: &str, right: &str, language: &str) -> bool {
    let mut before = left.chars().rev();
    let mut after = right.chars();
    let (Some(end), Some(start)) = (before.next(), after.next()) else {
        return false;
    };
    let word = |c: char| {
        let cjk = matches!(c, '\u{2e80}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{323af}');
        c.is_alphanumeric() && !(language == "auto" && cjk)
    };
    // The same quote can open or close, depending on the language. Check
    // which side touches a word, including the space inside French quotes.
    let quoted =
        |c: &char| matches!(*c, '\u{00a0}' | '\u{202f}') || (language == "fr" && c.is_whitespace());
    let closes = "“”«»‹›".contains(end) && before.find(|c| !quoted(c)).is_some_and(word);
    let opens = "“”«»‹›„".contains(start) && after.find(|c| !quoted(c)).is_some_and(word);
    (word(end)
        || ".!?,:;)]}'\"।॥؟،؛۔…٪".contains(end)
        || closes
        || (language == "fr" && "«‹".contains(end)))
        && (word(start) || "([{'\"".contains(start) || opens)
}

// Repeated text can put the same edit on either side of the caret. Match
// both ways and use the later boundary, as in T3's resolveTranscriptCommit.
fn map_position(before: &str, text: &str, position: usize) -> usize {
    let shared = before.len().min(text.len());
    let prefix = before
        .bytes()
        .zip(text.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let suffix = before
        .bytes()
        .rev()
        .zip(text.bytes().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let map = |prefix: usize, suffix: usize| {
        let prefix = before.floor_char_boundary(prefix);
        let suffix = before.len() - before.ceil_char_boundary(before.len() - suffix);
        if position < prefix {
            position
        } else if position >= before.len() - suffix {
            text.len() - (before.len() - position)
        } else {
            text.len() - suffix
        }
    };
    map(prefix, suffix.min(shared - prefix)).max(map(prefix.min(shared - suffix), suffix))
}

#[cfg(test)]
mod tests {
    use super::edit;

    #[test]
    fn dictation_preserves_selected_drafts_and_text_edited_since_start() {
        for (before, selection, now, caret, expected) in [
            ("read this", 5..9, "read this", 5..9, "read it"),
            ("read", 0..4, "read", 0..4, "read it"),
            ("read", 0..4, "read 📝 notes", 0..0, "read 📝 notes it"),
            ("one one", 4..4, "one one one", 11..11, "one one it one"),
        ] {
            let edit = edit(before, selection, now, caret, " it ", "en-US").unwrap();
            let mut result = now.to_owned();
            result.replace_range(edit.replace, &edit.insert);
            assert_eq!(result, expected);
            assert!(result.get(edit.selection).is_some());
        }
    }
}
