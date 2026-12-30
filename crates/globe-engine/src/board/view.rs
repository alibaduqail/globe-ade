//! A board as a phone shows it. The words and the rules are the window's own.

use super::{
    Agent, Board, By, Fact, Post, Seat, State, TaskId, TaskState, Whom,
    words::{self, clip},
};
use crate::accounts::Provider;
use globe_protocol::{
    self as protocol, AuthorKind, ErrorCode, MainState, MessageId, PostKind, ThreadId, limits,
};
use std::collections::HashMap;

/// What a phone's own entries have before the id of its message, so that they
/// can be told from what the user wrote at the computer.
const PHONE: &str = "phone:";

impl Board {
    /// What the user did on a phone: a post or an answer. The same message again
    /// does nothing, also after a restart.
    pub fn from_phone(&mut self, id: &MessageId, fact: Fact) -> Result<(), protocol::Error> {
        let id = format!("{PHONE}{}", id.as_str());
        // Narrow the phone API before evaluating the more general local owner rules.
        if !matches!(
            fact,
            Fact::Posted {
                needs_user: false,
                ..
            } | Fact::Answered { .. }
                | Fact::Reacted { .. }
                | Fact::Pinned { .. }
                | Fact::Removed { .. }
        ) {
            return Err(ErrorCode::InvalidMessage.into());
        }
        if self.request(By::User, &id).is_some() {
            // A stale retry can refer to a question that has already closed.
            return self.user(&id, fact).map_err(|message| protocol::Error {
                code: ErrorCode::Failed,
                message,
            });
        }
        if let Fact::Removed { post } = &fact
            && self
                .state
                .posts
                .get(post)
                .is_some_and(|post| post.by != By::User)
        {
            return Err(ErrorCode::Failed.into());
        }
        if self.state.limits(&fact).is_err() {
            return Err(ErrorCode::InvalidMessage.into());
        }
        if let Err(message) = self.state.allowed(By::User, &fact) {
            let code = match &fact {
                Fact::Posted { task: Some(id), .. } if !self.state.tasks.contains_key(id) => {
                    ErrorCode::NotFound
                }
                Fact::Answered { question, .. } if self.state.questions.contains_key(question) => {
                    ErrorCode::InvalidMessage
                }
                Fact::Answered { .. } => ErrorCode::RequestClosed,
                _ => {
                    let code = ErrorCode::Failed;
                    return Err(protocol::Error { code, message });
                }
            };
            return Err(code.into());
        }
        self.user(&id, fact).map_err(|message| {
            if message == words::UNSAVED {
                ErrorCode::CouldNotSave.into()
            } else {
                protocol::Error {
                    code: ErrorCode::Failed,
                    message,
                }
            }
        })
    }

    /// The threads of its agents.
    pub fn threads(&self) -> Vec<String> {
        let main = self.state.main.iter().map(|main| &main.thread);
        let tasks = self.state.tasks.values();
        let tasks = tasks.filter_map(|task| task.thread.as_ref());
        main.chain(tasks).cloned().collect()
    }

