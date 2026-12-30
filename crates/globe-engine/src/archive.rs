use crate::{
    accounts::Provider,
    branch,
    history::{History, Listing, Record, Visibility},
    roster::{self, Roster},
    store::{Opened, Row, Unopened},
    usage::{self, Entry, Ledger},
};
use async_channel::{Receiver, Sender, TryRecvError};
use globe_core::{
    runtime::Started,
    session::{Picture, Session},
    usage::Limits,
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    thread,
};

mod deletion;

type Reply<T> = Sender<Result<T, String>>;

pub type Saving = Receiver<Result<(), String>>;

enum Job {
    DeleteProject(deletion::Request, Sender<std::io::Result<()>>),
    /// With the thread to read the transcript of, if it is there.
    Load(PathBuf, Option<String>, Reply<Listing>),
    Opened(Opened),
    /// The events are the ones since the last save.
    Save(Box<Record>, Vec<Row>, Reply<()>),
    DiscardSideChat(Box<Record>, Reply<()>),
    DiscardOnSave(PathBuf, Picture),
    DeleteProvisional(PathBuf),
    Spent(Entry),
    Limits(Provider, Limits, bool),
    Usage(Reply<Ledger>),
}

#[derive(Clone)]
pub struct Archive {
    queue: Sender<Job>,
    retired: deletion::Deleted,
    root: PathBuf,
    pub(crate) tools: Option<PathBuf>,
    /// For a copy of a thread, which must write nothing.
    reads_only: bool,
    /// Without a registry the archive can still save drafts, but cannot launch agents.
    roster: Option<Roster>,
}

pub struct Worker {
    pub archive: Archive,
    /// The last Globe to use this folder ended without quitting.
    pub crashed: bool,
    handle: Option<thread::JoinHandle<()>>,
}

impl Worker {
    /// Takes charge of a data folder. Agents that a crash left running have ended
    /// when this returns, so that no thread can resume a session they still use.
    pub fn start(root: PathBuf) -> Self {
        let crashed = roster::end_leftovers(&root);
        let roster = Roster::open(&root)
            .inspect_err(|error| eprintln!("Couldn’t list agents in {}: {error}", root.display()))
            .ok();
        let deleted = deletion::Deleted::recover(&root);
        if deleted.ready() {
            branch::clear_unfinished(&root);
        }
        Self::open(root, crashed, roster, false, deleted)
    }

    /// Lists the threads of a data folder that another process is in charge of.
    /// It starts no agent, saves nothing and copies no old thread.
    pub fn read_only(root: PathBuf) -> Self {
        Self::open(root, false, None, true, Default::default())
    }

