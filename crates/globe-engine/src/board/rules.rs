//! Who may say what on a board, and how long it may be. The refusals tell an
//! agent what to do instead.

use super::{
    fact::{Agent, By, Fact, TaskState},
    marks::REACTIONS,
    state::State,
    words,
};
use std::collections::HashSet;

/// The most a post, a task or the project memory may hold, in bytes.
pub(super) const TEXT: usize = 16 << 10;
const TITLE: usize = 120;
const OPTION: usize = 40;
const OPEN_TASKS: usize = 200;

impl State {
    /// Whether `by` may say this now. The refusal tells an agent what to do instead.
    pub(super) fn allowed(&self, by: By, fact: &Fact) -> Result<(), String> {
        let only = |who: By, does: &str| match by == who {
            true => Ok(()),
            false => Err(words::only(who, does)),
        };
        let no = |why: &str| Err(why.to_owned());
        match fact {
            Fact::Posted { task, reply, .. } => {
                match (by, task) {
                    (By::User | By::Main, _) => {}
                    (By::Task(own), Some(task)) if own == *task => {}
                    (By::Task(own), _) => return Err(words::own_task(own)),
                    (By::Globe, _) => return no("Globe writes no posts."),
                }
                task.map_or(Ok(()), |task| self.open_task(task).map(drop))?;
                if let (By::Task(own), Some(seq)) = (by, reply)
                    && self
                        .posts
                        .get(seq)
                        .is_none_or(|post| post.task != Some(own))
                {
                    return no(words::NO_SUCH_POST);
                }
                match reply.is_none_or(|post| self.has_words(post)) {
                    true => Ok(()),
                    false => no(words::NO_SUCH_POST),
                }
            }
            Fact::Reacted { post, emoji, .. } => {
                only(By::User, "react to a post")?;
                match REACTIONS.contains(&emoji.as_str()) && self.has_words(*post) {
                    true => Ok(()),
                    false => no("That post can't have this reaction."),
                }
            }
            Fact::Pinned { post, .. } => {
                only(By::User, "pin a post")?;
                match self.has_words(*post) {
                    true => Ok(()),
                    false => no("That post can't be pinned."),
                }
            }
            Fact::Asked { .. } => only(By::Main, "ask the user a question with buttons"),
            Fact::Answered { question, choice } => {
                only(By::User, "answer a question")?;
                match self.questions.get(question) {
                    Some(open) if *choice < open.options.len() => Ok(()),
                    Some(_) => no("That question has no such answer."),
                    None => no("That question is not open any more."),
                }
            }
            Fact::Assigned { name, .. } => {
                only(By::Main, "hand out tasks")?;
                match self.open_tasks().any(|(_, task)| task.name == *name) {
                    true => Err(format!("An open task is already called {name}.")),
                    false => Ok(()),
                }
            }
            Fact::Moved { task, to, .. } => {
                if let By::Task(own) = by
                    && own != *task
                {
                    return Err(words::own_task(own));
                }
                let work = self.open_task(*task)?;
                let from = work.state;
                if by == By::Task(*task)
                    && work.cloud_started
                    && from == TaskState::Assigned
                    && matches!(to, TaskState::Ready | TaskState::Blocked)
                {
                    return Ok(());
                }
                match from.may_move(*to, by) {
                    true => Ok(()),
                    false => Err(words::illegal(*task, from, *to, by)),
                }
            }
            Fact::Began { who } => match by {
                By::User | By::Globe => self.exists(*who),
                _ => no("Only Globe records turns."),
            },
            Fact::Ended { who, .. } => {
                only(By::Globe, "record turns")?;
                match self.running.contains(who) {
                    true => Ok(()),
                    false => no("That agent is in no turn."),
                }
            }
            Fact::Took { to, .. } => {
                only(By::Globe, "take steps")?;
                if self.running.contains(to) {
                    return no("That agent is in a turn.");
                }
                match to {
                    Agent::Main => Ok(()),
                    Agent::Task(id) if self.open_task(*id)?.cloud.is_some() => {
                        no("A cloud task cannot start a local agent.")
                    }
                    Agent::Task(_) => Ok(()),
                }
            }
            Fact::CloudTook { task } => {
                only(By::Globe, "take cloud steps")?;
                let task = self.open_task(*task)?;
                if task.cloud.is_some() && !task.cloud_started && task.state == TaskState::Assigned
                {
                    Ok(())
                } else {
                    no("That cloud task has already started.")
                }
            }
            Fact::CloudCarried { entry, .. } => {
                only(By::Globe, "carry cloud steps")?;
                if self.cloud_pending.contains_key(entry) {
                    Ok(())
                } else {
                    no("That cloud step is no longer waiting.")
                }
            }
            Fact::CloudDelayed { task } => {
                only(By::Globe, "note a cloud delay")?;
                self.open_task(*task).map(drop)
            }
            Fact::Carried { step, .. } | Fact::Refused { step, .. } => {
                only(By::Globe, "take steps")?;
                match self.taken.contains_key(step) {
                    true => Ok(()),
                    false => no("That step is not waiting for a result."),
                }
            }
            Fact::Read { entries } => {
                let unread = match by {
                    By::Main => self.unread(Agent::Main),
                    By::Task(id) => self.unread(Agent::Task(id)),
                    By::User | By::Globe => return no("Only agents have unread posts."),
                };
                match entries.iter().all(|entry| unread.contains_key(entry)) {
                    true => Ok(()),
                    false => no("Those posts are not unread."),
                }
            }
            Fact::Paused { .. } => {
                only(By::Globe, "pause the board")?;
                match self.paused {
                    true => no("The board is paused."),
                    false => Ok(()),
                }
            }
            Fact::Removed { post } => {
                only(By::User, "remove a post")?;
                match self.posts.get(post) {
                    Some(post) if !post.removed && matches!(post.fact, Fact::Posted { .. }) => {
                        Ok(())
                    }
                    _ => no("That post can't be removed."),
                }
            }
            Fact::Placed { task, .. } => {
                only(By::Globe, "say where a task is")?;
                self.exists(Agent::Task(*task))
            }
            Fact::Alerted { entry } => {
                only(By::Globe, "alert the user")?;
                match self.alerts.contains_key(entry) {
                    true => Ok(()),
                    false => no("That entry has no alert waiting."),
                }
            }
        }
    }

