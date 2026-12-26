//! A new thread that goes on from an earlier prompt of another one. The other one
//! stays as it is.
use crate::{
    accounts::Provider,
    archive::Archive,
    history::{History, Record},
    thread::Thread,
};
use globe_core::{
    git::{self, Kept, Stop, Target},
    runtime::Permissions,
    session::{Outcome, TurnState},
};
use std::{fs, path::PathBuf};

/// Everything it takes to make the thread. [`Branch::make`] does it.
pub struct Branch {
    record: Record,
    /// The copy to begin from. A thread without one works in the project's folder.
    files: Option<(Target, Kept)>,
    /// The folder of the pictures that the conversation shows.
    pictures: PathBuf,
    archive: Archive,
}

/// Why no thread can begin at a prompt, in words for a menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum No {
    /// The transcript or its storage isn't here.
    NotHere,
    /// There is a copy, and nothing was kept of how it was then.
    NothingKept,
}

impl Thread {
    /// Whether a new thread could begin before this turn.
    pub fn can_branch_off(&self, turn: usize) -> Result<(), No> {
        let record = self.record();
        let asked = record.session.turns().get(turn);
        if self.archive().is_none() || !asked.is_some_and(|turn| turn.prompt.is_some()) {
            return Err(No::NotHere);
        }
        let kept = record
            .sources
            .get(&turn)
            .and_then(|from| from.kept.as_ref());
        // Before the first prompt there is only the project.
        if turn > 0 && record.worktree().is_some() && kept.is_none() {
            return Err(No::NothingKept);
        }
        Ok(())
    }

    /// A thread with this name and everything before this turn. The prompt is its
    /// draft. Before the first turn that is a new thread, named after its prompt.
    pub fn branch_off(&self, turn: usize, name: String) -> Option<Branch> {
        self.can_branch_off(turn).ok()?;
        let old = self.record();
        let asked = old.session.turns().get(turn)?;
        let mut record = Record::new(old.project.clone());
        if turn > 0 {
            record.title = name;
        }
        record.model = old.model.clone();
        record.effort = old.effort.clone();
        // Each thread asks for this one itself.
        record.permissions = match old.permissions {
            Permissions::Bypass => Permissions::Manual,
            permissions => permissions,
        };
        record.session = old.session.before(turn);
        let sources = old.sources.range(..turn);
        record.sources = sources.map(|(at, from)| (*at, from.clone())).collect();
        record.branched = (turn > 0).then_some(turn);
        // The provider can go on from the end of a turn. Otherwise its session stays
        // behind, and the user can hand over the last exchange.
        let ended = turn
            .checked_sub(1)
            .and_then(|last| old.session.turns().get(last));
        let ended =
            ended.is_some_and(|turn| matches!(turn.state, TurnState::Finished(Outcome::Completed)));
        if let Some(mut last) = record.sources.last_entry() {
            let last = last.get_mut();
            if !ended || last.reached.is_none() || last.model.provider != Provider::Claude {
                last.session = None;
            }
        }
        record.draft = asked.prompt.clone().unwrap_or_default();
        record.draft_pictures = asked.pictures.clone();
        record.touch();
        let kept = old.sources.get(&turn).and_then(|from| from.kept.clone());
        let kept = kept.filter(|_| turn > 0);
        Some(Branch {
            files: self.target().zip(kept),
            pictures: self.pictures_folder()?,
            archive: self.archive()?.clone(),
            record,
        })
    }
}

impl Branch {
    /// Makes the copy and writes the thread down, so that reading the project lists
    /// it. Returns its id. It can take as long as a checkout.
    pub fn make(self, stop: &Stop) -> Result<String, String> {
        let Self {
            mut record,
            files,
            pictures,
            archive,
        } = self;
        if let Some((old, kept)) = files {
            let root = archive.worktree_root(&record);
            let branch = format!("{}-{}", old.tree.branch, &record.id[..4]);
            let tree = git::create_from(&old, &kept, &root, &branch, stop)?;
            record = record.in_worktree(tree);
        }
        let folder = archive.pictures_folder(&record);
        let all = record
            .session
            .turns()
            .iter()
            .flat_map(|turn| &turn.pictures);
        for picture in all.chain(&record.draft_pictures) {
            let (Some(from), Some(to)) = (picture.path(&pictures), picture.path(&folder)) else {
                continue;
            };
            if !to.exists() {
                fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
                // One that is missing shows as missing, as in the other thread.
                let _ = fs::copy(from, to);
            }
        }
        let history = History::new(archive.root().to_owned());
        match history.import(&record) {
            Ok(true) => Ok(record.id),
            Ok(false) => Err("The new thread is there already.".into()),
            Err(why) => Err(format!("Couldn’t save the new thread. {why}")),
        }
    }
}
