//! A completed prompt and the two snapshots that belong to it.
use super::Thread;
use globe_core::{
    git::{Kept, Target},
    session::{Outcome, Turn, TurnState},
};
use std::path::PathBuf;

/// Everything a background reader needs to compare this turn without holding the thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnComparison {
    pub turn: usize,
    pub target: Target,
    pub stores: PathBuf,
    pub before: Kept,
    pub after: Kept,
}

fn completed(turn: &Turn) -> bool {
    turn.prompt.is_some() && turn.state == TurnState::Finished(Outcome::Completed)
}

impl Thread {
    fn first_own_turn(&self) -> usize {
        let parent = self.record.parent().map_or(0, |parent| parent.turn);
        let imported = self.record.origin.as_ref().map_or(0, |origin| origin.turns);
        parent.max(imported)
    }

    // A portable handoff can contain imported replies without an Origin.
    fn external_reply(&self, turn: usize) -> bool {
        self.record
            .sources
            .get(&turn)
            .is_some_and(|s| s.external_author.is_some())
    }

    /// A historical review may include inherited snapshots. Once the thread
    /// starts its own turns each pair must come from its own store.
    pub(super) fn check_turn_pair(
        &self,
        turn: usize,
        before: &Kept,
        after: &Kept,
    ) -> Result<(), String> {
        if turn >= self.first_own_turn()
            && (!before.belongs_to(&self.record.id) || !after.belongs_to(&self.record.id))
        {
            return Err("These saved files don’t belong to this thread.".into());
        }
        if !before.same_scope(after) {
            return Err(
                "The repositories changed during this turn. A complete comparison is unavailable."
                    .into(),
            );
        }
        Ok(())
    }

    /// The zero-based index of the latest completed reply to this thread's own prompts.
    /// A missing snapshot must not silently select an earlier reply.
    pub fn last_completed_turn(&self) -> Option<usize> {
        if !self.record.opened() {
            return None;
        }
        let turns = self.record.session.turns();
        let first = self.first_own_turn();
        let index = turns
            .get(first..)?
            .iter()
            .enumerate()
            .rposition(|(offset, turn)| completed(turn) && !self.external_reply(first + offset))?;
        Some(first + index)
    }