    /// What waits and what runs. `waits` says whether a thread needs the user.
    pub fn view(&self, waits: impl Fn(&str) -> bool) -> Option<protocol::Board> {
        let state = &self.state;
        let waits = |thread: Option<&str>| thread.is_some_and(&waits);
        let main = state.main.as_ref().map(|main| main.thread.as_str());
        let mut questions: Vec<_> = state.questions.iter().rev().collect();
        questions.truncate(limits::BOARD_WAITING);
        let questions = questions.into_iter().rev().filter_map(|(id, question)| {
            Some(protocol::BoardQuestion {
                id: *id,
                by: self.author(question.by, state.posts.get(id)?.seat.as_deref()),
                text: clip(&question.text, limits::BOARD_WAITING_BYTES),
                options: question.options.clone(),
                at_ms: state.posts.get(id)?.at_ms,
            })
        });
        let mut mentions: Vec<_> = state.mentions().collect();
        let old = mentions.len().saturating_sub(limits::BOARD_WAITING);
        let mentions = mentions.drain(old..).map(|(id, post)| protocol::Mention {
            id,
            task: post.task.map(|task| task.0),
            in_main: post.task.is_some() && post.in_main(),
            by: self.author(post.by, post.seat.as_deref()),
            text: clip(
                post.fact.says().unwrap_or_default(),
                limits::BOARD_WAITING_BYTES,
            ),
            at_ms: post.at_ms,
        });
        let replies = state.replies();
        let closed = state.tasks.iter().rev();
        let closed = closed.filter(|(_, task)| !task.state.open());
        let mut tasks: Vec<_> = closed.take(limits::CLOSED_TASKS).collect();
        tasks.extend(
            state
                .tasks
                .iter()
                .rev()
                .filter(|(_, task)| task.state.open()),
        );
        let tasks = tasks.into_iter().rev().map(|(id, task)| {
            let thread = task.thread.as_deref();
            protocol::Task {
                id: id.0,
                name: task.name.clone(),
                seat: task.seat.clone(),
                title: task.title.clone(),
                state: word(task.state),
                running: state.running.contains(&Agent::Task(*id)),
                thread: thread.and_then(name_thread),
                branch: task.place.as_ref().map(|(branch, _)| branch.clone()),
                needs_attention: waits(thread),
                by: self.agent(Agent::Task(*id)),
                replies: replies.get(id).copied().unwrap_or(0),
            }
        });
        Some(protocol::Board {
            space: self.space.clone().try_into().ok()?,
            username: self.user.clone(),
            paused: state.paused,
            main: protocol::MainAgent {
                state: match (waits(main), state.running.contains(&Agent::Main)) {
                    (true, _) => MainState::Waiting,
                    (_, true) => MainState::Running,
                    _ => MainState::Idle,
                },
                thread: main.and_then(name_thread),
                by: self.agent(Agent::Main),
            },
            questions: questions.collect(),
            mentions: mentions.collect(),
            tasks: tasks.collect(),
        })
    }

    /// The latest posts of a place that are older than `before`, oldest first,
    /// and whether there are older ones. Nothing for a task that isn't there.
    pub fn page(
        &self,
        task: Option<u64>,
        before: Option<u64>,
    ) -> Option<(Vec<protocol::Post>, bool)> {
        let task = task.map(TaskId);
        if task.is_some_and(|task| !self.state.tasks.contains_key(&task)) {
            return None;
        }
        let chosen = self.state.choices();
        let older = self.state.posts.range(..before.unwrap_or(u64::MAX));
        let mut older = older
            .rev()
            .filter(|(_, post)| belongs(post, task))
            .filter_map(|(id, post)| self.show(*id, post, &chosen));
        let mut page = Vec::new();
        let mut bytes = 0;
        let earlier = loop {
            let Some(post) = older.next() else {
                break false;
            };
            bytes += serde_json::to_vec(&post).map_or(0, |json| json.len());
            let full = page.len() == limits::BOARD_POSTS || bytes > limits::SNAPSHOT_BYTES;
            if full && !page.is_empty() {
                break true;
            }
            page.push(post);
        };
        page.reverse();
        Some((page, earlier))
    }

    /// What an entry adds or updates, in every place that shows it.
    pub fn changed(
        &self,
        entry: &super::Entry,
        mut receipts: Vec<u64>,
    ) -> Vec<(Option<u64>, protocol::Post)> {
        match entry.fact {
            Fact::Answered { question, .. } => receipts.extend([question, entry.seq]),
            Fact::Reacted { post, .. } | Fact::Pinned { post, .. } => receipts.push(post),
            Fact::Removed { post } => {
                receipts.push(post);
                receipts.extend(self.state.posts.iter().filter_map(|(&id, reply)| {
                    matches!(reply.fact, Fact::Posted { reply: Some(to), .. } if to == post)
                        .then_some(id)
                }));
            }
            _ => receipts.push(entry.seq),
        }
        receipts.sort_unstable();
        receipts.dedup();
        let mut chosen = None;
        let mut changed = Vec::new();
        for id in receipts {
            let Some(post) = self.state.posts.get(&id) else {
                continue;
            };
            let choices = if matches!(post.fact, Fact::Asked { .. }) || post.fact.asks_to_go_on() {
                chosen.get_or_insert_with(|| self.state.choices())
            } else {
                &HashMap::new()
            };
            if let Some(shown) = self.show(id, post, choices) {
                if post.task.is_some() && belongs(post, None) {
                    changed.push((None, shown.clone()));
                }
                changed.push((post.task.map(|task| task.0), shown));
            }
        }
        changed
    }

