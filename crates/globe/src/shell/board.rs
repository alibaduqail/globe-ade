//! One space's message board as this window knows it. The host has the file. The
//! window adds what the host says to a [`State`] of its own and shows nothing as
//! done before the host has said so.
use globe_core::policy::{self, Capability};
use globe_engine::{
    board::{
        Agent, CloudAsk, CloudSeat, CloudStatus, Entry, Fact, Say, Seat, State, Task, TaskId, Team,
        Told,
    },
    engine::Engine,
};
use globe_host::Ask;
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
    /// `None` until the host has sent the board.
    state: Option<State>,
    /// A team change may still be refused. Do not send a post to the previous recipients.
    online: bool,
    linked: bool,
    pub(super) cloud_address: Option<String>,
    pub(super) cloud_online: bool,
    pub(super) assistants: Vec<CloudStatus>,
    confirm_clear: Option<u64>,
    notice: Option<String>,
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

/// Check imported teams as well as edits. The host separately checks the current
/// username, which may still be on its way to the window.
pub(super) fn check_team(team: &Team, user: &str) -> Result<(), String> {
    team.check(user)?;
    let policy = policy::current();
    for seat in std::iter::once(&team.main).chain(&team.seats) {
        if let Some(driver) = seat.model.provider.driver() {
            policy.driver(driver)?;
        }
        policy.check_mode(seat.permissions)?;
    }
    Ok(())
}

/// These assistants use the relay's MCP server, outside the local CLI allowlist.
pub(super) fn cloud_allowed() -> bool {
    let policy = policy::current();
    policy.allows(Capability::Connect)
        && policy.allows(Capability::McpGateway)
        && policy.api_generator().is_ok()
}

impl Board {
    pub fn new(engine: Engine, space: String, team: Team, user: String, seen: u64) -> Self {
        Self {
            engine,
            space,
            team,
            user,
            state: None,
            online: false,
            linked: false,
            cloud_address: None,
            cloud_online: false,
            assistants: Vec::new(),
            confirm_clear: None,
            notice: None,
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
        if let Ok(asked) = serde_json::to_value(Ask::Board(Box::new(say))) {
            self.engine.ask_host(asked);
        }
    }

    /// Never keep a pairing code across host connections.
    pub fn disconnect(&mut self, cx: &mut Context<Self>) {
        self.online = false;
        self.linked = false;
        self.cloud_online = false;
        self.cloud_address = None;
        self.assistants.clear();
        cx.notify();
    }

    pub fn online(&self) -> bool {
        self.online
    }

    pub fn pause(&mut self) {
        if self.online {
            self.say(Say::Pause {
                space: self.space.clone(),
            });
        }
    }

    pub fn clear(&mut self, last: u64) {
        if self.online {
            self.say(Say::Clear {
                space: self.space.clone(),
                last,
            });
        }
    }

    /// Tell a newly linked host who works here. Its answer brings the whole board.
    pub fn link(&mut self) {
        self.linked = true;
        self.online = false;
        if let Err(why) = check_team(&self.team, "") {
            self.refused = Some(Refused { sent: None, why });
            return;
        }
        if self.refused.as_ref().is_some_and(|r| r.sent.is_none()) {
            self.refused = None;
        }
        self.say(Say::Team {
            space: self.space.clone(),
            team: self.active_team(),
        });
    }

    fn active_team(&self) -> Team {
        let mut team = self.team.clone();
        if !cloud_allowed() {
            // Preserve the profile without activating a disallowed connection.
            team.cloud.clear();
        }
        team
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
            if self.linked {
                self.link();
            }
            cx.notify();
        }
    }

    pub fn is(&self, space: &str) -> bool {
        self.space == space
    }

    pub fn team(&self) -> &Team {
        &self.team
    }

