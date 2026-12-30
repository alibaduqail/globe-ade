use super::{Reply, Thread, ThreadHandle, Visibility, independent, lock, output, output_schema};
use crate::{
    engine::{By, SupervisedId, cli::UNKNOWN},
    thread::questions,
};
use globe_core::session::{Outcome, TurnState};
use serde_json::{Value, json};

const INACTIVE: &str = "This tool session is no longer active.";
const UNASKED: &str = "This turn was not asked for a result. Reply in your message instead.";

#[derive(PartialEq)]
struct Request {
    launch: usize,
    active: usize,
    active_revision: Option<u64>,
    schema: Value,
}

fn request(thread: &Thread, key: &str, project: &str) -> Result<Request, &'static str> {
    let record = thread.record();
    if !thread.permits_tools(key)
        || thread.held()
        || thread.session_lost()
        || !thread.supervised()
        || record.visibility == Visibility::Archived
        || record.parent.is_some()
    {
        return Err(INACTIVE);
    }
    let delivery = record.deliveries.first().ok_or(UNASKED)?;
    let launch = delivery.turn.ok_or(UNASKED)?;
    let output = record.output_for(launch).ok_or(UNASKED)?;
    if !thread.shares_output(output, Some(launch)) {
        return Err(INACTIVE);
    }
    let id = SupervisedId::from_delivery(&delivery.id).ok_or(UNASKED)?;
    if !id.launch
        || (id.launched_by.is_none() && output.outside_grant.is_none())
        || id.project != project
    {
        return Err(UNASKED);
    }
    let active = questions::running(thread).ok_or(INACTIVE)?;
    if active != launch
        && !matches!(
            record.session.turns().get(launch).map(|t| &t.state),
            Some(TurnState::Finished(Outcome::Completed))
        )
    {
        return Err(UNASKED);
    }
    Ok(Request {
        launch,
        active,
        active_revision: record.session.turn_revision(active),
        schema: output.schema.clone(),
    })
}

pub(super) fn submit(actor: &ThreadHandle, key: &str, json: &str) -> Result<Reply, String> {
    let current = |t: &Thread| request(t, key, &actor.slot.space);
    let asked = actor.read_open(current).ok_or(INACTIVE)??;
    let result = output_schema::check_output(&asked.schema, json)?.to_string();
    let receipt = || Reply::Tool(json!({"runId":output::run(actor.id(), asked.launch)}));
    let (send, saved) = async_channel::bounded(1);
    {
        // Validation runs outside the lock. A stop, new turn or project change wins.
        let mut inner = actor.lock();
        if inner.closed || current(&inner.thread)? != asked {
            return Err(INACTIVE.into());
        }
        let lists = lock(&actor.engine.0.lists);
        if !lists
            .spaces
            .iter()
            .any(|s| s.root == inner.thread.record().project && actor.in_project(&lists, s))
        {
            return Err(INACTIVE.into());
        }
        let Some(saving) = inner.thread.save_launch_output(asked.active, result)? else {
            return Ok(receipt());
        };
        actor.wait_for(crate::engine::Reply::Save(saving, Some(send)));
    }
    saved
        .recv_blocking()
        .map_err(|_| UNKNOWN)?
        .map_err(|_| UNKNOWN)?;
    actor.act(By::Engine, |inner| inner.thread.launch_output_saved());
    independent::actor(actor, key)?;
    Ok(receipt())
}