    fn show(&self, id: u64, post: &Post, chosen: &HashMap<u64, usize>) -> Option<protocol::Post> {
        let (kind, text) = match &post.fact {
            Fact::Posted { text, .. } => (PostKind::Text, text.clone()),
            Fact::Answered { question, choice } => {
                let asked = self.state.posts.get(question)?;
                let kind = PostKind::Answer {
                    question: *question,
                    choice: *choice,
                };
                (kind, options(&asked.fact).get(*choice)?.clone())
            }
            Fact::Assigned { title, text, .. } => {
                let title = title.clone();
                (PostKind::Task { task: id, title }, text.clone())
            }
            Fact::Moved { to, text, .. } => (PostKind::State { state: word(*to) }, text.clone()),
            Fact::Carried { .. } => {
                let agent = self.agent(Agent::Task(post.task?)).name;
                let text = format!("{agent} started a chat for this task");
                (PostKind::Note, text)
            }
            fact => match (fact, post.task) {
                (Fact::Asked { .. }, _) | (_, None) => {
                    let kind = PostKind::Question {
                        options: options(fact),
                        choice: chosen.get(&id).copied(),
                    };
                    (kind, asks(fact)?)
                }
                (fact, Some(task)) => {
                    let agent = self.agent(Agent::Task(task)).name;
                    (PostKind::Note, fact.note(&agent)?)
                }
            },
        };
        let details = self.details(id, post, &kind, &text);
        let sent = post.id.as_deref().and_then(|id| id.strip_prefix(PHONE));
        Some(protocol::Post {
            id,
            at_ms: post.at_ms,
            by: self.author(post.by, post.seat.as_deref()),
            post_id: match kind {
                PostKind::Text => sent.and_then(|id| id.to_owned().try_into().ok()),
                _ => None,
            },
            kind,
            text: if post.removed { String::new() } else { text },
            removed: post.removed,
            details: details.map(Box::new),
        })
    }

    fn details(
        &self,
        id: u64,
        post: &Post,
        kind: &PostKind,
        text: &str,
    ) -> Option<protocol::PostDetails> {
        let mut details = protocol::PostDetails {
            task: post.task.map(|task| task.0),
            ..Default::default()
        };
        if post.removed {
            return (details != protocol::PostDetails::default()).then_some(details);
        }
        let to = match (kind, post.task) {
            (PostKind::Task { .. }, Some(task)) => Some(Agent::Task(task)),
            (
                PostKind::State {
                    state: protocol::TaskState::Ready | protocol::TaskState::Blocked,
                },
                _,
            ) => Some(Agent::Main),
            (
                PostKind::State {
                    state: protocol::TaskState::Assigned | protocol::TaskState::Done,
                },
                Some(task),
            ) => Some(Agent::Task(task)),
            _ => None,
        };
        details.to = to.map(|who| self.agent(who).name);
        details.for_you = match post.fact {
            Fact::Posted { needs_user, .. } | Fact::Moved { needs_user, .. } => needs_user,
            _ => matches!(kind, PostKind::Question { .. }),
        };
        details.pinned = post.marks.pinned;
        details.reactions = post
            .marks
            .reactions
            .iter()
            .map(|emoji| (*emoji).into())
            .collect();
        if matches!(post.by, By::User | By::Main) {
            details.seen = post
                .marks
                .seen
                .iter()
                .filter(|who| By::from(**who) != post.by)
                .map(|who| self.agent(*who).name)
                .collect();
        }
        for (at, whom) in self.state.whom(id, text, &self.user) {
            let Some(handle) = text.get(at) else { continue };
            if details
                .names
                .iter()
                .any(|name| name.handle.eq_ignore_ascii_case(handle))
            {
                continue;
            }
            let name = match whom {
                Whom::User => self.user.clone(),
                Whom::Agent(who) => self.agent(who).name,
            };
            details.names.push(protocol::PostName {
                handle: handle.to_owned(),
                name,
            });
        }
        if let Fact::Posted {
            reply: Some(id), ..
        } = post.fact
            && let Some(quoted) = self.state.posts.get(&id)
        {
            let words = quoted.fact.words().unwrap_or_default();
            details.reply = Some(protocol::QuotedPost {
                id,
                task: quoted.task.filter(|_| !quoted.in_main()).map(|task| task.0),
                by: self.author(quoted.by, quoted.seat.as_deref()),
                text: if quoted.removed {
                    String::new()
                } else {
                    clip(words, 200)
                },
                removed: quoted.removed,
            });
        }
        (details != protocol::PostDetails::default()).then_some(details)
    }

