//! A log is already masked by Actions. Further remove credential lines,
//! private-key blocks and terminal escapes before taking a bounded tail.
use super::{LOG_LIMIT, Value};
const MASK: &str = "[redacted]";

fn terminal_text(line: &str) -> String {
    let mut output = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => match chars.next() {
                Some('[') => {
                    for ch in chars.by_ref() {
                        if ('@'..='~').contains(&ch) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    for ch in chars.by_ref() {
                        if ch == '\x07' || ch == '\x1b' {
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\t' => output.push(c),
            _ if !c.is_control() => output.push(c),
            _ => {}
        }
    }
    output
}

fn sensitive(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    let markers = [
        "authorization",
        "bearer ",
        "password",
        "passwd",
        "secret",
        "cookie",
        "private key",
        "credential",
        "access_key",
        "api_key",
        "apikey",
        "api-key",
        "token=",
        "token:",
        "token\":",
        "token ",
        "ghp_",
        "gho_",
        "ghs_",
        "ghr_",
        "ghu_",
        "github_pat_",
        "sk-live-",
        "sk-proj-",
        "xoxb-",
        "xoxp-",
        "-----begin ",
        "-----end ",
        "signature=",
        "x-amz-",
        "ssh-rsa",
        "ssh-ed25519",
    ];
    markers.iter().any(|key| lower.contains(key))
        || lower
            .split(|ch: char| !ch.is_ascii_alphanumeric())
            .any(|word| word.len() >= 20 && (word.starts_with("asia") || word.starts_with("akia")))
        || lower
            .split_whitespace()
            .any(|word| word.contains("://") && (word.contains('?') || word.contains('@')))
        || line
            .split(|ch: char| {
                !ch.is_ascii_alphanumeric() && !matches!(ch, '+' | '/' | '_' | '-' | '=')
            })
            .any(|word| {
                word.len() >= 36
                    && word.bytes().any(|b| b.is_ascii_digit())
                    && word.bytes().any(|b| b.is_ascii_uppercase())
                    && word.bytes().any(|b| b.is_ascii_lowercase())
            })
}

fn scrub(input: &str, limit: usize, lines: Option<usize>) -> (String, bool) {
    let mut output = std::collections::VecDeque::new();
    let mut bytes = 0;
    let mut truncated = false;
    let mut key = false;
    for raw in input.lines() {
        let line = terminal_text(raw);
        let begin = line.contains("-----BEGIN ");
        let end = line.contains("-----END ");
        let mut value = if key || begin || end || sensitive(&line) {
            MASK.into()
        } else {
            line
        };
        key = (key || begin) && !end;
        if value.len() > limit {
            value.truncate(value.floor_char_boundary(limit));
            truncated = true;
        }
        if lines.is_none() && bytes + value.len() > limit {
            if bytes <= limit {
                value.truncate(value.floor_char_boundary(limit - bytes));
                output.push_back(value);
            }
            truncated = true;
            break;
        }
        bytes += value.len() + 1;
        output.push_back(value);
        while output.len() > lines.unwrap_or(usize::MAX) || bytes > limit.saturating_add(1) {
            if let Some(old) = output.pop_front() {
                bytes -= old.len() + 1;
                truncated = true;
            } else {
                break;
            }
        }
    }
    (output.into_iter().collect::<Vec<_>>().join("\n"), truncated)
}

pub(super) fn clean(input: &str, limit: usize) -> String {
    scrub(input, limit, None).0
}
pub(super) fn text(value: &Value, limit: usize) -> String {
    clean(value.as_str().unwrap_or_default(), limit)
}
pub(super) fn tail(input: &str, lines: usize) -> (String, bool) {
    scrub(input, LOG_LIMIT, Some(lines))
}
