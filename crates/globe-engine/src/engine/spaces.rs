//! The desktop owns the settings format. Only the engine that owns the
//! profile can replace it and announce the corresponding projects.
mod deletion;
use super::cli::{environment, project_delete::Deletion, project_update};
use super::{Engine, Space, cli::project_create::Registration, lock, serve::Port, window::Conn};
use crate::{archive::Archive, saved_file};
use rustix::fs::{Mode, OFlags, fsync, open};
use std::{
    fs,
    io::{self, Write},
    os::unix::fs::MetadataExt,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(super) enum Review {
    Add(Registration),
    Delete(Deletion),
    Workspace(environment::Workspace),
    Update(project_update::Edit),
}

#[derive(Default)]
pub(super) struct Saves {
    pub(super) deletion: Mutex<Option<super::cli::project_delete::Pending>>,
    pub(super) workspace: Mutex<Option<environment::Pending>>,
    pub(super) project_update: Mutex<Option<project_update::Pending>>,
    membership: std::sync::RwLock<()>,
    next: AtomicU64,
    writing: Mutex<u64>,
}

impl Saves {
    pub(super) fn joining(&self) -> impl Drop + '_ {
        self.membership
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn stable(&self) -> impl Drop + '_ {
        lock(&self.writing)
    }

    pub(super) fn finish(&self) {
        drop(self.stable());
    }
}

/// A place in the desktop's save order. Dropping it skips this snapshot.
pub struct SpacesSave {
    engine: Engine,
    number: u64,
    conn: Option<Arc<Conn>>,
}

impl Engine {
    /// Reserve before queueing the snapshot. Serialization can finish out of order.
    pub fn prepare_spaces_save(&self) -> SpacesSave {
        SpacesSave {
            engine: self.clone(),
            number: self.0.profile_saves.next.fetch_add(1, Ordering::Relaxed) + 1,
            conn: self.conn(),
        }
    }
}

impl SpacesSave {
    /// A window can queue a save as soon as the host accepts its link.
    pub fn available(&self) -> bool {
        let engine = &self.engine;
        if lock(&engine.0.lists).closed {
            return false;
        }
        match &engine.0.linked {
            Some(link) => self.conn.as_ref().is_some_and(|conn| link.current(conn)),
            None => engine
                .0
                .archive
                .as_ref()
                .and_then(Archive::writable_root)
                .is_some(),
        }
    }

    /// Waits for the host to save the private snapshot and publish its spaces.
    /// Run on the desktop's background saver.
    pub fn commit(
        self,
        bytes: Vec<u8>,
        spaces: Vec<Space>,
        registration: Option<&Registration>,
    ) -> io::Result<()> {
        self.commit_for(
            None,
            bytes,
            spaces,
            registration.cloned().map(Review::Add).as_ref(),
        )
    }

    pub fn commit_deletion(
        self,
        bytes: Vec<u8>,
        spaces: Vec<Space>,
        request: &Deletion,
    ) -> io::Result<()> {
        self.commit_for(None, bytes, spaces, Some(&Review::Delete(request.clone())))
    }

    pub fn commit_project_update(
        self,
        bytes: Vec<u8>,
        spaces: Vec<Space>,
        request: &project_update::Edit,
    ) -> io::Result<()> {
        self.commit_for(None, bytes, spaces, Some(&Review::Update(request.clone())))
    }

    pub fn commit_workspace(
        self,
        bytes: Vec<u8>,
        spaces: Vec<Space>,
        request: &environment::Workspace,
    ) -> io::Result<()> {
        self.commit_for(
            None,
            bytes,
            spaces,
            Some(&Review::Workspace(request.clone())),
        )
    }

    pub(super) fn commit_for(
        self,
        window: Option<&Arc<Port>>,
        bytes: Vec<u8>,
        spaces: Vec<Space>,
        registration: Option<&Review>,
    ) -> io::Result<()> {
        let engine = &self.engine;
        let mut writing = lock(&engine.0.profile_saves.writing);
        if !self.available() || window.is_some_and(|port| !port.connected()) {
            return Err(io::ErrorKind::NotConnected.into());
        }
        if self.number <= *writing {
            return Err(io::Error::other("A newer Globe profile save already ran."));
        }
        *writing = self.number;
        // Match the host's startup reader. The link has room for base64 and the spaces.
        if bytes.len() > 16 << 20 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "The Globe profile is too large.",
            ));
        }
        if let Some(link) = &engine.0.linked {
            let conn = self.conn.as_ref().ok_or(io::ErrorKind::NotConnected)?;
            return link.save_spaces(engine, conn, &bytes, spaces, registration);
        }
        engine.write_spaces(window, &bytes, spaces, registration)
    }
}