    fn open(
        root: PathBuf,
        crashed: bool,
        roster: Option<Roster>,
        reads_only: bool,
        retired: deletion::Deleted,
    ) -> Self {
        let mut deleted = retired.clone();
        let (tx, rx) = async_channel::unbounded();
        let history = History::new(root.clone());
        let folder = root.clone();
        let handle = thread::spawn(move || {
            let mut discarded = HashMap::<PathBuf, Vec<Picture>>::new();
            let delete = |file: &Path| {
                if let Err(error) = crate::saved_file::remove_attachment(&folder, file) {
                    eprintln!("Couldn’t delete attachment: {error}");
                }
            };
            loop {
                let job = match rx.try_recv() {
                    Ok(job) => job,
                    // Nothing waits, so there is time for older work.
                    Err(TryRecvError::Empty) if !reads_only && history.convert_one() => continue,
                    Err(_) => match rx.recv_blocking() {
                        Ok(job) => job,
                        Err(_) => break,
                    },
                };
                match job {
                    Job::DeleteProject(request, reply) => {
                        let _ = reply.try_send(deleted.commit(&folder, request));
                    }
                    Job::Save(record, _, reply) if deleted.refuses(&record) => {
                        let _ = reply.try_send(Err(
                            "This thread was deleted or could not be recovered.".into(),
                        ));
                    }
                    Job::Load(project, _, reply) if deleted.blocked(&project) => {
                        let _ = reply.try_send(Err("Project recovery is incomplete.".into()));
                    }
                    Job::Load(project, open, reply) => {
                        let mut listing = history.list(&project);
                        if let Ok(listing) = &mut listing
                            && let Some(record) = listing.records.iter_mut().find(|record| {
                                record.visibility == Visibility::Visible
                                    && Some(&record.id) == open.as_ref()
                            })
                        {
                            // Opening it on screen tries again, and says why not.
                            let _ = history.open(record);
                        }
                        let _ = reply.try_send(listing);
                    }
                    Job::Opened(opened) => history.opened(opened),
                    Job::Save(record, rows, reply) => {
                        let result = history.append(&record, &rows);
                        // A retry can put the picture back in the draft or queue.
                        if result.is_ok() && !discarded.is_empty() {
                            let folder = history.pictures_folder(&record);
                            for picture in discarded.remove(&folder).into_iter().flatten() {
                                if record.unused_attachment(&picture)
                                    && let Some(file) = picture.path(&folder)
                                {
                                    delete(&file);
                                }
                            }
                        }
                        let _ = reply.try_send(result);
                    }
                    Job::DiscardSideChat(record, reply) => {
                        let result = history
                            .discard_unused_side_chat(&record)
                            .map_err(|error| error.to_string());
                        let _ = reply.try_send(result);
                    }
                    Job::DiscardOnSave(folder, picture) => {
                        discarded.entry(folder).or_default().push(picture);
                    }
                    Job::DeleteProvisional(file) => delete(&file),
                    Job::Spent(entry) => {
                        if let Err(error) = usage::append(&folder, &entry) {
                            eprintln!("Couldn’t count a turn in {}: {error}", folder.display());
                        }
                    }
                    Job::Limits(provider, limits, full) => {
                        if let Err(error) = usage::limits::remember(&folder, provider, limits, full)
                        {
                            eprintln!("Couldn’t save {} usage limits. {error}", provider.name());
                        }
                    }
                    Job::Usage(reply) => {
                        let _ = reply.try_send(usage::read(&folder).map_err(|e| e.to_string()));
                    }
                }
            }
        });
        Self {
            archive: Archive {
                queue: tx,
                retired,
                root,
                tools: None,
                reads_only,
                roster,
            },
            crashed,
            handle: Some(handle),
        }
    }

    /// Only the owner of the host socket can start a usable stdio bridge.
    pub fn with_agent_tools(mut self, program: PathBuf) -> Self {
        if !self.archive.reads_only {
            self.archive.tools = Some(program);
        }
        self
    }

    pub fn finish(&mut self) {
        self.archive.queue.close();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        // Unwinding from a panic also comes through here, and that is a crash.
        if let Some(roster) = &self.archive.roster
            && !thread::panicking()
        {
            roster.close();
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.finish();
    }
}

impl Archive {
    pub(crate) fn deleted(&self, project: &Path, id: &str) -> bool {
        self.retired.contains(project, id)
    }

