//! What a place on the board shows, from top to bottom. Two lists of rows can be
//! compared, so that a new entry only lays out again what it changed.
use super::{Board, Place};
use globe_engine::board::{Agent, By, End, Fact, Post, Refusal, State, Task, TaskId, TaskState};
use jiff::{Timestamp, civil::Date, tz::TimeZone};
use std::collections::HashMap;

/// A run of posts by one author within this time shows their name once.
const RUN_MS: u64 = 5 * 60 * 1000;

/// One that is `joined` follows something by the same author, whose picture and
/// name stand above both.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Row {
    Day(Date),
    Post {
        seq: u64,
        joined: bool,
        removed: bool,
    },
    Question {
        seq: u64,
        joined: bool,
        answer: Answer,
    },
    /// A task, in the chat.
    Card {
        id: TaskId,
        joined: bool,
        state: TaskState,
        working: bool,
        replies: usize,
    },
    /// What the task's agent was told, at the top of its thread.
    Prompt(TaskId),
    /// Something that happened, in Globe's words.
    Note {
        seq: u64,
        text: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Answer {
    Open,
    /// On its way to the host.
    Sending(usize),
    Chosen(usize),
    /// The user went on without one.
    Skipped,
}

pub(super) fn date(at_ms: u64, zone: &TimeZone) -> Date {
    let at = Timestamp::from_millisecond(at_ms as i64).unwrap_or_default();
    at.to_zoned(zone.clone()).date()
}

/// Whether the entry is one that Globe asks "go on?" about.
fn asks_to_go_on(fact: &Fact) -> bool {
    matches!(
        fact,
        Fact::Paused { .. } | Fact::Ended { .. } | Fact::Refused { .. }
    )
}

/// How many posts a task has, without the prompt.
fn replies(state: &State) -> HashMap<TaskId, usize> {
    let mut count = HashMap::new();
    for post in state.posts.values() {
        if let Some(id) = post.task
            && says(&post.fact).is_some()
        {
            *count.entry(id).or_default() += 1;
        }
    }
    count
}

/// The words of somebody who wrote in a task.
pub(super) fn says(fact: &Fact) -> Option<&str> {
    match fact {
        Fact::Posted { text, .. } | Fact::Asked { text, .. } => Some(text),
        Fact::Moved { text, .. } if !text.trim().is_empty() => Some(text),
        _ => None,
    }
}

pub(super) fn rows(board: &Board, place: Place, zone: &TimeZone) -> Vec<Row> {
    let Some(state) = board.state() else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    let answers: HashMap<u64, usize> = state
        .posts
        .values()
        .filter_map(|post| match post.fact {
            Fact::Answered { question, choice } => Some((question, choice)),
            _ => None,
        })
        .collect();
    let replies = match place {
        Place::Main => replies(state),
        Place::Task(_) => HashMap::new(),
    };
    let mut day = None;
    let mut last: Option<(By, u64)> = None;
    for (&seq, post) in &state.posts {
        let row = match place {
            Place::Main => in_chat(board, state, seq, post, &answers, &replies),
            Place::Task(id) if post.task == Some(id) => in_task(state, id, seq, post),
            Place::Task(_) => None,
        };
        let Some(mut row) = row else {
            continue;
        };
        let date = date(post.at_ms, zone);
        if day != Some(date) {
            day = Some(date);
            last = None;
            rows.push(Row::Day(date));
        }
        let before = last.take();
        if let Row::Post { joined, .. } | Row::Question { joined, .. } | Row::Card { joined, .. } =
            &mut row
        {
            *joined = before
                .is_some_and(|(by, at)| by == post.by && post.at_ms.saturating_sub(at) < RUN_MS);
            last = Some((post.by, post.at_ms));
        }
        rows.push(row);
    }
    rows
}

fn in_chat(
    board: &Board,
    state: &State,
    seq: u64,
    post: &Post,
    answers: &HashMap<u64, usize>,
    replies: &HashMap<TaskId, usize>,
) -> Option<Row> {
    if let Fact::Assigned { .. } = post.fact {
        let id = TaskId(seq);
        return Some(Row::Card {
            id,
            joined: false,
            state: state.tasks.get(&id)?.state,
            working: state.running.contains(&Agent::Task(id)),
            replies: replies.get(&id).copied().unwrap_or(0),
        });
    }
    if post.task.is_some() {
        return None;
    }
    match &post.fact {
        Fact::Posted { .. } => Some(Row::Post {
            seq,
            joined: false,
            removed: post.removed,
        }),
        fact if matches!(fact, Fact::Asked { .. }) || asks_to_go_on(fact) => {
            let answer = if let Some(choice) = answers.get(&seq) {
                Answer::Chosen(*choice)
            } else if !state.questions.contains_key(&seq) {
                Answer::Skipped
            } else {
                board.answering(seq).map_or(Answer::Open, Answer::Sending)
            };
            Some(Row::Question {
                seq,
                joined: false,
                answer,
            })
        }
        // Shown at its question.
        _ => None,
    }
}

fn in_task(state: &State, id: TaskId, seq: u64, post: &Post) -> Option<Row> {
    let name = |by| author(state, by);
    let agent = name(By::Task(id));
    let text = match &post.fact {
        Fact::Assigned { .. } => return Some(Row::Prompt(id)),
        fact if says(fact).is_some() => {
            return Some(Row::Post {
                seq,
                joined: false,
                removed: post.removed,
            });
        }
        Fact::Moved { to, .. } => match (to, post.by) {
            (TaskState::Dropped, By::User) => "You dropped this task".into(),
            (TaskState::Dropped, by) => format!("{} dropped this task", name(by)),
            (to, by) => format!("{}: {}", name(by), state_name(*to).to_lowercase()),
        },
        Fact::Carried { .. } => format!("{agent} started a chat for this task"),
        _ => note(&post.fact, &agent)?,
    };
    Some(Row::Note { seq, text })
}

/// What Globe says about an agent whose turn went wrong.
pub(super) fn note(fact: &Fact, agent: &str) -> Option<String> {
    Some(match fact {
        Fact::Paused { why } => why.clone(),
        Fact::Ended { how, why, .. } => match (how, why.trim()) {
            (End::Done, _) => format!("{agent} ended its turn without a report"),
            (End::Stopped, _) => format!("{agent} was stopped"),
            (End::Failed, "") => format!("{agent}’s turn failed"),
            (End::Failed, why) => format!("{agent}’s turn failed: {why}"),
        },
        Fact::Refused { why, .. } => match why {
            Refusal::Busy => format!("Globe couldn’t reach {agent}, because it was busy"),
            Refusal::Gone => format!("The chat of {agent} is gone"),
            Refusal::Failed(why) => format!("Globe couldn’t reach {agent}: {why}"),
        },
        _ => return None,
    })
}

/// The name that an author goes by. The user is handled where it is drawn.
pub(super) fn author(state: &State, by: By) -> String {
    match by {
        By::User => "You".into(),
        By::Globe => "Globe".into(),
        By::Main => "main".into(),
        By::Task(id) => state.tasks.get(&id).map_or_else(
            || "an agent".into(),
            |task| globe_core::readable::visible(&task.name).into_owned(),
        ),
    }
}

/// What a task is doing. Its chat only exists once the first prompt is out.
pub(super) fn doing(task: &Task) -> &'static str {
    match (task.state, &task.thread) {
        (TaskState::Working, None) => "Starting",
        (state, _) => state_name(state),
    }
}

pub(super) fn state_name(state: TaskState) -> &'static str {
    match state {
        TaskState::Assigned => "Waiting to start",
        TaskState::Working => "Working",
        TaskState::Ready => "Ready for review",
        TaskState::Blocked => "Blocked",
        TaskState::Done => "Done",
        TaskState::Dropped => "Dropped",
    }
}
