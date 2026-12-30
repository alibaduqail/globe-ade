//! A new thread that starts before a prompt or after a reply in another thread.
use crate::{
    accounts::Provider,
    archive::Archive,
    engine::Engine,
    history::{Fork, History, Parent, Record, WorkspaceChoice},
    saved_file,
    thread::{Thread, branch_name},
};
use globe_core::{
    git::{self, Kept, Stop, Target, Worktree},
    runtime::Permissions,
    session::{ItemContent, Outcome, Turn, TurnState},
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
    fork_revision: Option<u64>,
    /// The copy to begin from. A thread without one works in the project's folder.
    files: Option<(Target, Kept)>,
    /// The folder of the pictures that the conversation shows.
    pictures: PathBuf,
    archive: Archive,
}

#[derive(Clone, Copy)]
enum Point {
    Before,
    After,
    Transfer,
}

/// Why no thread can begin at this point.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum No {
    /// The transcript or its storage isn't here.
    NotHere,
    /// Git is still capturing the files for this reply.
    Saving,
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

fn completed_reply(turn: &Turn) -> bool {
    turn.prompt.is_some()
        && turn.state == TurnState::Finished(Outcome::Completed)
        && turn
            .items
            .iter()
            .any(|item| matches!(&item.content, ItemContent::Text(text) if !text.trim().is_empty()))
}

impl Thread {
    /// Whether a new thread could begin before this turn.
    pub fn can_branch_off(&self, turn: usize) -> Result<(), No> {
        self.branch_files(turn, Point::Before).map(drop)
    }

    /// Whether a new thread could continue from this reply.
    pub fn can_fork_after(&self, turn: usize) -> Result<(), No> {
        self.branch_files(turn, Point::After).map(drop)
    }

    pub(crate) fn can_transfer_after(&self, turn: usize) -> bool {
        // A repository fork can return excerpts but cannot create another fork.
        if self.record().repository_fork().is_some() {
            return self
                .record()
                .session
                .turns()
                .get(turn)
                .is_some_and(|turn| completed_reply(turn));
        }
        self.branch_files(turn, Point::Transfer).is_ok()
    }

    /// The latest answer, even if its files aren't available yet.
    pub fn last_completed_reply(&self) -> Option<usize> {
        let turns = self.record().session.turns();
        turns.iter().rposition(|turn| completed_reply(turn))
    }

    fn branch_files(&self, turn: usize, point: Point) -> Result<Option<(Target, &Kept)>, No> {
        let record = self.record();
        let asked = record.session.turns().get(turn).ok_or(No::NotHere)?;
        let valid = match point {
            Point::Before => asked.prompt.is_some(),
            Point::After | Point::Transfer => completed_reply(asked),
        };
        if self.archive().is_none() || !valid || record.repository_fork().is_some() {
            return Err(No::NotHere);
        }
        if record.worktree().is_none() {
            return Ok(None);
        }
        let target = self.target().ok_or(No::NotHere)?;
        let source = record.sources.get(&turn).ok_or(No::NothingKept(None))?;
        let kept = match point {
            Point::Before => source
                .kept
                .as_ref()
                .ok_or_else(|| No::NothingKept(source.not_kept.clone()))?,
            Point::After | Point::Transfer if self.saving_reply() == Some(turn) => {
                return Err(No::Saving);
            }
            Point::After | Point::Transfer => source.after.as_ref().ok_or(No::NothingKept(None))?,
        };
        // A context transfer checks the whole snapshot but never recreates it.
        if !matches!(point, Point::Transfer) {
            kept.single_repository()
                .map_err(|why| No::NothingKept(Some(why)))?;
        }
        Ok(Some((target, kept)))
    }

    /// A thread with everything before this turn. The prompt is its draft, and gives
    /// it a name that is none of `taken`.
    pub fn branch_off(&self, turn: usize, taken: &[String]) -> Option<Branch> {
        self.branch_at(turn, Point::Before, taken)
    }

    /// A thread with the conversation through this reply and an empty composer.
    pub fn fork_after(&self, turn: usize, taken: &[String]) -> Option<Branch> {
        self.branch_at(turn, Point::After, taken)
    }

    pub(crate) fn transfer_after(&self, turn: usize) -> Option<Branch> {
        self.branch_at(turn, Point::Transfer, &[])
    }

