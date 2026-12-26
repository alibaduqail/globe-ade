//! A new thread that goes on from an earlier prompt of another one. The other one
//! stays as it is.
use crate::{
    accounts::Provider,
    archive::Archive,
    history::{Fork, History, Parent, Record},
    saved_file,
    thread::{Thread, branch_name},
};
use globe_core::{
    git::{self, Kept, Stop, Target, Worktree},
    runtime::Permissions,
    session::{Outcome, Turn, TurnState},
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    sync::Arc,
    thread,
};

/// Everything it takes to make the thread. [`Branch::make`] does it.
pub struct Branch {
    record: Record,
    /// The copy to begin from. A thread without one works in the project's folder.
    files: Option<(Target, Kept)>,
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

impl Record {
    /// Where the provider's session can go on for a thread that begins before this
    /// turn: at the end of the last one that ended well. Only Claude Code can do that,
    /// and it doesn't know what was stopped or failed after that.
    fn fork_at(&self, turn: usize) -> Option<Fork> {
        let turns = self.session.turns().get(..turn)?;
        let whole =
            |turn: &Arc<Turn>| matches!(turn.state, TurnState::Finished(Outcome::Completed));
        let last = turns.iter().rposition(whole)?;
        let source = self.sources.get(&last)?;
        let newest = self.sources.range(..turn).next_back()?.1;
        if newest.model.provider != Provider::Claude || !newest.model.same_provider(&source.model) {
            return None;
        }
        // A thread that was branched off itself went on in the session of another one.
        let inherited = self.fork.as_ref().filter(|fork| fork.known == last + 1);
        let session = source
            .session
            .as_ref()
            .or(inherited.map(|fork| &fork.session));
        Some(Fork {
            turns: turn,
            known: last + 1,
            session: session?.clone(),
            from: source.reached.clone()?,
        })
    }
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
        record.fork = old.fork_at(turn);
        record.parent = Some(Parent {
            thread: old.id.clone(),
            turn,
            first: old.family().to_owned(),
        });
        if let Some(mut last) = record.sources.last_entry() {
            last.get_mut().session = None;
        }
        record.draft = prompt.to_owned();
        // An agent reads what was pasted without a question only beside its own thread.
        let own = self.archive()?.pictures_folder(&record);
        if let Some((from, to)) = self.pasted_folder().zip(pasted(&own)) {
            let [from, to] = [from, to].map(|folder| folder.display().to_string());
            record.draft = record.draft.replace(&from, &to);
        }
        record.draft_pictures = asked.pictures.clone();
        record.touch();
        let kept = old.sources.get(&turn).and_then(|from| from.kept.clone());
        let files = self.target().zip(kept);
        record.began_with = files.as_ref().map(|(_, kept)| kept.clone());
        Some(Branch {
            files,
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
        let Some((old, kept)) = files else {
            save(&record, &pictures, &archive, stop)?;
            return Ok(record.id);
        };
        let name = match record.untitled() {
            true => &record.draft,
            false => &record.title,
        };
        let making = Making {
            project: record.project.clone(),
            root: archive.worktree_root(&record),
            branch: branch_name(&record.id, name),
            kept,
        };
        let note = making.note(archive.root(), &record.id);
        let note = note.map_err(|why| format!("Couldn’t save the new thread. {why}"))?;
        let made = making.make(&old, &archive, stop).and_then(|tree| {
            record = record.clone().in_worktree(tree);
            save(&record, &pictures, &archive, stop).inspect_err(|_| making.remove())
        });
        // Until now, the next Globe would have removed what this one left.
        let _ = fs::remove_file(note.path);
        made.map(|()| record.id)
    }
}

/// A copy that no thread has yet.
#[derive(Serialize, Deserialize)]
struct Making {
    project: PathBuf,
    root: PathBuf,
    branch: String,
    kept: Kept,
}

/// A [`Making`] on disk. The lock says that its Globe still runs.
struct Note {
    path: PathBuf,
    _lock: File,
}

const NOTES: &str = "making";

impl Making {
    fn note(&self, data: &Path, id: &str) -> io::Result<Note> {
        let folder = data.join(NOTES);
        let path = folder.join(format!("{id}.json"));
        let note = saved_file::prepare(&folder, |file| Ok(serde_json::to_writer(file, self)?))?;
        note.as_file().lock()?;
        let lock = note.persist(&path)?;
        Ok(Note { path, _lock: lock })
    }

    fn make(&self, old: &Target, archive: &Archive, stop: &Stop) -> Result<Worktree, String> {
        let stores = archive.kept_folder();
        git::create_from(old, &self.kept, &stores, &self.root, &self.branch, stop)
    }

    fn remove(&self) {
        git::remove_unused(&self.project, &self.root, &self.branch, &self.kept);
    }
}

/// Removes the copies that a Globe was making when it ended, and that no thread has.
/// Does not wait.
pub(crate) fn clear_unfinished(data: &Path) {
    let Ok(notes) = fs::read_dir(data.join(NOTES)) else {
        return;
    };
    let notes: Vec<_> = notes.flatten().map(|note| note.path()).collect();
    let history = History::new(data.to_owned());
    let clear = move |path: &Path| -> io::Result<()> {
        let file = File::open(path)?;
        // Another process still makes this one.
        file.try_lock()?;
        if let Ok(making) = serde_json::from_reader::<_, Making>(&file)
            && let Some(id) = path.file_stem().and_then(|id| id.to_str())
            && !history.has(&making.project, id)
        {
            making.remove();
        }
        fs::remove_file(path)
    };
    if !notes.is_empty() {
        thread::spawn(move || notes.iter().for_each(|path| drop(clear(path))));
    }
}

/// Where the long texts of a thread are, beside its pictures.
fn pasted(pictures: &Path) -> Option<PathBuf> {
    Some(pictures.parent()?.join("pasted"))
}

/// Writes the thread down, with the pictures that it shows and the texts that its draft
/// names.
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
    let texts = pasted(pictures).zip(pasted(&folder));
    if let Some((from, to)) = texts {
        for text in fs::read_dir(from).into_iter().flatten().flatten() {
            let to = to.join(text.file_name());
            if record.draft.contains(&*to.to_string_lossy()) && !to.exists() {
                fs::create_dir_all(to.parent().unwrap_or(&folder)).map_err(|e| e.to_string())?;
                let _ = fs::copy(text.path(), to);
            }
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