    /// Reads only the open transcript and its metadata. Git checks the copy and the
    /// saved objects later, outside the thread lock.
    pub fn changes_for(&self, turn: usize) -> Result<TurnComparison, String> {
        if !self.record.opened() {
            return Err("Open this conversation to see its changes.".into());
        }
        if turn < self.first_own_turn() || self.external_reply(turn) {
            return Err("This reply came from another conversation.".into());
        }
        if !self
            .record
            .session
            .turns()
            .get(turn)
            .is_some_and(|reply| completed(reply))
        {
            return Err("Choose a completed reply to one of your messages.".into());
        }
        let stores = self
            .archive
            .as_ref()
            .ok_or("Globe can’t reach its saved files.")?
            .kept_folder();
        let target = self
            .target()
            .ok_or("This thread has no copy of the project to compare.")?;
        let source = self
            .record
            .sources
            .get(&turn)
            .ok_or("Globe has no saved files for this reply.")?;
        let before = source.kept.as_ref().ok_or_else(|| {
            let message = "Globe couldn’t save the files before this message.";
            match &source.not_kept {
                Some(why) => format!("{message} {why}"),
                None => message.to_owned(),
            }
        })?;
        let after = source
            .after
            .as_ref()
            .ok_or("The saved files from the end of this reply aren’t available.")?;
        self.check_turn_pair(turn, before, after)?;
        Ok(TurnComparison {
            turn,
            target,
            stores,
            before: before.clone(),
            after: after.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Kept, Outcome, Thread};
    use crate::{
        archive::Worker,
        history::{Origin, Outline, Parent, Record, Source},
        models::Model,
    };
    use globe_core::git::Worktree;

    fn saved(thread: &str, head: &str) -> Kept {
        serde_json::from_value(serde_json::json!({"store": thread, "head": head.repeat(40)}))
            .unwrap()
    }

    fn record(worker: &Worker) -> Record {
        Record::new(worker.archive.root().join("project")).in_worktree(Worktree {
            branch: "topic".into(),
            base: Some("main".into()),
            subdir: "app".into(),
            start: "a".repeat(40),
            sparse: None,
            companions: Vec::new(),
            from_remote: false,
        })
    }

    #[test]
    fn only_own_completed_replies_can_supply_a_pair() {
        let temp = tempfile::tempdir().unwrap();
        let worker = Worker::read_only(temp.path().to_owned());
        let mut record = record(&worker);
        let before = saved(&record.id, "a");
        let after = saved(&record.id, "b");
        let source = Source {
            kept: Some(before.clone()),
            after: Some(after.clone()),
            ..Source::default()
        };
        for outcome in [Outcome::Completed, Outcome::Completed, Outcome::Interrupted] {
            let turn = record.session.turns().len();
            record.session.import_turn(
                "Question".into(),
                [globe_core::session::ImportedItem::Text("Reply".into())],
                outcome,
            );
            record.sources.insert(turn, source.clone());
        }
        record.parent = Some(Parent {
            thread: "parent".into(),
            first: "parent".into(),
            turn: 1,
            delegation: None,
            side_chat: None,
            side_context: None,
        });
        let mut thread = Thread::new(record, Some(worker.archive.clone()), Model::default());
        assert_eq!(thread.last_completed_turn(), Some(1));
        assert!(thread.changes_for(0).is_err());
        assert!(thread.changes_for(2).is_err());
        assert!(thread.changes_for(3).is_err());
        // No repository or store exists yet. Only the background reader needs them.
        let pair = thread.changes_for(1).unwrap();
        assert_eq!(pair.turn, 1);
        assert_eq!(pair.before, before);
        assert_eq!(pair.after, after);
        assert_eq!(
            pair.target.root,
            temp.path().join("worktrees").join(&thread.record.id)
        );
        assert_eq!(pair.stores, temp.path().join("kept"));

        thread.record.parent = None;
        // A received handoff has an external author, even without an import origin.
        for source in thread.record.sources.values_mut() {
            source.external_author = Some("Previous assistant".into());
        }
        assert_eq!(thread.last_completed_turn(), None);
        assert!(thread.changes_for(1).is_err());
        for source in thread.record.sources.values_mut() {
            source.external_author = None;
        }
        thread.record.origin = Some(Origin {
            t3: true,
            native_ids: Vec::new(),
            updated_ms: 0,
            turns: 2,
            branch: None,
            linked_root: Some(temp.path().join("imported")),
        });
        assert_eq!(thread.last_completed_turn(), None);
        assert!(thread.changes_for(1).is_err());
        thread
            .record
            .session
            .import_exchange("Continue".into(), "Here".into());
        assert_eq!(thread.last_completed_turn(), Some(3));
        assert!(thread.changes_for(3).is_err());
        thread.record.sources.insert(3, source);
        assert_eq!(
            thread.changes_for(3).unwrap().target.root,
            temp.path().join("imported")
        );
        thread.record.outline = Some(Outline::of(&thread.record.session));
        assert_eq!(thread.last_completed_turn(), None);
        assert!(thread.changes_for(3).is_err());
    }

    #[test]
    fn missing_or_foreign_snapshots_never_select_an_earlier_turn() {
        let temp = tempfile::tempdir().unwrap();
        let worker = Worker::read_only(temp.path().to_owned());
        let mut record = record(&worker);
        let own = saved(&record.id, "a");
        let other = saved("another", "b");
        let different_scope: Kept = serde_json::from_value(serde_json::json!({
            "store": record.id, "head": "b".repeat(40), "subfolder": [10, 20]
        }))
        .unwrap();
        for _ in 0..2 {
            record
                .session
                .import_exchange("Question".into(), "Reply".into());
        }
        record.sources.insert(
            0,
            Source {
                kept: Some(own.clone()),
                after: Some(own.clone()),
                ..Source::default()
            },
        );
        let mut thread = Thread::new(record, Some(worker.archive.clone()), Model::default());
        for (before, after) in [
            (Some(&own), None),
            (None, Some(&own)),
            (Some(&own), Some(&other)),
            (Some(&other), Some(&own)),
            (Some(&own), Some(&different_scope)),
            (Some(&other), Some(&other)),
        ] {
            thread.record.sources.insert(
                1,
                Source {
                    kept: before.cloned(),
                    after: after.cloned(),
                    ..Source::default()
                },
            );
            assert_eq!(thread.last_completed_turn(), Some(1));
            assert!(thread.changes_for(1).is_err());
            let reviews = thread.turn_changes();
            assert_eq!(reviews[0].number, 2);
            assert!(reviews[0].snapshots.is_err());
            assert_eq!(reviews[1].number, 1);
            assert!(reviews[1].snapshots.is_ok());
            assert!(thread.changes_for(0).is_ok());
        }
    }
}