    fn branch_at(&self, turn: usize, point: Point, taken: &[String]) -> Option<Branch> {
        let files = self.branch_files(turn, point).ok()?;
        let old = self.record();
        let asked = old.session.turns().get(turn)?;
        let prompt = asked.prompt.as_deref()?;
        let workspace = match (point, &files) {
            (Point::After | Point::Transfer, None) => WorkspaceChoice::Project,
            _ => WorkspaceChoice::NewWorktree,
        };
        let mut record = Record::new_in_workspace(old.project.clone(), workspace);
        let inherited = match point {
            Point::Before => {
                record.draft = prompt.to_owned();
                record.draft_pictures = asked.pictures.clone();
                // Claude can read a long paste without asking only beside this thread.
                let own = self.archive()?.pictures_folder(&record);
                if let Some((from, to)) = self.pasted_folder().zip(pasted(&own)) {
                    let [from, to] = [from, to].map(|folder| folder.display().to_string());
                    record.draft = record.draft.replace(&from, &to);
                }
                turn
            }
            Point::After | Point::Transfer => turn + 1,
        };
        // Without anything said yet, it is a new thread like any other.
        if inherited > 0 {
            record.title = crate::history::message_title(prompt, &asked.pictures);
            record.title = free_name(&record.title, taken);
        }
        record.model = old.model.clone();
        record.history_off = old.history_off;
        record.effort = old.effort.clone();
        // Each thread asks for this one itself.
        record.permissions = match old.permissions {
            Permissions::Bypass => Permissions::Manual,
            permissions => permissions,
        };
        record.session = old.session.before(inherited);
        let sources = old.sources.range(..inherited);
        record.sources = sources.map(|(at, from)| (*at, from.clone())).collect();
        record.fork = old.fork_at(inherited);
        record.parent = Some(Parent {
            thread: old.id.clone(),
            turn: inherited,
            first: old.family().to_owned(),
            delegation: None,
            side_chat: None,
            side_context: old.side_context().cloned(),
        });
        if let Some(mut last) = record.sources.last_entry() {
            last.get_mut().session = None;
        }
        record.touch();
        let files = files.map(|(target, kept)| (target, kept.clone()));
        record.began_with = files.as_ref().map(|(_, kept)| kept.clone());
        Some(Branch {
            fork_revision: matches!(point, Point::After).then_some(self.group_revision()),
            files,
            pictures: self.pictures_folder()?,
            archive: self.archive()?.clone(),
            record,
        })
    }
}

pub(crate) struct StagedFork {
    record: Record,
    staging: tempfile::TempDir,
    archive: Archive,
}

impl StagedFork {
    pub(crate) fn publish(self) -> Result<Record, String> {
        History::new(self.archive.root().to_owned())
            .publish_fork(&self.record, self.staging.path())
            .map_err(|why| format!("Couldn’t save the new thread. {why}"))?;
        Ok(self.record)
    }
}

impl Branch {
    pub(crate) fn stage_project_fork(
        mut self,
        reviewed: Option<&Kept>,
        prepare: impl FnOnce(&mut Record),
    ) -> Result<StagedFork, String> {
        if self.files.as_ref().map(|(_, kept)| kept) != reviewed {
            return Err("The worktree checkpoint changed before the fork.".into());
        }
        if reviewed.is_some() {
            // A context-only fork changes folders. Never resume a provider in
            // the original checkout or advertise its files as the new thread's.
            self.record.workspace_choice = WorkspaceChoice::Project;
            self.record.starting_workspace = WorkspaceChoice::Project;
            self.record.began_with = None;
            self.record.fork = None;
            for source in self.record.sources.values_mut() {
                source.session = None;
                source.reached = None;
                source.kept = None;
                source.after = None;
                source.not_kept = None;
            }
        }
        prepare(&mut self.record);
        let staging = tempfile::tempdir_in(self.archive.root()).map_err(|e| e.to_string())?;
        save(
            &self.record,
            &self.pictures,
            staging.path(),
            &Stop::default(),
        )?;
        Ok(StagedFork {
            record: self.record,
            staging,
            archive: self.archive,
        })
    }

    /// Makes the copy and writes the thread down, so that reading the project lists
    /// it. It can take as long as a checkout. Run off the UI thread.
    pub fn make(self, engine: &Engine, stop: &Stop) -> Result<Record, String> {
        let archive = self.archive.clone();
        let project = self.record.project.clone();
        let revision = self
            .fork_revision
            .filter(|_| engine.thread_groups_enabled());
        let id = self.create(stop)?;
        let listing = archive.load(project, Some(id.clone())).recv_blocking();
        let record = listing
            .map_err(|_| "Globe storage stopped.")??
            .records
            .into_iter()
            .find(|record| record.id == id)
            .ok_or("Couldn’t read the new thread.")?;
        if let Some(before) = revision
            && let Some(parent) = record.parent().and_then(|p| engine.thread(&p.thread))
            && let Some(model) = parent.read_open(|t| t.default_model().clone())
        {
            let child = engine.adopt(record, model);
            child.inherit_fork_topic(before);
            return Ok(child.record());
        }
        Ok(record)
    }

    fn create(self, stop: &Stop) -> Result<String, String> {
        let Self {
            mut record,
            files,
            pictures,
            archive,
            ..
        } = self;
        let Some((old, kept)) = files else {
            save(&record, &pictures, archive.root(), stop)?;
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
            save(&record, &pictures, archive.root(), stop).inspect_err(|_| making.remove())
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

/// Copy each message attachment and the long pastes still named in the draft.
fn save(record: &Record, pictures: &Path, root: &Path, stop: &Stop) -> Result<(), String> {
    let history = History::new(root.to_owned());
    let folder = history.pictures_folder(record);
    let turns = record.session.turns().iter();
    let shown = turns.flat_map(|turn| turn.message_attachments());
    for picture in shown.chain(&record.draft_pictures) {
        let (Some(from), Some(to)) = (picture.path(pictures), picture.path(&folder)) else {
            continue;
        };
        if !to.exists() {
            if picture.document.is_some() {
                let data = picture
                    .document_bytes(pictures)
                    .map_err(|_| "An attached file is missing or changed.")?;
                saved_file::save_document(root, &folder, picture, &data)
                    .map_err(|_| "Couldn’t copy an attached file to the new thread.")?;
                continue;
            }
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