    /// Commit the prepared profile after earlier saves, while the host holds
    /// the profile lock. Include any unsaved threads that still have a writer.
    pub(crate) fn delete_project(
        &self,
        project: &Path,
        ids: Vec<String>,
        profile: tempfile::NamedTempFile,
    ) -> std::io::Result<()> {
        if self.reads_only {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        let request = deletion::Request {
            project: project.to_owned(),
            ids,
            profile,
        };
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.queue.try_send(Job::DeleteProject(request, tx));
        rx.recv_blocking()
            .map_err(|_| std::io::ErrorKind::NotConnected)?
    }

    /// The same folders, for a holder that saves and creates nothing. The
    /// engine is the only writer of saved threads.
    pub(crate) fn read_only(&self) -> Self {
        Self {
            reads_only: true,
            tools: None,
            roster: None,
            ..self.clone()
        }
    }

    /// Lists an agent that starts, until Globe quits.
    pub(crate) fn note_agent(&self) -> Result<Started, String> {
        self.roster.clone().map(Roster::note).ok_or_else(|| {
            format!(
                "Globe couldn’t create the agent registry in {}. Check the folder and restart Globe. Nothing was sent.",
                self.root.join("running").display()
            )
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn writable_root(&self) -> Option<&Path> {
        (!self.reads_only).then_some(&self.root)
    }

    pub fn worktree_root(&self, record: &Record) -> PathBuf {
        record
            .origin
            .as_ref()
            .and_then(|o| o.linked_root.clone())
            .or_else(|| record.delegation()?.shared_root.clone())
            .or_else(|| record.side_chat()?.shared_root.clone())
            .unwrap_or_else(|| self.root.join("worktrees").join(&record.id))
    }

    /// Lists a project's threads. The one that will be on screen can come with
    /// its transcript, so that the first frame shows it.
    pub fn load(
        &self,
        project: PathBuf,
        open: Option<String>,
    ) -> Receiver<Result<Listing, String>> {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.queue.try_send(Job::Load(project, open, tx));
        rx
    }

    /// Reads a listed thread's transcript, on the thread that calls it. The
    /// worker knows where it ends before anyone can save the thread again.
    pub fn open(&self, transcript: Unopened) -> Result<Session, String> {
        let (session, opened) = transcript.read()?;
        let _ = self.queue.try_send(Job::Opened(opened));
        Ok(session)
    }

    pub(crate) fn unopened(&self, record: &Record) -> Unopened {
        Unopened::of(&self.root, record)
    }

    /// What Globe keeps of the threads' copies, to go back to. Each has a folder there.
    pub(crate) fn kept_folder(&self) -> PathBuf {
        self.root.join("kept")
    }

    pub(crate) fn pictures_folder(&self, record: &Record) -> PathBuf {
        History::new(self.root.clone()).pictures_folder(record)
    }

    pub(crate) fn writable_pictures_folder(&self, record: &Record) -> Option<(PathBuf, PathBuf)> {
        (!self.reads_only && record.valid_id())
            .then(|| (self.root.clone(), self.pictures_folder(record)))
    }

    /// Keep the file until this thread's next successful save.
    pub(crate) fn discard_on_save(&self, record: &Record, picture: &Picture) -> bool {
        !self.reads_only
            && record.valid_id()
            && self
                .queue
                .try_send(Job::DiscardOnSave(
                    self.pictures_folder(record),
                    picture.clone(),
                ))
                .is_ok()
    }

    /// A refused upload never belonged to a saved draft or queue.
    pub(crate) fn delete_provisional(&self, file: PathBuf) {
        if !self.reads_only {
            let _ = self.queue.try_send(Job::DeleteProvisional(file));
        }
    }

    /// Counts what a turn used, for good. Nobody waits for it, and a disk that is
    /// full costs only the count.
    pub(crate) fn spent(&self, entry: Entry) {
        if !self.reads_only {
            let _ = self.queue.try_send(Job::Spent(entry));
        }
    }

    /// A full account check replaces earlier windows. Running turns can report just one.
    pub fn cache_limits(&self, provider: Provider, limits: Limits, full: bool) {
        if !self.reads_only {
            let _ = self.queue.try_send(Job::Limits(provider, limits, full));
        }
    }

    /// Reads what every turn has used.
    pub fn usage(&self) -> Receiver<Result<Ledger, String>> {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.queue.try_send(Job::Usage(tx));
        rx
    }

    /// Without every event since the last save, this writes the whole transcript.
    pub fn save(&self, record: &Record, rows: Vec<Row>) -> Receiver<Result<(), String>> {
        let (tx, rx) = async_channel::bounded(1);
        if !self.reads_only {
            let _ = self
                .queue
                .try_send(Job::Save(Box::new(record.clone()), rows, tx));
        }
        rx
    }

    pub(crate) fn discard_unused_side_chat(&self, record: Record) -> Result<(), String> {
        if self.reads_only {
            return Err("Only the host can discard a side chat.".into());
        }
        let (tx, rx) = async_channel::bounded(1);
        let _ = self
            .queue
            .try_send(Job::DiscardSideChat(Box::new(record), tx));
        rx.recv_blocking()
            .map_err(|_| "The archive closed before the side chat could be discarded.")?
    }
}

#[cfg(test)]
mod tests {
    use super::{History, Record, Visibility, Worker};
    use crate::{engine::space_id, saved_file};
    use std::{fs, io::Write, os::unix::fs::symlink, path::Path};

    fn profile(root: &Path) -> tempfile::NamedTempFile {
        let file = saved_file::prepare(root, |out| out.write_all(b"new profile")).unwrap();
        file.as_file().sync_all().unwrap();
        file
    }

    #[test]
    fn a_read_only_copy_cannot_register_an_agent_for_the_host() {
        let root = tempfile::tempdir().unwrap();
        let worker = Worker::start(root.path().to_owned());
        assert!(worker.archive.note_agent().is_ok());
        assert!(worker.archive.read_only().note_agent().is_err());
    }

    #[test]
    fn a_save_cannot_discard_another_projects_attachment_with_the_same_id() {
        let root = tempfile::tempdir().unwrap();
        let worker = Worker::start(root.path().to_owned());
        let archive = &worker.archive;
        let a = Record::new("/a".into());
        let mut b = Record::new("/b".into());
        b.id.clone_from(&a.id);
        let picture = super::Picture {
            file: "example.png".into(),
            width: 1,
            height: 1,
            document: None,
        };
        let [first, other] = [&a, &b].map(|record| {
            let folder = archive.pictures_folder(record);
            fs::create_dir_all(&folder).unwrap();
            let path = picture.path(&folder).unwrap();
            fs::write(&path, b"image").unwrap();
            path
        });
        assert!(!archive.read_only().discard_on_save(&b, &picture));
        assert!(archive.discard_on_save(&a, &picture));
        archive.save(&b, vec![]).recv_blocking().unwrap().unwrap();
        assert!(first.exists() && other.exists());
        archive.save(&a, vec![]).recv_blocking().unwrap().unwrap();
        assert!(!first.exists());
        assert_eq!(fs::read(other).unwrap(), b"image");
    }

    #[test]
    fn delete_project_drains_saves_and_only_removes_the_selected_history() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("profile");
        let project = dir.path().join("project");
        let worker = Worker::start(root.clone());
        let archive = &worker.archive;
        let visible = Record::new(project.clone());
        let pending = Record::new(project.clone());
        let mut archived = Record::new(project.clone());
        archived.visibility = Visibility::Archived;
        let mut other = Record::new(dir.path().join("other"));
        // A legacy import can use the same id in a different project.
        other.id = archived.id.clone();
        let worktree = archive.worktree_root(&archived);
        for checkout in [&project, &worktree] {
            fs::create_dir_all(checkout).unwrap();
            fs::write(checkout.join("unsaved"), "keep").unwrap();
        }
        let old = Record::new(project.clone());
        let v1 = root.join("threads/v1").join(space_id(&project));
        fs::create_dir_all(&v1).unwrap();
        let mut legacy = serde_json::to_value(&old).unwrap();
        legacy["session"] = serde_json::to_value(&old.session).unwrap();
        fs::write(v1.join(format!("{}.json", old.id)), legacy.to_string()).unwrap();
        for record in [&archived, &other, &visible] {
            drop(archive.save(record, vec![]));
        }
        let reviewed = vec![pending.id.clone(), visible.id.clone(), archived.id.clone()];
        assert!(
            archive
                .delete_project(&project, reviewed.clone(), profile(&root))
                .is_err()
        );
        assert!(!root.join("spaces.json").exists());
        assert!(!archive.deleted(&visible.project, &visible.id));
        let mut all = reviewed;
        all.push(old.id.clone());
        archive
            .delete_project(&project, all, profile(&root))
            .unwrap();
        assert_eq!(fs::read(root.join("spaces.json")).unwrap(), b"new profile");
        assert!(
            archive
                .save(&archived, vec![])
                .recv_blocking()
                .unwrap()
                .is_err()
        );
        drop(worker);
        let restarted = Worker::start(root.clone());
        for record in [&old, &pending, &visible, &archived] {
            assert!(restarted.archive.deleted(&record.project, &record.id));
            assert!(
                restarted
                    .archive
                    .save(record, vec![])
                    .recv_blocking()
                    .unwrap()
                    .is_err()
            );
        }
        assert!(!restarted.archive.deleted(&other.project, &other.id));
        restarted
            .archive
            .save(&other, vec![])
            .recv_blocking()
            .unwrap()
            .unwrap();
        let history = History::new(root);
        assert!(history.load(&project).unwrap().is_empty());
        assert_eq!(history.load(&other.project).unwrap()[0].id, other.id);
        for checkout in [&project, &worktree] {
            assert_eq!(fs::read(checkout.join("unsaved")).unwrap(), b"keep");
        }
        let fresh = Record::new(project.clone());
        restarted
            .archive
            .save(&fresh, vec![])
            .recv_blocking()
            .unwrap()
            .unwrap();
        assert_eq!(history.load(&project).unwrap()[0].id, fresh.id);
    }

    #[test]
    fn delete_project_rolls_back_when_the_profile_cannot_be_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let worker = Worker::start(root.to_owned());
        let record = Record::new("/project".into());
        let archive = &worker.archive;
        drop(archive.save(&record, vec![]));
        let path = root.join("spaces.json");
        let making = root.join("making").join(format!("{}.json", record.id));
        fs::create_dir(root.join("making")).unwrap();
        fs::write(&making, b"pending").unwrap();
        let delete =
            || archive.delete_project(&record.project, vec![record.id.clone()], profile(root));
        assert!(delete().is_err());
        assert!(!path.exists());
        fs::remove_file(making).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(delete().is_err());
        assert!(!archive.deleted(&record.project, &record.id));
        assert!(path.is_dir());
        let history = History::new(root.to_owned());
        assert_eq!(history.load(&record.project).unwrap()[0].id, record.id);
        archive
            .save(&record, vec![])
            .recv_blocking()
            .unwrap()
            .unwrap();
        drop(worker);
        let restarted = Worker::start(root.to_owned());
        assert!(!restarted.archive.deleted(&record.project, &record.id));
        assert_eq!(history.load(&record.project).unwrap()[0].id, record.id);
        fs::remove_dir(&path).unwrap();
        restarted
            .archive
            .delete_project(&record.project, vec![record.id.clone()], profile(root))
            .unwrap();
        assert!(history.load(&record.project).unwrap().is_empty());
    }

    #[test]
    fn delete_project_restart_recovers_both_sides_of_the_profile_rename() {
        for committed in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let record = Record::new("/project".into());
            let key = space_id(&record.project);
            let history = History::new(root.to_owned());
            history.save(&record).unwrap();
            let path = root.join("spaces.json");
            fs::write(&path, b"old profile").unwrap();
            let stage = root.join(format!(".deleting-project-{key}"));
            fs::create_dir(&stage).unwrap();
            let candidate = stage.join("spaces.json");
            profile(root).persist(&candidate).unwrap();
            fs::rename(root.join("threads/v2").join(key), stage.join("v2")).unwrap();
            fs::write(
                stage.join("ids.json"),
                serde_json::to_vec(&[&record.id]).unwrap(),
            )
            .unwrap();
            if committed {
                fs::rename(candidate, &path).unwrap();
            }
            drop(Worker::read_only(root.to_owned()));
            assert!(stage.exists());
            for _ in 0..2 {
                let worker = Worker::start(root.to_owned());
                assert_eq!(
                    worker.archive.deleted(&record.project, &record.id),
                    committed
                );
                let saved = history.load(&record.project).unwrap();
                if committed {
                    assert_eq!(fs::read(&path).unwrap(), b"new profile");
                    assert!(saved.is_empty());
                } else {
                    assert_eq!(fs::read(&path).unwrap(), b"old profile");
                    assert_eq!(saved[0].id, record.id);
                }
                assert!(!stage.exists());
            }
        }
    }

    #[test]
    fn delete_project_rejects_linked_history_and_invalid_ids() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("profile");
        let worker = Worker::start(root.clone());
        let project = dir.path().join("checkout");
        let record = Record::new(project.clone());
        let file = project
            .join(space_id(&project))
            .join(&record.id)
            .join("unsaved");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, b"keep").unwrap();
        let path = root.join("spaces.json");
        fs::write(&path, b"old profile").unwrap();
        let delete = |ids| worker.archive.delete_project(&project, ids, profile(&root));
        assert!(delete(vec!["../checkout".into()]).is_err());
        assert!(
            worker
                .archive
                .read_only()
                .delete_project(&project, vec![], profile(&root))
                .is_err()
        );
        fs::create_dir(root.join("threads")).unwrap();
        symlink(&project, root.join("threads/v2")).unwrap();
        assert!(delete(vec![record.id]).is_err());
        drop(worker);
        let unexpected = root.join(format!(".deleting-project-{}", space_id(&project)));
        fs::create_dir(&unexpected).unwrap();
        fs::write(unexpected.join("unrelated"), b"keep").unwrap();
        drop(Worker::start(root.clone()));
        assert_eq!(fs::read(unexpected.join("unrelated")).unwrap(), b"keep");
        assert_eq!(fs::read(file).unwrap(), b"keep");
        assert_eq!(fs::read(path).unwrap(), b"old profile");
    }

    #[test]
    fn reopening_a_project_and_quitting_both_drain_pending_saves() {
        let root = tempfile::tempdir().unwrap();
        let mut worker = Worker::start(root.path().to_owned());
        let mut record = Record::new("/a".into());
        drop(worker.archive.save(&record, Vec::new()));
        record.title = "Renamed".into();
        drop(worker.archive.save(&record, Vec::new()));
        let reply = worker.archive.load(record.project.clone(), None);
        let records = reply.recv_blocking().unwrap().unwrap().records;
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].title, record.title);

        record.settled = true;
        drop(worker.archive.save(&record, Vec::new()));
        worker.finish();
        let reopened = History::new(root.path().to_owned());
        let records = reopened.load(&record.project).unwrap();
        assert_eq!(records.len(), 1);
        assert!(records[0].settled);
    }
}
