//! One space's message board as this window knows it. The host has the file. The
//! window adds what the host says to a [`State`] of its own and shows nothing as
//! done before the host has said so.
use globe_engine::{
    board::{
        Agent, CloudAsk, CloudStatus, Entry, Fact, Say, Seat, State, Task, TaskId, Team, Told,
    },
    engine::Engine,
};
use globe_host::Asked;
use gpui::Context;
use std::collections::{BTreeSet, HashSet};
use uuid::Uuid;

/// Where people and agents write.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum Place {
    Main,
    Task(TaskId),
}

/// Something that waits for the user, by the number of its entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Need {
    Question(u64),
    Mention(u64),
}

/// What the shell shows of a board that is off screen.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Glance {
    pub needs: usize,
    /// The thread of the main agent.
    pub main: Option<String>,
}

/// What the host didn't do, and why.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Refused {
    /// Without one, it was the team or the project memory.
    pub sent: Option<(String, Fact)>,
    pub why: String,
}

pub(super) struct Board {
    engine: Engine,
    /// The host's id for the space.
    space: String,
    team: Team,
    user: String,
    pub(super) cloud_address: Option<String>,
    pub(super) cloud_online: bool,
    pub(super) assistants: Vec<CloudStatus>,
    /// `None` until the host has sent the board.
    state: Option<State>,
    /// `None` while the host can't read it. Saving would replace what is there.
    memory: Option<String>,
    /// Memory that the host hasn't saved yet.
    saving: Option<String>,
    /// Every mention up to this entry has been seen.
    seen: u64,
    /// Mentions after it that have been seen too.
    read: BTreeSet<u64>,
    /// What the user did that the host hasn't answered.
    sent: Vec<(String, Fact)>,
    refused: Option<Refused>,
    #[cfg(test)]
    pub said: Vec<Say>,
}

impl Board {
    pub fn new(engine: Engine, space: String, team: Team, user: String, seen: u64) -> Self {
        Self {
            engine,
            space,
            team,
            user,
            cloud_address: None,
            cloud_online: false,
            assistants: Vec::new(),
            state: None,
            memory: Some(String::new()),
            saving: None,
            seen,
            read: BTreeSet::new(),
            sent: Vec::new(),
            refused: None,
            #[cfg(test)]
            said: Vec::new(),
        }
    }

    /// Without a link this goes nowhere. [`Self::link`] says it again.
    fn say(&mut self, say: Say) {
        #[cfg(test)]
        self.said.push(say.clone());
        if let Ok(asked) = serde_json::to_value(Asked::Board(say.into())) {
            self.engine.ask_host(asked);
        }
    }

    /// Tells a host that was just linked who works here. Its answer brings the
    /// whole board.
    pub fn link(&mut self) {
        self.say(Say::Team {
            space: self.space.clone(),
            team: self.team.clone(),
        });
    }

    /// Who works here, and the name that agents call the user by.
    pub fn set_team(&mut self, team: Team, user: &str, cx: &mut Context<Self>) {
        if self.user != user {
            self.user = user.to_owned();
            cx.notify();
        }
        // The host has the name already.
        if self.team != team {
            self.team = team;
            self.link();
            cx.notify();
        }
    }

    pub fn is(&self, space: &str) -> bool {
        self.space == space
    }

    pub fn space(&self) -> &str {
        &self.space
    }

    pub fn team(&self) -> &Team {
        &self.team
    }

    pub fn ask_cloud(&mut self, ask: CloudAsk) {
        self.say(Say::Cloud {
            space: self.space.clone(),
            ask,
        });
    }

    pub fn cloud_status(&self, assistant: &str) -> Option<&CloudStatus> {
        self.assistants
            .iter()
            .find(|status| status.assistant == assistant)
    }

    pub fn user(&self) -> &str {
        &self.user
    }

    pub fn state(&self) -> Option<&State> {
        self.state.as_ref()
    }

    /// Whether the thread was the main agent's, until another took over.
    pub fn replaced(&self, thread: &str) -> bool {
        let state = self.state.as_ref();
        state.is_some_and(|state| state.replaced.contains(thread))
    }