impl Engine {
    fn write_spaces(
        &self,
        window: Option<&Arc<Port>>,
        bytes: &[u8],
        spaces: Vec<Space>,
        registration: Option<&Review>,
    ) -> io::Result<()> {
        let root = self
            .0
            .archive
            .as_ref()
            .and_then(Archive::writable_root)
            .ok_or(io::ErrorKind::PermissionDenied)?;
        let path = root.join("spaces.json");
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let directory = fs::File::from(open(root, flags, Mode::empty())?);
        let before = directory.metadata()?;
        let uid = rustix::process::geteuid().as_raw();
        if before.uid() != uid {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let temp = saved_file::prepare(root, |out| out.write_all(bytes))?;
        fsync(temp.as_file())?;
        let now = fs::symlink_metadata(root)?;
        if (before.dev(), before.ino()) != (now.dev(), now.ino()) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        match fs::symlink_metadata(&path) {
            // Older Globe versions wrote 0644. Replacement makes those files private too.
            Ok(meta)
                if meta.is_file()
                    && meta.nlink() == 1
                    && meta.uid() == uid
                    && meta.mode() & 0o400 != 0
                    && meta.mode() & 0o022 == 0 => {}
            Ok(_) => return Err(io::ErrorKind::PermissionDenied.into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        // No new thread may enter between the final inventory and publication.
        let membership = matches!(registration, Some(Review::Delete(_)))
            .then(|| {
                self.0
                    .profile_saves
                    .membership
                    .try_write()
                    .map_err(|_| io::Error::other("A thread is being added. Try again."))
            })
            .transpose()?;
        let replace = || {
            let owner = lock(&self.0.served);
            let current = match (window, owner.as_ref()) {
                (None, None) => true,
                (Some(request), Some(now)) => Arc::ptr_eq(request, now) && now.connected(),
                _ => false,
            };
            if !current || lock(&self.0.lists).closed {
                return Err(io::ErrorKind::NotConnected.into());
            }
            if let Some(Review::Delete(request)) = registration {
                request.candidate(&self.spaces(), &spaces, bytes)?;
                self.remove_reviewed(request, temp)?;
            } else {
                temp.persist(path)?;
            }
            Ok(owner)
        };
        let owner = match registration {
            Some(Review::Add(request)) => {
                request.candidate(&spaces).map_err(io::Error::other)?;
                request.commit_if_current(self, replace)?
            }
            Some(Review::Delete(request)) => request.commit_if_current(self, replace)?,
            Some(Review::Update(request)) => {
                request.commit_if_current(self, &spaces, bytes, replace)?
            }
            Some(Review::Workspace(request)) => {
                request.commit_if_current(self, root, bytes, replace)?
            }
            None => replace()?,
        };
        if !matches!(registration, Some(Review::Delete(_))) {
            fsync(directory).map_err(|error| {
                io::Error::other(format!(
                    "Globe replaced the profile but could not confirm it on disk. {error}"
                ))
            })?;
        }
        if window.is_some() {
            self.publish_spaces(spaces.clone());
            drop(membership);
            drop(owner);
            self.load_spaces(spaces);
        } else {
            self.publish_spaces(spaces);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        archive::Worker,
        engine::{Engine, ListChange, Space},
    };
    use std::{
        fs, io,
        os::unix::{
            fs::{MetadataExt, PermissionsExt, symlink},
            net::UnixStream,
        },
        path::Path,
        thread,
    };

    fn project(root: &Path) -> Space {
        Space {
            root: root.to_owned(),
            name: "Project".into(),
            symbol: "P".into(),
            colors: (0, 0),
            model: Default::default(),
            instructions: None,
        }
    }

    #[test]
    fn an_older_save_cannot_replace_a_newer_profile_or_announce_its_projects() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let data = dir.path().join("profile");
        let engine = Engine::new(Some(Worker::start(data.clone())));
        let changes = engine.watch_threads().changes;
        let older = engine.prepare_spaces_save();
        let space = project(dir.path());
        let bytes = serde_json::to_vec_pretty(&serde_json::json!({
            "projects": [{"root": space.root}], "custom": true
        }))?;
        engine
            .prepare_spaces_save()
            .commit(bytes.clone(), vec![space.clone()], None)?;
        assert!(older.commit(b"{}".to_vec(), vec![], None).is_err());
        let file = data.join("spaces.json");
        assert_eq!(fs::read(&file)?, bytes);
        assert_eq!(fs::metadata(file)?.mode() & 0o777, 0o600);
        assert_eq!(engine.spaces(), std::slice::from_ref(&space));
        assert_eq!(changes.try_recv(), Ok(ListChange::Space(space)));
        assert!(changes.is_empty());
        let last = engine.prepare_spaces_save();
        engine.shutdown();
        assert!(!last.available());
        assert!(last.commit(b"{}".to_vec(), vec![], None).is_err());
        assert_eq!(fs::read(data.join("spaces.json"))?, bytes);
        Ok(())
    }

    #[test]
    fn a_profile_with_another_link_stays_intact_and_can_be_saved_after_repair() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let data = dir.path().join("profile");
        let engine = Engine::new(Some(Worker::start(data.clone())));
        let file = data.join("spaces.json");
        fs::write(&file, b"original")?;
        let other = data.join("second");
        fs::hard_link(&file, &other)?;
        let changes = engine.watch_threads().changes;
        let save = || {
            engine
                .prepare_spaces_save()
                .commit(b"{}".to_vec(), vec![project(dir.path())], None)
        };
        assert!(save().is_err());
        assert_eq!(fs::read(&file)?, b"original");
        assert!(changes.is_empty());
        assert!(engine.spaces().is_empty());
        fs::remove_file(other)?;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644))?;
        save()?;
        assert_eq!(fs::metadata(&file)?.mode() & 0o777, 0o600);
        assert_eq!(fs::read(file)?, b"{}");
        assert_eq!(engine.spaces(), [project(dir.path())]);
        engine.shutdown();
        Ok(())
    }

