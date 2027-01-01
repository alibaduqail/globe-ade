//! A merge writes a single pending delivery on the original parent. Its
//! receipt survives consumption, so an exact retry cannot re-arm the delivery.
use super::*;
use globe_core::session::{BlockState, ItemContent, Session, Turn};

const MERGE: &str = "orbit.transfer.outside.merge.v1:";
const INVALID_MERGE: Rejection =
    Rejection::Invalid("Choose a fork, its parent, a completed fork run and a client request ID.");

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    MergeBack(Merge),
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Merge {
    thread_id: String,
    target_thread_id: String,
    source_point: Point,
    client_request_id: String,
}

impl Engine {
    /// Call only on a host that has separately authorized outside merges.
    /// The host supplies the grant identity and checks it through publication.
    pub fn merge_supervised(
        &self,
        space: &Space,
        owner: &str,
        args: Value,
        live: impl Fn() -> bool,
    ) -> Result<Value, Rejection> {
        let grant = Grant::new(self, space, owner, &live)?;
        let Request::MergeBack(request) =
            serde_json::from_value(args).map_err(|_| INVALID_MERGE)?;
        if !matches!(request.source_point, Point::Run { .. })
            || request.thread_id == request.target_thread_id
        {
            return Err(INVALID_MERGE);
        }
        let reply = grant.merge(request)?;
        grant.check()?;
        Ok(reply)
    }
}

impl Grant<'_> {
    pub(super) fn merge_id(&self, key: &str) -> Option<String> {
        let id = SupervisedId::from_delivery(key)?;
        let command = id.command.strip_prefix(MERGE)?;
        (!id.launch
            && id.project == self.project
            && id.launched_by.as_deref() == Some(self.owner)
            && Uuid::try_parse(command).is_ok_and(|uuid| uuid.to_string() == command))
        .then_some(id.command)
    }

    fn merge(&self, request: Merge) -> Result<Value, Rejection> {
        let engine = self.engine;
        let source = engine
            .thread(&request.thread_id)
            .ok_or(Rejection::NotFound)?;
        let target = engine
            .thread(&request.target_thread_id)
            .ok_or(Rejection::NotFound)?;
        let (_, key) = self.identity(MERGE, &request.client_request_id, &request)?;
        // Open the two owned transcripts separately, including on a restored receipt.
        let authorized = || {
            let child = self.checked(&source)?;
            direct_fork(child.thread.record(), target.id())?;
            drop(child);
            let parent = self.inspect(&target)?;
            let record = parent.thread.record();
            if record.parent().is_some() {
                return Err(Rejection::NotFound);
            }
            Ok(record.transfers.contains_key(&key))
        };
        authorized()?;
        let pending = engine.control_once(&key, true, || {
            let _joining = engine.0.profile_saves.joining();
            let (child, mut parent) = crate::engine::transfer_locks::acquire(
                || Ok(()),
                || {
                    // No other conversation is held yet. Keep the source's
                    // usual recovery after a panicking reader.
                    let child = source.lock();
                    Ok((child, target.try_for_transfer()?))
                },
            )?;
            self.validate(&source, &child)?;
            Self::no_pending_transfer(&child)?;
            self.validate(&target, &parent)?;
            let transfer = request.prepare(&child.thread, &parent.thread, &engine.catalog())?;
            let mut proposed = parent.thread.record().clone();
            proposed.transfers.insert(key.clone(), transfer.clone());
            self.check()?;
            let saved = parent
                .thread
                .archive()
                .ok_or(Rejection::CouldNotSave)?
                .save(&proposed, Vec::new());
            drop(child);
            // Keep the next prompt behind the same lock until the archive agrees.
            saved
                .recv_blocking()
                .map_err(|_| Rejection::OutcomeUnknown)?
                .map_err(|_| Rejection::CouldNotSave)?;
            let reply = transfer.reply(target.id());
            parent.thread.install_transfer(key.clone(), transfer);
            target.carry_out(&mut parent, crate::engine::By::Client);
            Ok(reply)
        });
        pending
            .recv_blocking()
            .map_err(|_| Rejection::OutcomeUnknown)??;
        if !authorized()? {
            return Err(Rejection::NotFound);
        }
        engine.control_result(&key).ok_or(Rejection::OutcomeUnknown)
    }
}

fn public_reply(record: &Record, index: usize, turn: &Turn) -> bool {
    let Some(last) = turn.items.last() else {
        return false;
    };
    let ItemContent::Text(answer) = &last.content else {
        return false;
    };
    last.state == BlockState::Completed
        && !answer.trim().is_empty()
        && visible(answer) == answer.as_str()
        && turn.prompt.as_deref().is_some_and(|p| visible(p) == p)
        && record
            .sources
            .get(&index)
            .is_some_and(|s| s.external_author.is_none())
}

fn direct_fork<'a>(
    child: &'a Record,
    target: &str,
) -> Result<(&'a ContextTransfer, usize), Rejection> {
    let (fork, receipt) = child.outside_fork().ok_or(Rejection::NotFound)?;
    let parent = child.parent().ok_or(Rejection::NotFound)?;
    if fork.source != target
        || parent.first != target
        || receipt.command.strip_prefix(PREFIX) != Some(child.id.as_str())
    {
        return Err(Rejection::NotFound);
    }
    Ok((fork, parent.turn))
}

impl Merge {
    fn prepare(
        &self,
        source: &Thread,
        target: &Thread,
        catalog: &crate::models::Catalog,
    ) -> Result<ContextTransfer, Rejection> {
        let child = source.record();
        let parent = target.record();
        let (fork, first) = direct_fork(child, target.id())?;
        if parent.parent().is_some()
            || parent
                .transfers
                .values()
                .any(|t| matches!(t.state, TransferState::Pending { .. }))
            || parent.turn_count().checked_sub(1) != Some(fork.turn)
            || parent.turn_for_run(&fork.source_run) != Some(fork.turn)
            || target.active_choice() != target.choice()
        {
            return Err(Rejection::SettingsChanged);
        }
        // A portable fork can omit exchanges. Recreate the same filtered prefix
        // instead of treating its length as an index into the original session.
        let copy = target.repository_copy(fork.turn).map_err(|_| UNSTABLE)?;
        let mut prefix = Session::new();
        for turn in copy.turns {
            prefix.import_exchange(turn.user, turn.assistant);
        }
        if prefix.turns().len() != first
            || child.session.turns().get(..first) != Some(prefix.turns())
        {
            return Err(Rejection::SettingsChanged);
        }
        let through = selected_turn(source, Some(&self.source_point))?;
        let text = source
            .fork_excerpts_matching(first, through, |index, turn| {
                public_reply(child, index, turn)
            })
            .ok_or(UNSTABLE)?;
        let model = target.model(catalog);
        model.validate().map_err(|_| Rejection::SettingsChanged)?;
        Ok(ContextTransfer {
            source: source.id().to_owned(),
            source_run: child.run_id(through),
            turn: through,
            sequence: parent.session.event_count(),
            checkout: None,
            state: TransferState::Pending {
                text,
                next: parent.turn_count(),
                model,
            },
        })
    }
}
