//! Text from the other computer that is drawn outside a reply. It can say
//! anything, but it can't hide in it or fill the screen.

use crate::limits::{ERROR_CHARS, NAME_CHARS};
use globe_protocol::{Error, Host, Listing, ModelGroup, Space, State, Status, Thread};

/// Changes the direction of the text around it, or ends its line.
fn tricky(c: char) -> bool {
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

pub fn models(groups: &mut [ModelGroup]) {
    for group in groups {
        name(&mut group.name);
        if let Listing::Failed { reason } = &mut group.listing {
            clean(reason, ERROR_CHARS, true);
        }
        group.models.iter_mut().for_each(|m| name(&mut m.name));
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
}