    /// What an agent runs as. One that never had a turn is as the team has it.
    pub fn seat(&self, who: Agent) -> Option<&Seat> {
        let known = self.state.as_ref().and_then(|state| state.seat(who));
        known.or_else(|| match who {
            Agent::Main => Some(&self.team.main),
            Agent::Task(id) => {
                let name = &self.task(id)?.seat;
                self.team.seats.iter().find(|seat| seat.name == *name)
            }
        })
    }

    /// What an agent goes by.
    pub fn label(&self, who: Agent) -> String {
        if let Agent::Task(id) = who
            && let Some(seat) = self.task(id).and_then(|task| task.cloud.as_ref())
        {
            return seat.label();
        }
        match (self.seat(who), self.state.as_ref(), who) {
            (Some(seat), Some(state), _) => state.label(who.into(), seat),
            (Some(seat), None, _) => seat.label(),
            // Its seat was removed before it began.
            (None, _, Agent::Task(id)) => self.task(id).map_or_else(
                || "an agent".into(),
                |task| globe_core::readable::visible(&task.name).into_owned(),
            ),
            (None, _, Agent::Main) => "main".into(),
        }
    }

    pub fn task(&self, id: TaskId) -> Option<&Task> {
        self.state.as_ref()?.tasks.get(&id)
    }

    pub fn memory(&self) -> &str {
        self.memory.as_deref().unwrap_or_default()
    }

    pub fn memory_unreadable(&self) -> bool {
        self.memory.is_none()
    }

    pub fn saving_memory(&self) -> bool {
        self.saving.is_some()
    }

    pub fn refused(&self) -> Option<&Refused> {
        self.refused.as_ref()
    }

    pub fn waits_for(&self, id: &str) -> bool {
        self.sent.iter().any(|(sent, _)| sent == id)
    }

    /// The answer to a question that is on its way to the host.
    pub fn answering(&self, question: u64) -> Option<usize> {
        self.sent.iter().find_map(|(_, fact)| match fact {
            Fact::Answered {
                question: asked,
                choice,
            } if *asked == question => Some(*choice),
            _ => None,
        })
    }

    pub fn dropping(&self, id: TaskId) -> bool {
        self.sent
            .iter()
            .any(|(_, fact)| matches!(fact, Fact::Moved { task, .. } if *task == id))
    }

    /// Sends what the user did, and returns the id that its entry will have.
    pub fn act(&mut self, fact: Fact, cx: &mut Context<Self>) -> String {
        let id = Uuid::new_v4().to_string();
        self.refused = None;
        self.sent.push((id.clone(), fact.clone()));
        self.say(Say::Did {
            space: self.space.clone(),
            id: id.clone(),
            fact,
        });
        cx.notify();
        id
    }

    pub fn answer(&mut self, question: u64, choice: usize, cx: &mut Context<Self>) {
        let open = |state: &State| state.questions.contains_key(&question);
        if self.state.as_ref().is_some_and(open) && self.answering(question).is_none() {
            self.act(Fact::Answered { question, choice }, cx);
        }
    }

    /// Saves the memory that the user made of `base`.
    pub fn save_memory(&mut self, text: String, base: String, cx: &mut Context<Self>) {
        if self.memory.is_none() || self.state.is_none() {
            return;
        }
        self.refused = None;
        self.saving = Some(text.clone());
        self.say(Say::SaveMemory {
            space: self.space.clone(),
            text,
            base,
        });
        cx.notify();
    }