    /// Who wrote something, with what they ran as then.
    fn author(&self, by: By, seat: Option<&Seat>) -> protocol::Author {
        let person = |kind, name: &str| protocol::Author {
            kind,
            name: name.into(),
            provider: None,
            model: None,
        };
        let (who, kind) = match by {
            By::User if self.user.is_empty() => return person(AuthorKind::User, "You"),
            By::User => return person(AuthorKind::User, &self.user),
            By::Globe => return person(AuthorKind::Globe, "Globe"),
            By::Main => (Agent::Main, AuthorKind::Main),
            By::Task(id) => (Agent::Task(id), AuthorKind::Task),
        };
        let task = match who {
            Agent::Main => None,
            Agent::Task(id) => self.state.tasks.get(&id),
        };
        if let Some(seat) = task.and_then(|task| task.cloud.as_ref()) {
            return protocol::Author {
                provider: Some(seat.maker.word().into()),
                ..person(kind, &seat.label())
            };
        }
        let planned = || match who {
            Agent::Main => Some(&self.team.main),
            Agent::Task(_) => {
                let mut seats = self.team.seats.iter();
                seats.find(|seat| task.is_some_and(|task| task.seat == seat.name))
            }
        };
        match seat.or_else(|| self.state.seat(who)).or_else(planned) {
            Some(seat) => protocol::Author {
                kind,
                name: self.state.label(by, seat),
                provider: Some(
                    match seat.model.provider {
                        Provider::Claude => "claude",
                        Provider::Codex => "codex",
                        Provider::Acp => "acp",
                    }
                    .into(),
                ),
                model: seat.model.id.clone(),
            },
            // Its seat was removed before it began.
            None => person(kind, task.map_or("an agent", |task| &task.name)),
        }
    }

    /// An agent as it runs now, or as it will.
    fn agent(&self, who: Agent) -> protocol::Author {
        self.author(who.into(), None)
    }
}

impl State {
    /// The answers so far, by the number of the question.
    fn choices(&self) -> HashMap<u64, usize> {
        let answers = self.posts.values().filter_map(|post| match post.fact {
            Fact::Answered { question, choice } => Some((question, choice)),
            _ => None,
        });
        answers.collect()
    }
}

/// Whether a place shows a post. `#main-chat` also shows each task that starts.
fn belongs(post: &Post, task: Option<TaskId>) -> bool {
    match task {
        Some(task) => post.task == Some(task),
        None => post.in_main() || matches!(post.fact, Fact::Answered { .. }),
    }
}

/// What a question says, also after its answer.
fn asks(fact: &Fact) -> Option<String> {
    Some(match fact {
        Fact::Asked { text, .. } => text.clone(),
        Fact::Paused { why } => why.clone(),
        Fact::Ended { how, why, .. } => words::main_ended(*how, why),
        Fact::Refused { why, .. } => words::main_refused(why),
        _ => return None,
    })
}

fn options(fact: &Fact) -> Vec<String> {
    match fact {
        Fact::Asked { options, .. } => options.clone(),
        _ => words::GO_ON.map(String::from).to_vec(),
    }
}

fn name_thread(id: &str) -> Option<ThreadId> {
    id.to_owned().try_into().ok()
}

fn word(state: TaskState) -> protocol::TaskState {
    match state {
        TaskState::Assigned => protocol::TaskState::Assigned,
        TaskState::Working => protocol::TaskState::Working,
        TaskState::Ready => protocol::TaskState::Ready,
        TaskState::Blocked => protocol::TaskState::Blocked,
        TaskState::Done => protocol::TaskState::Done,
        TaskState::Dropped => protocol::TaskState::Dropped,
    }
}
