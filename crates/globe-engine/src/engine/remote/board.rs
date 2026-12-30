//! Only the local board may send a prompt with a role. A delivery id alone
//! (also supplied by ordinary clients) cannot make a thread a board member.

use super::{
    Delivered, Engine, Pending, Rejection, Settings, ThreadHandle, answered, lock, prompt,
    supervised,
};
use crate::{
    board::{Agent, Board},
    history::Visibility,
};
use globe_core::runtime::{InteractionMode, Permissions};
use serde_json::Value;

pub struct BoardCall {
    pub thread: String,
    pub key: String,
    pub agent: Agent,
    pub name: String,
    pub arguments: Value,
    pub id: String,
}

pub(in crate::engine) type BoardHandler =
    Box<dyn Fn(BoardCall) -> Result<String, String> + Send + Sync>;

fn permitted(change: &str, settings: &Settings, brief: &str) -> bool {
    Board::is_step(change)
        && !brief.trim().is_empty()
        && settings.permissions == Permissions::Manual
        && supervised::built_in(&settings.model)
}

impl Engine {
    pub fn on_board_call(
        &self,
        handle: impl Fn(BoardCall) -> Result<String, String> + Send + Sync + 'static,
    ) {
        let _ = self.0.board.set(Box::new(handle));
    }

    #[allow(clippy::too_many_arguments)]
    pub fn start_board_thread(
        &self,
        change: &str,
        space: &str,
        text: &str,
        settings: Settings,
        agent: Agent,
        title: &str,
        instructions: String,
    ) -> Pending {
        if !permitted(change, &settings, &instructions) {
            return answered(Err(Rejection::SettingsChanged));
        }
        self.start_prepared(change, space, text, &[], settings, |record| {
            record.board_agent = Some(agent);
            record.title = title.to_owned();
            (Delivered::Thread, Some(instructions))
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn send_board_prompt(
        &self,
        change: &str,
        thread: &str,
        text: &str,
        settings: Settings,
        seen: &Settings,
        agent: Agent,
        instructions: String,
    ) -> Pending {
        if !permitted(change, &settings, &instructions) {
            return answered(Err(Rejection::SettingsChanged));
        }
        self.on_thread(change, thread, Some(agent), |handle| {
            let checked = self.check(text, &[], &settings);
            handle
                .client(|inner, catalog| {
                    checked?;
                    let thread = &inner.thread;
                    let record = thread.record();
                    if record.board_agent() != Some(agent)
                        || !thread.supervised()
                        || record.interaction != InteractionMode::Default
                    {
                        return Err(Rejection::SettingsChanged);
                    }
                    if thread.busy() || thread.can_queue() || !thread.queue().is_empty() {
                        return Err(Rejection::Busy);
                    }
                    let lists = lock(&self.0.lists);
                    if lists.damaged.contains(&record.project) || thread.save_error().is_some() {
                        return Err(Rejection::OutcomeUnknown);
                    }
                    if !lists.spaces.iter().any(|space| {
                        space.root == record.project && handle.in_project(&lists, space)
                    }) {
                        return Err(Rejection::NotFound);
                    }
                    prompt(
                        inner,
                        catalog,
                        change,
                        text,
                        &settings,
                        seen,
                        Some(instructions),
                    )
                })
                .transpose()
        })
    }
}

impl ThreadHandle {
    pub fn allows_board(&self, key: &str, agent: Agent) -> bool {
        self.read_open(|thread| {
            let record = thread.record();
            record.board_agent() == Some(agent)
                && record.visibility != Visibility::Archived
                && record.interaction == InteractionMode::Default
                && thread.supervised()
                && thread.permits_tools(key)
        }) == Some(true)
    }

    /// A board records the result of a step only after its transcript is durable.
    pub fn store(&self) -> Option<crate::archive::Saving> {
        let mut inner = self.lock();
        if inner.closed || inner.thread.record().board_agent().is_none() {
            return None;
        }
        let save = inner.thread.begin_save()?;
        let (send, receipt) = async_channel::bounded(1);
        self.wait_for(crate::engine::Reply::Save(save, Some(send)));
        Some(receipt)
    }
}
