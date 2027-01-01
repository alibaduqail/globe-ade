use super::{
    DesktopAction, InteractionMode, Permissions, Reply, ThreadHandle, desktop, devices::Owner,
    independent, projects,
};
use crate::{
    engine::{Engine, Space, serve},
    thread::Thread,
};
use globe_core::{
    policy::{self, Capability},
    readable::visible,
    workspace_files::open_physical_root,
};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{Error as _, IntoDeserializer as _},
};
use std::{
    io,
    os::unix::{fs::MetadataExt, net::UnixStream},
    path::{Path, PathBuf},
    time::Duration,
};

const MISSING: &str = "Choose an existing local folder by its absolute path.";
const CHANGED: &str =
    "The project folder changed during review. Check the folder before trying again.";
const INACTIVE: &str =
    "Project registration requires a live, full-access local chat outside plan mode.";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectCreate {
    #[serde(
        default,
        deserialize_with = "local",
        skip_serializing_if = "Option::is_none"
    )]
    environment_id: Option<projects::Environment>,
    title: String,
    workspace_root: PathBuf,
    #[serde(default, deserialize_with = "existing_only")]
    create_workspace_root_if_missing: bool,
    #[serde(default)]
    default_model_selection: (),
}

pub(super) fn local<'de, D: Deserializer<'de>>(
    de: D,
) -> Result<Option<projects::Environment>, D::Error> {
    let id = String::deserialize(de)?;
    projects::Environment::deserialize(id.into_deserializer()).map(Some)
}

fn existing_only<'de, D: Deserializer<'de>>(de: D) -> Result<bool, D::Error> {
    if bool::deserialize(de)? {
        return Err(D::Error::custom(MISSING));
    }
    Ok(false)
}

