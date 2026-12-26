//! A new thread that goes on from an earlier prompt of another one. The other one
//! stays as it is.
use crate::{
    accounts::Provider,
    archive::Archive,
    history::{Fork, History, Record},
    thread::{Thread, branch_name},
};
use globe_core::{
    git::{self, Kept, Stop, Target},
    runtime::Permissions,
    session::{Outcome, TurnState},
};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Everything it takes to make the thread. [`Branch::make`] does it.
pub struct Branch {
    record: Record,
    /// The copy to begin from. A thread without one works in the project's folder.
    files: Option<(Target, Kept, PathBuf)>,
    /// The folder of the pictures that the conversation shows.
    pictures: PathBuf,
    archive: Archive,
}

/// Why no thread can begin at a prompt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum No {
    /// The transcript or its storage isn't here.
    NotHere,
    /// There is a copy, and nothing was kept of how it was then. The reason is there
    /// if Globe tried.
    NothingKept(Option<String>),
}

/// "Fix the login" gives "Fix the login (2)" if there is such a thread already, or
/// the next number that none has.
fn free_name(title: &str, taken: &[String]) -> String {
    let numbered = (2u32..).map(|n| format!("{title} ({n})"));
    let mut names = std::iter::once(title.to_owned()).chain(numbered);
    names.find(|name| !taken.contains(name)).unwrap_or_default()
}

impl Thread {
    /// Whether a new thread could begin before this turn.
    pub fn can_branch_off(&self, turn: usize) -> Result<(), No> {
        let record = self.record();
        let asked = record.session.turns().get(turn);
        if self.archive().is_none() || !asked.is_some_and(|turn| turn.prompt.is_some()) {
            return Err(No::NotHere);
        }
        let from = record.sources.get(&turn);
        if record.worktree().is_some() && from.is_none_or(|from| from.kept.is_none()) {
            let why = from.and_then(|from| from.not_kept.clone());
            return Err(No::NothingKept(why));
        }
        Ok(())
    }

    /// A thread with everything before this turn. The prompt is its draft, and gives
    /// it a name that is none of `taken`.
    pub fn branch_off(&self, turn: usize, taken: &[String]) -> Option<Branch> {
        self.can_branch_off(turn).ok()?;
        let old = self.record();
        let asked = old.session.turns().get(turn)?;
        let mut record = Record::new(old.project.clone());
        let prompt = asked.prompt.as_deref().unwrap_or_default();
        // Without anything said yet, it is a new thread like any other.
        if turn > 0 {
            record.name_after(prompt);
            record.title = free_name(&record.title, taken);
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
        // Claude Code can go on from the end of a turn. Otherwise the session stays
        // behind, and the user can hand over the last exchange.
        let ended = turn
            .checked_sub(1)
            .and_then(|last| old.session.turns().get(last));
        let ended =
            ended.is_some_and(|turn| matches!(turn.state, TurnState::Finished(Outcome::Completed)));
        if let Some(mut last) = record.sources.last_entry() {
            let last = last.get_mut();
            // A thread that was branched off and got no reply yet has none of its own.
            let inherited = old.fork.as_ref().filter(|fork| fork.turns == turn);
            let session = last.session.take();
            let session = session.or_else(|| Some(inherited?.session.clone()));
            let goes_on = ended && last.model.provider == Provider::Claude;
            record.fork = session.filter(|_| goes_on).and_then(|session| {
                let from = last.reached.clone()?;
                Some(Fork {
                    turns: turn,
                    session,
                    from,
                })
            });
        }
        record.draft = prompt.to_owned();
        record.draft_pictures = asked.pictures.clone();
        record.touch();
        let kept = old.sources.get(&turn).and_then(|from| from.kept.clone());
        let store = self.archive()?.kept_folder(old);
        Some(Branch {
            files: self
                .target()
                .zip(kept)
                .map(|(target, kept)| (target, kept, store)),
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
        let mut made = None;
        if let Some((old, kept, store)) = files {
            let root = archive.worktree_root(&record);
            let name = match record.untitled() {
                true => &record.draft,
                false => &record.title,
            };
            let branch = branch_name(&record.id, name);
            let tree = git::create_from(&old, &kept, &store, &root, &branch, stop)?;
            let project = record.project.clone();
            record = record.in_worktree(tree.clone());
            made = Some((
                Target {
                    project,
                    root,
                    tree,
                },
                kept,
            ));
        }
        let saved = save(&record, &pictures, &archive, stop);
        if saved.is_err()
            && let Some((target, kept)) = made
        {
            git::remove_unused(&target, &kept);
        }
        saved.map(|()| record.id)
    }
}

/// Writes the thread down, with the pictures that it shows.
fn save(record: &Record, pictures: &Path, archive: &Archive, stop: &Stop) -> Result<(), String> {
    let folder = archive.pictures_folder(record);
    let turns = record.session.turns().iter();
    let shown = turns.flat_map(|turn| &turn.pictures);
    for picture in shown.chain(&record.draft_pictures) {
        let (Some(from), Some(to)) = (picture.path(pictures), picture.path(&folder)) else {
            continue;
        };
        if !to.exists() {
            fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
            // One that is missing shows as missing, as in the other thread.
            let _ = fs::copy(from, to);
        }
    }
    if stop.stopped() {
        return Err("Stopped.".into());
    }
    let history = History::new(archive.root().to_owned());
    match history.import(record) {
        Ok(true) => Ok(()),
        Ok(false) => Err("The new thread is there already.".into()),
        Err(why) => Err(format!("Couldn’t save the new thread. {why}")),
    }
}

#[cfg(test)]
mod tests {
    use super::free_name;

    #[test]
    fn a_thread_gets_a_number_if_another_one_has_its_name() {
        let taken = ["Fix it".into(), "Fix it (2)".into()];
        assert_eq!(free_name("Fix it", &taken), "Fix it (3)");
        assert_eq!(free_name("Plan", &taken), "Plan");
    }
}
