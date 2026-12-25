//! What a post carries besides its words: who has it in front of them, the user's
//! reactions and a pin. And whom the names in its words mean.

use super::{
    fact::{Agent, TaskId},
    mention,
    state::State,
};
use std::{collections::BTreeSet, ops::Range};

/// What the user can put on a post, in the order in which they show.
pub const REACTIONS: [&str; 6] = ["👍", "✅", "❤️", "😂", "🎉", "👎"];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Marks {
    /// The agents that have it in front of them: a prompt brought it, or they
    /// read it in a turn.
    pub seen: BTreeSet<Agent>,
    /// The user's, in the order of [`REACTIONS`].
    pub reactions: Vec<&'static str>,
    pub pinned: bool,
}

/// Whom a name after `@` means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Whom {
    User,
    Agent(Agent),
}

impl State {
    /// The names in the words of post `seq`, `@` included, and whom each one
    /// means. The name of a closed task can go to a later one, so what counts is
    /// who had it then.
    pub fn whom(&self, seq: u64, text: &str, user: &str) -> Vec<(Range<usize>, Whom)> {
        let means = |name: &str| {
            if mention::is(name, user) {
                return Some(Whom::User);
            }
            if mention::is(name, "main") {
                return Some(Whom::Agent(Agent::Main));
            }
            let mut tasks = self.tasks.range(..=TaskId(seq)).rev();
            let task = tasks.find(|(_, task)| mention::is(name, &task.name));
            task.map(|(id, _)| Whom::Agent(Agent::Task(*id)))
        };
        let found = mention::find(text).into_iter();
        found
            .filter_map(|(at, name)| Some((at, means(name)?)))
            .collect()
    }

    pub(super) fn saw(&mut self, who: Agent, posts: &[u64]) {
        for post in posts {
            if let Some(post) = self.posts.get_mut(post) {
                post.marks.seen.insert(who);
            }
        }
    }

    pub(super) fn pin(&mut self, post: u64, on: bool) {
        if let Some(post) = self.posts.get_mut(&post) {
            post.marks.pinned = on;
        }
    }

    pub(super) fn react(&mut self, seq: u64, emoji: &str, on: bool) {
        let Some(post) = self.posts.get_mut(&seq) else {
            return;
        };
        let had = post.marks.reactions.clone();
        let has = |one: &&str| if *one == emoji { on } else { had.contains(one) };
        let now: Vec<_> = REACTIONS.into_iter().filter(has).collect();
        if now == had {
            return;
        }
        post.marks.reactions = now;
        // One that was taken back in time is never told.
        self.reactions.retain(|told| *told != (seq, emoji));
        if on {
            let new = REACTIONS.into_iter().filter(|one| *one == emoji);
            self.reactions.extend(new.map(|one| (seq, one)));
        }
    }

    /// Gives back what a refused step didn't tell, unless it is gone by now.
    pub(super) fn untold(&mut self, mut reactions: Vec<(u64, &'static str)>) {
        reactions.retain(|(seq, emoji)| {
            let post = self.posts.get(seq).filter(|post| !post.removed);
            post.is_some_and(|post| post.marks.reactions.contains(emoji))
                && !self.reactions.contains(&(*seq, emoji))
        });
        reactions.append(&mut self.reactions);
        self.reactions = reactions;
    }
}