fn single_line(text: &str) -> bool {
    !text.chars().any(char::is_control) && visible(text) == text
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Folder {
    root: PathBuf,
    identity: (u64, u64),
}

impl Folder {
    pub(super) fn resolve(path: &Path) -> Result<Self, String> {
        if !path.is_absolute() || !path.to_str().is_some_and(single_line) {
            return Err(MISSING.into());
        }
        let root = path.canonicalize().map_err(|_| MISSING)?;
        if !root.to_str().is_some_and(single_line) {
            return Err(MISSING.into());
        }
        let meta = open_physical_root(&root)
            .and_then(|dir| dir.metadata())
            .map_err(|_| MISSING)?;
        Ok(Self {
            root,
            identity: (meta.dev(), meta.ino()),
        })
    }

    fn matches(&self, path: &Path) -> bool {
        path == self.root
            || path
                .metadata()
                .is_ok_and(|meta| (meta.dev(), meta.ino()) == self.identity)
    }

    fn available<'a>(&self, projects: impl IntoIterator<Item = &'a Path>) -> Result<(), String> {
        if projects.into_iter().any(|path| self.matches(path)) {
            return Err(
                "This folder already belongs to a project. Reopen it in Globe if it was removed."
                    .into(),
            );
        }
        Ok(())
    }

    pub(super) fn recheck(&self, requested: &Path) -> Result<(), String> {
        if Self::resolve(requested).as_ref() != Ok(self) {
            return Err(CHANGED.into());
        }
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Registration {
    owner: Owner,
    source: Folder,
    pub caller_name: String,
    pub title: String,
    pub requested: PathBuf,
    target: Folder,
}

pub(super) fn owner(parent: &ThreadHandle, thread: &Thread) -> Result<Owner, String> {
    let policy = policy::current();
    policy.require(Capability::Desktop)?;
    let full = (Permissions::Bypass, InteractionMode::Default);
    let record = thread.record();
    if (record.permissions, record.interaction) != full
        || thread.agent_modes() != Some(full)
        || !independent::can_launch(thread)
        || record.origin.is_some()
        || thread.held()
        || thread.stopping()
    {
        return Err(INACTIVE.into());
    }
    policy.check_mode(record.permissions)?;
    parent
        .engine
        .catalog()
        .check_policy(thread.active_choice())?;
    Owner::current(thread).ok_or_else(|| INACTIVE.into())
}

pub(super) fn caller(parent: &ThreadHandle) -> Result<Owner, String> {
    parent.read_open(|t| owner(parent, t)).ok_or(INACTIVE)?
}

impl Registration {
    pub fn caller_root(&self) -> &Path {
        &self.source.root
    }

    pub fn root(&self) -> &Path {
        &self.target.root
    }

    pub fn current(&self, thread: &ThreadHandle) -> bool {
        caller(thread).as_ref() == Ok(&self.owner)
    }

    /// Keep the requesting turn stable until the host replaces the file.
    pub(in crate::engine) fn commit_if_current<T>(
        &self,
        engine: &Engine,
        commit: impl FnOnce() -> io::Result<T>,
    ) -> io::Result<T> {
        let inactive = || io::Error::other(INACTIVE);
        let parent = engine.thread(&self.owner.thread).ok_or_else(inactive)?;
        parent
            .read_open(|thread| {
                if owner(&parent, thread).as_ref() != Ok(&self.owner)
                    || !engine.service_ready(&self.owner.project)
                {
                    return Err(inactive());
                }
                commit()
            })
            .ok_or_else(inactive)?
    }

    pub fn recheck(&self) -> Result<(), String> {
        self.source.recheck(self.caller_root())?;
        self.target.recheck(&self.requested)
    }

    pub fn available<'a>(
        &self,
        projects: impl IntoIterator<Item = &'a Path>,
    ) -> Result<(), String> {
        self.target.available(projects)
    }

    pub(in crate::engine) fn candidate<'a>(
        &self,
        spaces: &'a [Space],
    ) -> Result<&'a Space, String> {
        let mut matching = spaces.iter().filter(|s| self.target.matches(&s.root));
        let project = matching
            .next()
            .filter(|s| s.root == self.root() && s.name == self.title && matching.next().is_none())
            .ok_or("Globe could not confirm the saved project. Check the project list.")?;
        self.recheck()?;
        Ok(project)
    }

    fn confirmed(&self, answer: Reply, spaces: &[Space]) -> Result<Reply, String> {
        let reviewed = serde_json::to_value(self).map_err(|e| e.to_string())?;
        if !matches!(answer, Reply::Tool(value) if value == reviewed) {
            return Err("The reviewed project registration was not confirmed.".into());
        }
        Ok(projects::detail(self.candidate(spaces)?))
    }
}

impl ProjectCreate {
    pub fn prepare(self, parent: &ThreadHandle) -> Result<Registration, String> {
        let owner = caller(parent)?;
        let spaces = parent.engine.spaces();
        let source = spaces
            .iter()
            .find(|s| s.id() == owner.project)
            .ok_or(INACTIVE)?;
        let title = self.title.trim();
        if title.is_empty() || self.title.chars().count() > 120 || !single_line(&self.title) {
            return Err("Use a single-line project title of 1 to 120 characters.".into());
        }
        let caller_folder = Folder::resolve(&source.root)?;
        if caller_folder.root != source.root {
            return Err(INACTIVE.into());
        }
        let target = Folder::resolve(&self.workspace_root)?;
        target.available(spaces.iter().map(|s| s.root.as_path()))?;
        Ok(Registration {
            owner,
            source: caller_folder,
            caller_name: source.name.clone(),
            title: title.into(),
            requested: self.workspace_root,
            target,
        })
    }