    /// Whether there is something to read at this number, for a reply or a mark.
    fn has_words(&self, post: u64) -> bool {
        let post = self.posts.get(&post);
        post.is_some_and(|post| !post.removed && post.fact.words().is_some())
    }

    fn exists(&self, who: Agent) -> Result<(), String> {
        match who {
            Agent::Task(id) => match self.tasks.get(&id) {
                None => Err(format!("There is no task {id}.")),
                Some(task) if task.cloud.is_some() => {
                    Err("A cloud task has no local thread.".into())
                }
                Some(_) => Ok(()),
            },
            _ => Ok(()),
        }
    }

    /// Whether an entry keeps to the size limits. Only new ones are held to
    /// them, so that a build with other limits still reads an old file.
    pub(super) fn limits(&self, fact: &Fact) -> Result<(), String> {
        let text = match fact {
            Fact::Posted { text, .. } | Fact::Asked { text, .. } => text,
            Fact::Moved { text, .. } | Fact::Assigned { text, .. } => text,
            _ => return Ok(()),
        };
        // The user drops a task with one click.
        let silent = matches!(
            fact,
            Fact::Moved {
                to: TaskState::Dropped,
                ..
            }
        );
        if !(silent && text.is_empty()) {
            fits(text)?;
        }
        match fact {
            Fact::Asked { options, .. } => {
                let fits =
                    |option: &String| single_line(option) && option.chars().count() <= OPTION;
                let distinct: HashSet<&String> = options.iter().collect();
                if !(2..=4).contains(&options.len())
                    || !options.iter().all(fits)
                    || distinct.len() < options.len()
                {
                    return Err(format!(
                        "Give 2 to 4 different options of one line and at most {OPTION} characters each. Put the details in the text."
                    ));
                }
            }
            Fact::Assigned { title, .. } => {
                if !single_line(title) || title.chars().count() > TITLE {
                    return Err(format!(
                        "Give the task a title of one line and at most {TITLE} characters. Put the details in the text."
                    ));
                }
                if self.open_tasks().count() >= OPEN_TASKS {
                    return Err(format!(
                        "{OPEN_TASKS} tasks are open, which is the limit. Finish or drop some with task_review first."
                    ));
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// Whether text has something to say and stays within the limit.
pub(super) fn fits(text: &str) -> Result<(), String> {
    if text.trim().is_empty() {
        return Err("The text is empty. Say something in it.".into());
    }
    if text.len() > TEXT {
        return Err(format!(
            "The text is {} bytes and the limit is {TEXT}. Shorten it, or put the details in a file and name the file.",
            text.len()
        ));
    }
    Ok(())
}

fn single_line(text: &str) -> bool {
    !text.trim().is_empty() && !text.contains(|c: char| c.is_control() || words::breaks_line(c))
}
