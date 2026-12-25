//! The message board of one space: what everybody wrote, the tasks, and what
//! has to happen next. It starts no agent itself. `SYSTEM_DESIGN.md` §4.5 says
//! who may do what.

#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod mention;
mod state;
#[cfg(test)]
mod tests;
mod words;

use crate::models::Model;
use globe_core::runtime::Permissions;
use serde::{Deserialize, Serialize};
pub use state::{
    Agent, By, End, Fact, Main, Post, Question, Refusal, State, Task, TaskId, TaskState,
};
use std::collections::HashSet;

/// An agent that the user defined for a space.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Seat {
    pub name: String,
    pub model: Model,
    /// Without one, the model runs at its own level.
    pub effort: Option<String>,
    pub permissions: Permissions,
}

/// Who works in a space.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Team {
    pub main: Seat,
    pub seats: Vec<Seat>,
    /// How many tasks run at once.
    pub at_once: usize,
    /// How many turns the main agent takes without a word from the user.
    pub turns: usize,
}

impl Default for Team {
    fn default() -> Self {
        Self {
            main: Seat {
                name: "main".into(),
                ..Seat::default()
            },
            seats: Vec::new(),
            at_once: 3,
            turns: 40,
        }
    }
}

impl Team {
    /// Whether every seat has a name that an agent can use and that means only it.
    pub fn check(&self, user: &str) -> Result<(), String> {
        let mut names = HashSet::from(["main", "globe", "user", "all"]);
        let user = user.to_lowercase();
        for Seat { name, .. } in &self.seats {
            let fits = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || "-_".contains(c);
            if !(1..=24).contains(&name.len()) || !name.chars().all(fits) {
                return Err("Name a seat with 1 to 24 characters: a to z, 0 to 9, - and _.".into());
            }
            if *name == user || !names.insert(name) {
                return Err(format!("The name {name} is taken. Choose another."));
            }
        }
        Ok(())
    }
}
