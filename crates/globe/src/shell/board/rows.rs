//! What a place on the board shows, from top to bottom. Two lists of rows can be
//! compared, so that a new entry only lays out again what it changed.
use super::{Board, Place};
use globe_engine::board::{Agent, By, Fact, Post, State, Task, TaskId, TaskState};
use jiff::{Timestamp, civil::Date, tz::TimeZone};
use std::collections::HashMap;

/// A run of posts by one author within this time shows their name once.
const RUN_MS: u64 = 5 * 60 * 1000;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Row {
    Day(Date),
    Post(Line),
    /// Something that happened, in Globe's words.
    Note {
        seq: u64,
        text: String,
    },
}

/// An entry that somebody wrote, with all that can change on it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Line {
    pub seq: u64,
    /// It follows something by the same author, whose picture and name stand
    /// above both.
    pub joined: bool,
    pub removed: bool,
    pub pinned: bool,
    /// The agents that have it in front of them, if the user would want to know.
    pub seen: Vec<Agent>,
    pub reactions: Vec<&'static str>,
    /// The post that it answers, and whether that one was removed.
    pub reply: Option<(u64, bool)>,
    /// For a question.
    pub answer: Option<Answer>,
    /// For a task that was handed out, in the chat.
    pub thread: Option<Thread>,
}

/// How the thread of a task stands.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Thread {
    pub id: TaskId,
    pub state: TaskState,
    pub doing: &'static str,
    pub working: bool,
    pub replies: usize,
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

pub(super) fn rows(board: &Board, place: Place, zone: &TimeZone) -> Vec<Row> {
    let Some(state) = board.state() else {
        return Vec::new();
    };
    let answers: HashMap<u64, usize> = state
        .posts
        .values()
        .filter_map(|post| match post.fact {
            Fact::Answered { question, choice } => Some((question, choice)),
            _ => None,
        })
        .collect();
    let replies = match place {
        Place::Main => state.replies(),
        Place::Task(_) => HashMap::new(),
    };
    let mut rows = Vec::new();
    let mut day = None;
    let mut before: Option<&Post> = None;
    for (&seq, post) in &state.posts {
        let note = match place {
            Place::Main if in_chat(post) => None,
            Place::Task(id) if post.task == Some(id) => match post.fact.words() {
                Some(_) => None,
                None => match note(board, id, post) {
                    Some(note) => Some(note),
                    None => continue,
                },
            },
            _ => continue,
        };
        let date = date(post.at_ms, zone);
        if day != Some(date) {
            day = Some(date);
            before = None;
            rows.push(Row::Day(date));
        }
        if let Some(text) = note {
            before = None;
            rows.push(Row::Note { seq, text });
            continue;
        }
        let mut line = line(board, state, seq, post, &answers);
        line.joined = line.reply.is_none()
            && before.is_some_and(|before| {
                (before.by, &before.seat) == (post.by, &post.seat)
                    && post.at_ms.saturating_sub(before.at_ms) < RUN_MS
            });
        let id = TaskId(seq);
        if let (Place::Main, Fact::Assigned { .. }) = (place, &post.fact) {
            line.thread = state.tasks.get(&id).map(|task| Thread {
                id,
                state: task.state,
                doing: doing(board, id, task),
                working: state.running.contains(&Agent::Task(id)),
                replies: replies.get(&id).copied().unwrap_or(0),
            });
        }
        before = Some(post);
        rows.push(Row::Post(line));
    }
    rows
}

/// Whether `#main-chat` shows it: what was written there, each step of a task,
/// and what somebody in a thread is meant to read.
pub(super) fn in_chat(post: &Post) -> bool {
    let step = |to| to != TaskState::Dropped && to != TaskState::Working;
    match post.fact {
        Fact::Assigned { .. } => true,
        _ if post.task.is_none() => {
            // An answer shows at its question.
            post.fact.says().is_some() || post.fact.asks_to_go_on()
        }
        Fact::Moved { to, .. } if step(to) => post.fact.says().is_some(),
        Fact::Moved { needs_user, .. } | Fact::Posted { needs_user, .. } => {
            post.fact.says().is_some() && (post.mentions || needs_user)
        }
        _ => false,
    }
}

fn line(
    board: &Board,
    state: &State,
    seq: u64,
    post: &Post,
    answers: &HashMap<u64, usize>,
) -> Line {
    let asks = matches!(post.fact, Fact::Asked { .. })
        || (post.fact.asks_to_go_on() && post.task.is_none());
    let answer = || {
        if let Some(choice) = answers.get(&seq) {
            Answer::Chosen(*choice)
        } else if !state.questions.contains_key(&seq) {
            Answer::Skipped
        } else {
            board.answering(seq).map_or(Answer::Open, Answer::Sending)
        }
    };
    let reply = match post.fact {
        Fact::Posted { reply, .. } => reply,
        _ => None,
    };
    let seen = post.marks.seen.iter().copied();
    Line {
        seq,
        joined: false,
        removed: post.removed,
        pinned: post.marks.pinned,
        // What the sub-agents tell each other's lead is read all the time.
        seen: match post.by {
            By::User | By::Main => seen.filter(|who| By::from(*who) != post.by).collect(),
            _ => Vec::new(),
        },
        reactions: post.marks.reactions.clone(),
        reply: reply.map(|to| (to, state.posts.get(&to).is_none_or(|post| post.removed))),
        answer: asks.then(answer),
        thread: None,
    }
}

/// What happened in a task without anybody writing it.
fn note(board: &Board, id: TaskId, post: &Post) -> Option<String> {
    let name = |by| match by {
        By::User => "You".into(),
        By::Globe => "Globe".into(),
        By::Main => board.label(Agent::Main),
        By::Task(id) => board.label(Agent::Task(id)),
    };
    let agent = name(By::Task(id));
    Some(match &post.fact {
        Fact::Moved { to, .. } => match (to, post.by) {
            (TaskState::Dropped, By::User) => "You dropped this task".into(),
            (TaskState::Dropped, by) => format!("{} dropped this task", name(by)),
            (to, by) => format!("{}: {}", name(by), state_name(*to).to_lowercase()),
        },
        Fact::Carried { .. } => format!("{agent} started a chat for this task"),
        _ => post.fact.note(&agent)?,
    })
}

/// What a task is doing. Its chat only exists once the first prompt is out.
pub(super) fn doing(board: &Board, id: TaskId, task: &Task) -> &'static str {
    if let Some(seat) = &task.cloud
        && task.state == TaskState::Assigned
    {
        if task.cloud_delayed {
            return "Waiting for Globe Connect";
        }
        if task.cloud_started {
            let assigned = board.state().and_then(|state| state.posts.get(&id.0));
            let looked = board
                .cloud_status(&seat.assistant)
                .and_then(|status| status.looked);
            if assigned
                .zip(looked)
                .is_some_and(|(assigned, looked)| looked >= assigned.at_ms / 60_000 * 60_000)
            {
                return "Waiting for its report";
            }
            return "Waiting for it to look";
        }
    }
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
