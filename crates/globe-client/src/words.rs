//! Text from the other computer that is drawn outside a reply. It can say
//! anything, but it can't hide in it or fill the screen.

use crate::limits::{CHOICES, ERROR_CHARS, NAME_CHARS, PATH_CHARS};
use globe_protocol::{
    Error, Host, Listing, ModelGroup, Response, Space, State, Status, Thread,
    limits::{CHANGED_FILES, DIFF_BYTES},
};

/// Changes the direction of the text around it, or ends its line.
pub fn tricky(c: char) -> bool {
    matches!(
        c,
        '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}' | '\u{2029}'
    ) || ('\u{202a}'..='\u{202e}').contains(&c)
        || ('\u{2066}'..='\u{2069}').contains(&c)
}

fn clean(text: &mut String, most: usize, lines: bool) {
    let bad = |c: char| tricky(c) || (c.is_control() && !(lines && c == '\n'));
    if text.contains(bad) || text.chars().nth(most).is_some() {
        *text = text.chars().filter(|c| !bad(*c)).take(most).collect();
    }
}

fn name(text: &mut String) {
    clean(text, NAME_CHARS, false);
}

pub fn error(error: &mut Error) {
    clean(&mut error.message, ERROR_CHARS, true);
}

pub fn host(host: &mut Host) {
    name(&mut host.name);
}

pub fn space(space: &mut Space) {
    name(&mut space.name);
    name(&mut space.symbol);
}

fn state(state: &mut State) {
    if let State::Preparing { step } = state {
        name(step);
    }
}

pub fn thread(thread: &mut Thread) {
    name(&mut thread.title);
    thread.branch.iter_mut().for_each(name);
    state(&mut thread.state);
}

pub fn status(status: &mut Status) {
    state(&mut status.state);
    if let Some(text) = &mut status.error {
        clean(text, ERROR_CHARS, true);
    }
}

pub fn models(groups: &mut Vec<ModelGroup>) {
    groups.truncate(CHOICES);
    for group in groups {
        name(&mut group.name);
        if let Listing::Failed { reason } = &mut group.listing {
            clean(reason, ERROR_CHARS, true);
        }
        group.models.truncate(CHOICES);
        for model in &mut group.models {
            name(&mut model.name);
            model.efforts.truncate(CHOICES);
        }
    }
}

/// A list of changes, or one of them. A diff keeps every character, because it
/// has to say what is in the file.
pub fn read(result: &mut Response) {
    match result {
        Response::ChangeList(list) => {
            list.files.truncate(CHANGED_FILES);
            for file in &mut list.files {
                clean(&mut file.path, PATH_CHARS, false);
                if let Some(from) = &mut file.from {
                    clean(from, PATH_CHARS, false);
                }
            }
        }
        Response::ChangeDiff(diff) if diff.diff.len() > DIFF_BYTES => {
            diff.diff
                .truncate(diff.diff.floor_char_boundary(DIFF_BYTES));
            diff.cut = true;
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_keeps_its_words_and_loses_its_tricks() {
        let mut text = "Fix \u{202e}gnp.exe\n\u{1b}[31m 🌍 données".to_owned();
        name(&mut text);
        assert_eq!(text, "Fix gnp.exe[31m 🌍 données");
        let mut long = "é".repeat(NAME_CHARS + 50);
        name(&mut long);
        assert_eq!(long.chars().count(), NAME_CHARS);
        let mut lines = "one\ntwo\u{7}".to_owned();
        clean(&mut lines, ERROR_CHARS, true);
        assert_eq!(lines, "one\ntwo");
    }

    #[test]
    fn a_diff_and_a_list_have_an_end() {
        let diff = globe_protocol::ChangeDiff {
            diff: "é".repeat(DIFF_BYTES),
            cut: false,
            binary: false,
        };
        let mut result = Response::ChangeDiff(diff);
        read(&mut result);
        assert!(matches!(&result, Response::ChangeDiff(d) if d.cut && d.diff.len() == DIFF_BYTES));
        let file = r#"{"id": "1", "path": "a\nb", "area": "working", "kind": "added"}"#;
        let moved = r#"{"id": "2", "path": "a\nb", "from": "x\u202ey", "area": "working", "kind": "renamed"}"#;
        let mut files = vec![serde_json::from_str(file).unwrap(); CHANGED_FILES + 1];
        files.insert(0, serde_json::from_str(moved).unwrap());
        let mut result = Response::ChangeList(globe_protocol::ChangeList { files, total: 9 });
        read(&mut result);
        let Response::ChangeList(list) = result else {
            unreachable!()
        };
        assert_eq!(list.files.len(), CHANGED_FILES);
        assert!(list.files.iter().all(|file| file.path == "ab"));
        assert_eq!(
            list.files.first().and_then(|f| f.from.as_deref()),
            Some("xy")
        );
    }
}