    pub fn hear(&mut self, told: Told, cx: &mut Context<Self>) {
        match told {
            Told::Cloud {
                address,
                online,
                assistants,
                ..
            } => {
                self.cloud_address = address;
                self.cloud_online = online;
                self.assistants = assistants;
            }
            Told::Board {
                entries, memory, ..
            } => {
                let mut state = State::default();
                entries.iter().for_each(|entry| state.apply(entry));
                self.state = Some(state);
                let there: HashSet<&str> = entries.iter().map(|e| e.id.as_str()).collect();
                self.sent.retain(|(id, _)| !there.contains(id.as_str()));
                // The link may have broken before the host heard these. One that
                // it did hear changes nothing the second time.
                for (id, fact) in self.sent.clone() {
                    let space = self.space.clone();
                    self.say(Say::Did { space, id, fact });
                }
                let saving = self.saving.take();
                if saving.is_some() && saving != memory {
                    self.refused = Some(Refused {
                        sent: None,
                        why: "Globe’s engine restarted before it saved the memory. Save it again."
                            .into(),
                    });
                }
                self.memory = memory;
            }
            Told::Entry { entry, .. } => self.add(&entry),
            Told::Memory { text, .. } => {
                self.saving = None;
                self.memory = Some(text);
            }
            Told::Refused { id, why, .. } => {
                let sent = match id {
                    Some(id) => match self.sent.iter().position(|(sent, _)| *sent == id) {
                        Some(at) => Some(self.sent.remove(at)),
                        // It was done after all, or an earlier window asked.
                        None => return,
                    },
                    None => {
                        self.saving = None;
                        None
                    }
                };
                self.refused = Some(Refused { sent, why });
            }
            Told::Name { .. } => {}
        }
        cx.notify();
    }

    fn add(&mut self, entry: &Entry) {
        // Until the whole board has come, there is nothing to add to.
        if let Some(state) = &mut self.state {
            state.apply(entry);
            self.sent.retain(|(id, _)| *id != entry.id);
        }
    }

    /// The posts that mention the user and that they haven't seen.
    fn mentions(&self) -> impl Iterator<Item = (u64, Place)> {
        let unanswered = self.state.iter().flat_map(State::mentions);
        unanswered
            .filter(|(seq, _)| *seq > self.seen && !self.read.contains(seq))
            .map(|(seq, post)| (seq, post.task.map_or(Place::Main, Place::Task)))
    }

    /// What waits for the user here, oldest first.
    pub fn needs(&self) -> Vec<Need> {
        let questions = self.state.iter().flat_map(|state| state.questions.keys());
        let mut needs: Vec<_> = questions.map(|seq| (*seq, Need::Question(*seq))).collect();
        needs.extend(self.mentions().map(|(seq, _)| (seq, Need::Mention(seq))));
        needs.sort_unstable();
        needs.into_iter().map(|(_, need)| need).collect()
    }

    /// Who wrote the newest of what waits for the user.
    pub fn asks(&self) -> Option<String> {
        let (Need::Question(seq) | Need::Mention(seq)) = *self.needs().last()?;
        let post = self.state.as_ref()?.posts.get(&seq)?;
        Some(post::author(self, post))
    }

    pub fn glance(&self) -> Glance {
        let state = self.state.as_ref();
        Glance {
            needs: self.needs().len(),
            main: state.and_then(|state| Some(state.main.as_ref()?.thread.clone())),
        }
    }

    /// The user looks at a place. Returns the entry to save, if they had not
    /// seen a mention there.
    pub fn see(&mut self, place: Place, cx: &mut Context<Self>) -> Option<u64> {
        let here = self.mentions().filter(|(seq, at)| {
            *at == place
                || place == Place::Main
                    && self
                        .state
                        .as_ref()
                        .and_then(|state| state.posts.get(seq))
                        .is_some_and(globe_engine::board::Post::in_main)
        });
        let here: Vec<u64> = here.map(|(seq, _)| seq).collect();
        if here.is_empty() {
            return None;
        }
        self.read.extend(here);
        // Saved is one number, so a mention that is still unseen holds it back.
        let first_new = self.mentions().next().map_or(u64::MAX, |(seq, _)| seq);
        let held = self.read.split_off(&first_new);
        if let Some(last) = std::mem::replace(&mut self.read, held).last() {
            self.seen = *last;
        }
        cx.notify();
        Some(self.seen)
    }
}

mod actions;
mod channel;
mod needs;
mod post;
mod rail;
mod rows;
mod side;
mod talk;
mod words;
pub(super) use channel::Channel;
pub(super) use needs::NeedsPage;
pub(super) use rail::badge;
pub(super) use side::Side;
pub(super) use talk::Spot;
#[cfg(test)]
#[cfg(target_os = "macos")]
mod film;
#[cfg(test)]
pub(super) mod tests;
