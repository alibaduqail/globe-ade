//! Translate the portable, plus-separated profile spelling into one GPUI key.
pub(crate) fn portable(mut keys: &str) -> String {
    let mut result = String::new();
    while let Some((modifier, key)) = keys.split_once('-')
        && !modifier.is_empty()
    {
        result.push_str(if modifier == "secondary" {
            "mod"
        } else {
            modifier
        });
        result.push('+');
        keys = key;
    }
    result.push_str(keys);
    result
}

pub(crate) fn parse(value: &str, linux: bool) -> Result<String, &'static str> {
    const INVALID: &str = "Choose one key, for example mod+shift+y or F8.";
    if value.len() > 64 || !value.is_ascii() {
        return Err(INVALID);
    }
    let lower = value.trim().to_ascii_lowercase();
    let (prefix, key) = if let Some(prefix) = lower.strip_suffix("++") {
        (Some(prefix), "+")
    } else if let Some((prefix, key)) = lower.rsplit_once('+') {
        (Some(prefix), key.trim())
    } else {
        (None, lower.as_str())
    };
    let mut secondary = false;
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    for part in prefix.into_iter().flat_map(|p| p.split('+')) {
        let flag = match part.trim() {
            "mod" => &mut secondary,
            "cmd" | "meta" if !linux => &mut secondary,
            "cmd" | "meta" => return Err("Use mod for Control on Linux."),
            "ctrl" | "control" if linux => &mut secondary,
            "ctrl" | "control" => &mut ctrl,
            "option" | "alt" => &mut alt,
            "shift" => &mut shift,
            _ => return Err(INVALID),
        };
        if std::mem::replace(flag, true) {
            return Err("Use each modifier once.");
        }
    }
    let function = key
        .strip_prefix('f')
        .is_some_and(|n| !n.starts_with('0') && matches!(n.parse::<u8>(), Ok(1..=20)));
    let mut key = match key {
        "return" => "enter",
        "arrowup" => "up",
        "arrowdown" => "down",
        "arrowleft" => "left",
        "arrowright" => "right",
        "plus" => "+",
        "minus" => "-",
        "space" | "tab" | "enter" | "up" | "down" | "left" | "right" | "home" | "end"
        | "pageup" | "pagedown" | "backspace" | "delete" => key,
        _ if function || (key.len() == 1 && key.as_bytes()[0].is_ascii_graphic()) => key,
        _ => return Err(INVALID),
    };
    if !(secondary || ctrl || alt || function) {
        return Err("Add mod, Control or Alt so typing and navigation still work.");
    }
    if shift && key.len() == 1 && key.as_bytes()[0].is_ascii_punctuation() {
        // GPUI reports shifted punctuation as the resulting character.
        key = match key {
            "," => "<",
            "." => ">",
            "[" => "{",
            "]" => "}",
            "/" => "?",
            ";" => ":",
            "'" => "\"",
            "\\" => "|",
            "-" => "_",
            "=" => "+",
            _ => return Err("Use the shifted character directly, for example mod+?."),
        };
        shift = false;
    }
    if secondary && !ctrl && !alt && !shift && matches!(key, "x" | "c" | "v" | "a") {
        return Err("This shortcut belongs to text editing.");
    }
    let mut parts = Vec::new();
    for (active, name) in [
        (secondary, "secondary"),
        (ctrl, "ctrl"),
        (alt, "alt"),
        (shift, "shift"),
    ] {
        if active {
            parts.push(name);
        }
    }
    parts.push(key);
    Ok(parts.join("-"))
}

pub(crate) fn for_command(command: &str, text: &str, linux: bool) -> Result<String, &'static str> {
    let key = parse(text, linux)?;
    if command == "composer.dictation" && !key.contains('-') {
        return Err("Include a modifier for hold-to-talk dictation.");
    }
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_shortcuts_resolve_aliases_and_physical_duplicates() {
        assert_eq!(portable("secondary--"), "mod+-");
        assert_eq!(portable("secondary-alt-enter"), "mod+alt+enter");
        assert_eq!(
            parse("Shift + mOd + N", false).unwrap(),
            "secondary-shift-n"
        );
        assert_eq!(
            parse("meta+option+return", false).unwrap(),
            "secondary-alt-enter"
        );
        assert_eq!(parse("Ctrl+K", true).unwrap(), "secondary-k");
        assert_eq!(parse("Ctrl+K", false).unwrap(), "ctrl-k");
        assert_eq!(parse("mod+1", false).unwrap(), "secondary-1");
        assert_eq!(
            parse("mod+shift+ArrowUp", false).unwrap(),
            "secondary-shift-up"
        );
        assert_eq!(parse("alt+ArrowDown", true).unwrap(), "alt-down");
        assert_eq!(parse("ctrl+shift+,", false).unwrap(), "ctrl-<");
        assert_eq!(parse("ctrl+shift+.", true).unwrap(), "secondary->");
        assert_eq!(parse("mod+shift+]", false).unwrap(), "secondary-}");
        assert_eq!(parse("ctrl+mod+k", false).unwrap(), "secondary-ctrl-k");
        assert!(parse("ctrl+mod+k", true).is_err());
        assert!(parse("cmd+mod+a", false).is_err());
        assert!(parse("cmd+k", true).is_err());
        assert_eq!(parse("mod++", true).unwrap(), "secondary-+");
        assert_eq!(parse("mod+-", false).unwrap(), "secondary--");
        assert_eq!(parse("F12", false).unwrap(), "f12");
        assert!(for_command("composer.dictation", "F12", false).is_err());
        assert!(for_command("composer.dictation", "mod+F12", false).is_ok());
    }

    #[test]
    fn invalid_keys_cannot_consume_text_or_create_a_chord_prefix() {
        for invalid in [
            "e",
            "shift+x",
            "enter",
            "Escape",
            "shift+enter",
            "mod+q mod+w",
            "mod+shift",
            "mod+notAKey",
            "mod+shift+?",
            "mod+a+b",
            "mod+f99",
            "alt+option+k",
            "mod+q->a",
            "mod+c",
            "mod+v",
            "mod+x",
        ] {
            assert!(parse(invalid, false).is_err(), "{invalid:?}");
        }
    }
}
