//! What a window and the host say to each other about boards. Only the host has
//! the files. A window adds the entries it gets to a [`State`] of its own, so
//! both show the same board. Both ends come from the same build.

use super::{CloudAsk, CloudStatus, Entry, Fact, Team};
use serde::{Deserialize, Serialize};

/// What a window says.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Say {
    Cloud {
        space: String,
        ask: CloudAsk,
    },
    /// Who works in this space. A window says it for each space once it is
    /// linked, and again after a change. The answer is [`Told::Board`].
    Team {
        space: String,
        team: Team,
    },
    /// What the agents of every space call the user. Without one, it only asks.
    /// The answer is [`Told::Name`].
    Name(Option<String>),
    /// Something the user did. The same `id` again does nothing.
    Did {
        space: String,
        id: String,
        fact: Fact,
    },
    Pause {
        space: String,
    },
    /// Clear board history only if the user still sees its latest entry.
    Clear {
        space: String,
        last: u64,
    },
    /// Replaces the project memory, if it still says `base`, which is what the
    /// user started from. Another window may have saved changes since.
    SaveMemory {
        space: String,
        text: String,
        base: String,
    },
}

/// What the host says.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Told {
    Cloud {
        space: String,
        address: Option<String>,
        online: bool,
        assistants: Vec<CloudStatus>,
    },
    /// The whole board, in place of what the window had.
    Board {
        space: String,
        entries: Vec<Entry>,
        /// Absent when the host can't read it. Nothing may be saved over it then.
        memory: Option<String>,
    },
    /// More history after the initial board, in sequence order.
    Chunk { space: String, entries: Vec<Entry> },
    /// The history was cleared. Project memory and seats are unchanged.
    Cleared { space: String },
    /// The next entry.
    Entry { space: String, entry: Entry },
    /// The project memory as it is now.
    Memory { space: String, text: String },
    /// What agents write after `@` to reach the user. No name yet if nobody was
    /// asked, and an empty one if the user wants none.
    Name {
        name: Option<String>,
        /// Why the name that this window sent was not taken.
        problem: Option<String>,
    },
    /// What the window asked for was not done. `why` is for the user, and `id`
    /// names a [`Say::Did`].
    Refused {
        space: String,
        id: Option<String>,
        why: String,
    },
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::{Entry, Fact, Say, Told};
    use crate::board::{By, State};

    #[test]
    fn a_window_that_adds_what_it_is_told_has_the_same_board() {
        let id = "one".to_owned();
        let text = "Add a health check.".to_owned();
        let fact = Fact::Posted {
            task: None,
            text,
            needs_user: false,
            reply: None,
        };
        let said = Say::Did {
            space: "s".into(),
            id: id.clone(),
            fact: fact.clone(),
        };
        let line = serde_json::to_string(&said).unwrap();
        assert_eq!(serde_json::from_str::<Say>(&line).unwrap(), said);

        let entry = Entry {
            seq: 1,
            at_ms: 5,
            id,
            by: By::User,
            fact,
        };
        let mut host = State::default();
        host.apply(&entry);
        let told = Told::Entry {
            space: "s".into(),
            entry,
        };
        let line = serde_json::to_string(&told).unwrap();
        let mut window = State::default();
        if let Told::Entry { entry, .. } = serde_json::from_str(&line).unwrap() {
            window.apply(&entry);
        }
        assert_eq!(window, host);
    }
}