    pub(super) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
        peer: Option<&UnixStream>,
    ) -> Result<Reply, String> {
        let active = || -> Result<(), String> {
            if !peer.is_some_and(serve::there) || !parent.engine.service_ready(&parent.slot.space) {
                return Err(INACTIVE.into());
            }
            independent::actor(parent, key)
        };
        active()?;
        let request = self.prepare(parent)?;
        let answer = desktop::private(
            parent,
            key,
            peer,
            DesktopAction::ProjectCreate(Box::new(request.clone())),
            Duration::from_secs(300),
        )?;
        active()?;
        if !request.current(parent) {
            return Err(INACTIVE.into());
        }
        request.confirmed(answer, &parent.engine.spaces())
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::{
        archive::Worker,
        engine::{ListChange, space_id},
    };
    use crate::{history::Record, thread::Action};
    use async_io::{Timer, block_on};
    use futures_lite::FutureExt;
    use serde_json::json;
    use std::{fs, os::unix::fs::symlink, thread};

    fn review(source: &Path, target: &Path) -> (Registration, Space) {
        let source = Folder::resolve(source).unwrap();
        let request = Registration {
            owner: Owner {
                project: space_id(&source.root),
                thread: "chat".into(),
                agent: 1,
                turn: 2,
            },
            source,
            caller_name: "Source".into(),
            title: "Reviewed".into(),
            requested: target.to_owned(),
            target: Folder::resolve(target).unwrap(),
        };
        let saved = Space {
            root: target.canonicalize().unwrap(),
            name: "Reviewed".into(),
            symbol: String::new(),
            colors: (0, 0),
            model: Default::default(),
            instructions: None,
        };
        (request, saved)
    }

    #[test]
    fn registration_requires_the_exact_review_and_a_matching_host_project() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        fs::create_dir(&target).unwrap();
        let (request, saved) = review(dir.path(), &target);
        let projects = std::slice::from_ref(&saved);
        let approved = || Reply::Tool(serde_json::to_value(&request).unwrap());
        assert!(request.confirmed(approved(), &[]).is_err());
        assert!(
            request
                .confirmed(Reply::Tool(json!({"approved":true})), projects)
                .is_err()
        );
        let mut other = saved.clone();
        other.name = "Other".into();
        assert!(request.confirmed(approved(), &[other]).is_err());
        let Reply::Tool(created) = request.confirmed(approved(), projects).unwrap() else {
            panic!("Expected a saved project")
        };
        assert_eq!(created["id"], saved.id());
        assert_eq!(created["title"], "Reviewed");
        assert_eq!(created["workspaceRoot"], json!(saved.root));
    }

    pub(in crate::engine::cli::tools) fn live_caller(host: &Engine, root: &Path) -> ThreadHandle {
        let program = root.join("provider");
        globe_testing::script(
            &program,
            r#"#!/bin/sh
IFS= read -r line
printf '%s\n' '{"type":"system","subtype":"init","session_id":"test","model":"fixture","cwd":"/"}'
cat >/dev/null
"#,
        );
        let mut record = Record::new(root.into());
        record.permissions = Permissions::Bypass;
        let handle = host.adopt(record, Default::default());
        handle.use_program(program);
        let watch = handle.watch(None).unwrap();
        handle
            .desk(Action::Submit("Register the folder".into()))
            .unwrap();
        block_on(
            async {
                // The turn can be live before the provider opens its script.
                // Renaming its source folder then would stop the caller itself.
                while caller(&handle).is_err()
                    || !handle.read(|thread| thread.record().session.info().is_some())
                {
                    watch.pushes.recv().await.unwrap();
                }
            }
            .or(async {
                Timer::after(Duration::from_secs(10)).await;
                panic!("Provider not ready: {:?}", handle.state());
            }),
        );
        handle
    }

    #[test]
    fn registration_rechecks_the_live_caller_and_folders_before_local_and_linked_saves()
    -> io::Result<()> {
        for linked in [false, true] {
            let dir = tempfile::tempdir()?;
            let source = dir.path().join("source");
            let target = dir.path().join("target");
            let moved = dir.path().join("moved");
            fs::create_dir(&source)?;
            fs::create_dir(&target)?;
            let (mut request, project) = review(&source, &target);
            let source_project = Space {
                root: source.canonicalize()?,
                name: "Source".into(),
                ..project.clone()
            };
            let data = dir.path().join("profile");
            let worker = Worker::start(data.clone());
            let archive = worker.archive.clone();
            let host = Engine::start(Some(worker), Some(archive), None);
            let (window, serving) = if linked {
                let (near, far) = UnixStream::pair()?;
                let owner = host.clone();
                let serving = thread::spawn(move || owner.serve(far, "test"));
                let window = Engine::linked(None);
                window.connect(near, "test").unwrap();
                (window, Some(serving))
            } else {
                (host.clone(), None)
            };
            let file = data.join("spaces.json");
            let original = vec![source_project.clone()];
            let before = serde_json::to_vec(&json!({"projects": original}))?;
            window
                .prepare_spaces_save()
                .commit(before.clone(), original.clone(), None)?;
            host.loaded(&source_project.root);
            let parent = live_caller(&host, &source_project.root);
            request.owner = caller(&parent).unwrap();
            let changes = host.watch_threads().changes;
            let candidate = vec![source_project, project];
            let save = |spaces: &[Space]| {
                let bytes = serde_json::to_vec(&json!({"projects": spaces}))?;
                window
                    .prepare_spaces_save()
                    .commit(bytes, spaces.to_vec(), Some(&request))
            };
            let mut renamed = candidate.clone();
            renamed[1].name = "Unreviewed".into();
            assert!(save(&renamed).is_err());
            for folder in [&source, &target] {
                request.recheck().unwrap();
                fs::rename(folder, &moved)?;
                fs::create_dir(folder)?;
                assert!(save(&candidate).is_err(), "{folder:?}, linked={linked}");
                assert_eq!(fs::read(&file)?, before);
                assert_eq!(host.spaces(), original);
                assert_eq!(window.spaces(), original);
                assert!(
                    !std::iter::from_fn(|| changes.try_recv().ok())
                        .any(|item| matches!(item, ListChange::Space(_)))
                );
                fs::remove_dir(folder)?;
                fs::rename(&moved, folder)?;
            }
            parent.desk_with(|t| t.record_mut().interaction = InteractionMode::Plan);
            assert!(!request.current(&parent));
            assert!(save(&candidate).is_err(), "revoked caller, linked={linked}");
            assert_eq!(fs::read(&file)?, before);
            assert_eq!(host.spaces(), original);
            assert_eq!(window.spaces(), original);
            parent.desk_with(|t| t.record_mut().interaction = InteractionMode::Default);
            assert!(request.current(&parent));
            save(&candidate)?;
            assert_eq!(host.spaces(), candidate);
            assert_eq!(window.spaces(), candidate);
            if let Some(serving) = serving {
                window.shutdown();
                serving.join().unwrap().unwrap();
            }
            host.shutdown();
        }
        Ok(())
    }

    #[test]
    fn registration_requires_an_existing_directory_and_rechecks_its_identity() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        let alias = dir.path().join("alias");
        assert!(Folder::resolve(&root).is_err());
        assert!(!root.exists());
        assert!(Folder::resolve(Path::new("relative")).is_err());
        assert!(
            Folder::resolve(tempfile::NamedTempFile::new_in(dir.path()).unwrap().path()).is_err()
        );
        fs::create_dir(&root).unwrap();
        symlink(&root, &alias).unwrap();
        let target = Folder::resolve(&alias).unwrap();
        assert_eq!(target.root, root.canonicalize().unwrap());
        assert!(target.available([root.as_path()]).is_err());
        assert!(target.available([alias.as_path()]).is_err());
        target.available([dir.path()]).unwrap();

        fs::remove_file(&alias).unwrap();
        symlink(dir.path(), &alias).unwrap();
        assert!(target.recheck(&alias).is_err());
        fs::rename(&root, dir.path().join("original")).unwrap();
        fs::create_dir(&root).unwrap();
        assert!(target.recheck(&root).is_err());
    }
}