    #[test]
    fn the_host_saves_for_its_window_and_a_refusal_changes_neither_list() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let data = dir.path().join("host");
        let other = dir.path().join("desktop");
        let worker = Worker::start(data.clone());
        let archive = worker.archive.clone();
        let host = Engine::start(Some(worker), Some(archive), None);
        let window = Engine::linked(Some(Worker::read_only(other.clone())));
        let offline = window.prepare_spaces_save();
        assert!(!offline.available());
        let (near, far) = UnixStream::pair()?;
        let owner = host.clone();
        let serving = thread::spawn(move || owner.serve(far, "test"));
        window.connect(near, "test").unwrap();
        assert!(offline.commit(b"{}".to_vec(), vec![], None).is_err());
        let space = project(dir.path());
        let save = window.prepare_spaces_save();
        assert!(save.available());
        let bytes = serde_json::to_vec_pretty(&serde_json::json!({
            "projects": [{"root": space.root}], "private": "unchanged"
        }))?;
        save.commit(bytes.clone(), vec![space.clone()], None)?;
        let file = data.join("spaces.json");
        assert_eq!(fs::read(&file)?, bytes);
        assert!(!other.join("spaces.json").exists());
        assert_eq!(host.spaces(), std::slice::from_ref(&space));
        assert_eq!(window.spaces(), std::slice::from_ref(&space));

        let saved = data.join("previous");
        fs::rename(&file, &saved)?;
        symlink(&saved, &file)?;
        let changes = host.watch_threads().changes;
        assert!(
            window
                .prepare_spaces_save()
                .commit(b"{}".to_vec(), vec![], None)
                .is_err()
        );
        assert!(file.is_symlink());
        assert_eq!(fs::read(&saved)?, bytes);
        assert!(changes.is_empty());
        assert_eq!(host.spaces(), std::slice::from_ref(&space));
        assert_eq!(window.spaces(), [space]);
        window.shutdown();
        serving.join().unwrap().unwrap();
        host.shutdown();
        Ok(())
    }
}