    pub(super) fn ask_cloud(&mut self, ask: CloudAsk) -> bool {
        if !self.online || self.saving.is_some() {
            return false;
        }
        let known = |id: &str| {
            self.assistants
                .iter()
                .find(|s| s.assistant == id && !s.removing)
        };
        let allowed = match &ask {
            CloudAsk::List => cloud_allowed(),
            CloudAsk::Remove { assistant } => known(assistant).is_some(),
            _ if !self.cloud_online => false,
            CloudAsk::Add { .. } => cloud_allowed(),
            CloudAsk::Code { assistant } => cloud_allowed() && known(assistant).is_some(),
            CloudAsk::Wake {
                assistant,
                url,
                key,
            } => {
                known(assistant).is_some_and(|s| s.maker == Some(globe_engine::board::Maker::Grok))
                    && (url.is_none() && key.is_none()
                        || cloud_allowed() && policy::current().allows(Capability::WebhookTasks))
            }
        };
        if !allowed {
            return false;
        }
        self.say(Say::Cloud {
            space: self.space.clone(),
            ask,
        });
        true
    }

    pub(super) fn includes_cloud(&self, seat: &CloudSeat) -> bool {
        self.team
            .cloud
            .iter()
            .any(|known| known.assistant == seat.assistant && known.maker == seat.maker)
    }

    pub(super) fn cloud_status(&self, seat: &CloudSeat) -> Option<&CloudStatus> {
        self.assistants
            .iter()
            .find(|s| s.assistant == seat.assistant && s.maker == Some(seat.maker))
    }

    pub(super) fn can_share_with(&self, seat: &CloudSeat) -> bool {
        cloud_allowed()
            && self
                .cloud_status(seat)
                .is_some_and(|status| !status.removing)
    }

    pub(super) fn cloud_seat(&self, who: Agent) -> Option<&CloudSeat> {
        match who {
            Agent::Main => None,
            Agent::Task(id) => self.task(id)?.cloud.as_ref(),
        }
    }

    pub fn user(&self) -> &str {
        &self.user
    }

    pub fn state(&self) -> Option<&State> {
        self.state.as_ref()
    }

    /// What an agent runs as. One that never had a turn is as the team has it.
    pub fn seat(&self, who: Agent) -> Option<&Seat> {
        if self.cloud_seat(who).is_some() {
            return None;
        }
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
        if let Some(seat) = self.cloud_seat(who) {
            return globe_core::readable::visible(&seat.label()).into_owned();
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
        if !self.online {
            self.refused = Some(Refused {
                sent: None,
                why: "Disconnected. Try again after Globe reconnects.".into(),
            });
            cx.notify();
            return String::new();
        }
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
        if !self.online || self.memory.is_none() || self.state.is_none() {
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
                mut assistants,
                ..
            } => {
                if !self.linked {
                    return;
                }
                // A restricted machine can still revoke an existing connection.
                let enabled = cloud_allowed();
                self.cloud_online = online && address.is_some();
                self.cloud_address = address.filter(|_| enabled);
                for status in &mut assistants {
                    if !enabled
                        || !self.cloud_online
                        || status.removing
                        || status.problem.is_some()
                        || status.linked
                        || status
                            .code
                            .as_ref()
                            .is_some_and(|(_, until)| *until <= globe_connect::relay::now())
                    {
                        status.code = None;
                    }
                }
                self.assistants = assistants;
            }
            Told::Board {
                entries, memory, ..
            } => {
                self.online = true;
                self.linked = true;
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
            Told::Chunk { entries, .. } => {
                for entry in &entries {
                    self.add(entry);
                }
            }
            Told::Cleared { .. } => {
                self.state = Some(State::default());
                self.refused = None;
                self.sent.clear();
                self.notice = Some("Board history cleared.".into());
                self.seen = 0;
                self.read.clear();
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
            if entry.seq > state.last {
                state.apply(entry);
            }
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

    pub fn glance(&self) -> Glance {
        Glance {
            needs: self.needs().len(),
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
mod manage;
mod needs;
pub(super) use manage::{manage, recipients};
mod post;
mod rail;
mod rows;
mod talk;
mod words;
pub(super) use channel::Channel;
pub(super) use needs::NeedsPage;
pub(super) use rail::badge;
pub(super) use talk::Spot;
#[cfg(test)]
pub(super) mod tests;
