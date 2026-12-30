//! Only the local desktop's private profile can authorize extra roots or automatic actions.
pub mod actions;
use super::{InteractionMode, Permissions, Settings};
use crate::{git::Workspace, readable::visible};
use rustix::fs::{Mode, OFlags};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::File,
    io::{self, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
};
use uuid::Uuid;

type Identity = (u64, u64);

fn directory(path: &Path) -> Option<Identity> {
    if !path.is_absolute() || path.canonicalize().ok()? != path {
        return None;
    }
    let info = path.symlink_metadata().ok()?;
    info.is_dir().then(|| (info.dev(), info.ino()))
}

fn local(path: &Path) -> bool {
    path.ancestors().all(|root| {
        let marker = root.join(".git");
        match marker.symlink_metadata() {
            Ok(info) => {
                info.is_dir()
                    && marker
                        .join("commondir")
                        .symlink_metadata()
                        .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
            }
            Err(e) => e.kind() == io::ErrorKind::NotFound,
        }
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Approval {
    project: PathBuf,
    project_id: Identity,
    path: PathBuf,
    folder_id: Identity,
    git_id: Identity,
}

impl Approval {
    pub fn new(project: &Path, checkout: &Workspace) -> Result<Self, &'static str> {
        let invalid = "Select a separate local repository without links or linked worktrees.";
        if !matches!(checkout, Workspace::Repository(_)) || !local(project) {
            return Err(invalid);
        }
        let path = checkout.check().map_err(|_| invalid)?.into_path();
        Self::pin(project, &path).ok_or(invalid)
    }

    fn pin(project: &Path, path: &Path) -> Option<Self> {
        let text = path.to_str()?;
        let marker = path.join(".git");
        if project.starts_with(path)
            || path.starts_with(project)
            || text.chars().any(char::is_control)
            || visible(text) != text
            || !local(path)
        {
            return None;
        }
        Some(Self {
            project: project.into(),
            project_id: directory(project)?,
            path: path.into(),
            folder_id: directory(path)?,
            git_id: directory(&marker)?,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// A desktop checkout needs a tracked source, without granting the agent
    /// permission to work in the source folder itself.
    pub fn for_checkout(store: &Path, project: &Path, path: &Path) -> Option<Self> {
        let store = store.canonicalize().ok()?;
        let paths = profile(&store, project)?.tracked_repositories;
        if paths.len() > 128
            || !local(project)
            || store.starts_with(project)
            || project.starts_with(&store)
            || paths.iter().filter(|p| p.as_path() == path).count() != 1
            || !paths.iter().any(|p| p.as_os_str() == path.as_os_str())
            || store.starts_with(path)
            || path.starts_with(&store)
        {
            return None;
        }
        Self::pin(project, path)
    }

    /// A single named destination must have one unambiguous local agent approval.
    pub fn for_transfer(store: &Path, project: &Path, path: &Path) -> Option<Self> {
        let (store, profile) = agent_profile(store, project)?;
        if profile
            .tracked_repositories
            .iter()
            .filter(|p| p.as_path() == path)
            .count()
            != 1
        {
            return None;
        }
        let mut grants = profile
            .agent_repositories
            .into_iter()
            .filter(|g| g.path() == path);
        let grant = grants.next()?;
        (grants.next().is_none()
            && grant.path.as_os_str() == path.as_os_str()
            && grant.current(&store, project))
        .then_some(grant)
    }

    /// Rebuild the reviewed identity without running Git on the UI thread.
    /// This pins the checkout for Workspace::check. Only the live profile grants access.
    pub fn pinned_workspace(&self) -> Workspace {
        Workspace::Repository(
            crate::git::RepositoryScope::pinned(self.path.clone(), self.folder_id, self.git_id)
                .into(),
        )
    }

    fn current(&self, store: &Path, project: &Path) -> bool {
        self.project == project
            && !store.starts_with(&self.path)
            && !self.path.starts_with(store)
            && Approval::pin(project, &self.path).as_ref() == Some(self)
    }
}

/// Each new grant gets a fresh identity, even when the same checkout is shared again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedRepository {
    pub approval: Approval,
    pub id: String,
    pub write: bool,
}

impl SharedRepository {
    pub fn new(approval: Approval, write: bool) -> Self {
        Self {
            approval,
            id: Uuid::new_v4().to_string(),
            write,
        }
    }

    pub fn read(store: &Path, project: &Path) -> Vec<Self> {
        Self::matching(store, project, None)
    }

    pub fn resolve(store: &Path, project: &Path, id: &str) -> Option<Self> {
        Self::matching(store, project, Some(id)).into_iter().next()
    }

    fn matching(store: &Path, project: &Path, id: Option<&str>) -> Vec<Self> {
        let Some(profile) = profile(store, project) else {
            return Vec::new();
        };
        let grants = profile.shared_repositories;
        if grants.is_empty() || grants.len() > 128 || profile.tracked_repositories.len() > 128 {
            return Vec::new();
        }
        let Ok(store) = store.canonicalize() else {
            return Vec::new();
        };
        let mut ids = HashSet::new();
        let mut paths = HashSet::new();
        if store.starts_with(project)
            || project.starts_with(&store)
            || !local(project)
            || grants
                .iter()
                .any(|g| !ids.insert(&g.id) || !paths.insert(g.approval.path()))
        {
            return Vec::new();
        }
        grants
            .into_iter()
            .filter(|g| {
                id.is_none_or(|id| id == g.id)
                    && Uuid::parse_str(&g.id).is_ok_and(|id| id.to_string() == g.id)
                    && profile
                        .tracked_repositories
                        .iter()
                        .filter(|p| **p == g.approval.path)
                        .count()
                        == 1
                    && g.approval.current(&store, project)
            })
            .collect()
    }
}

// Read only the authority fields. Never deserialize a launch grant from a
// thread record, remote message, workspace file, or checked-in configuration.
#[derive(Deserialize)]
struct Spaces {
    projects: Vec<Project>,
}
#[derive(Deserialize)]
struct Project {
    root: PathBuf,
    #[serde(default)]
    profile: Profile,
}
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Profile {
    tracked_repositories: Vec<PathBuf>,
    agent_repositories: Vec<Approval>,
    shared_repositories: Vec<SharedRepository>,
    environment: actions::Local,
}

fn profile(root: &Path, project: &Path) -> Option<Profile> {
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let dir = rustix::fs::open(root, flags | OFlags::DIRECTORY, Mode::empty()).ok()?;
    let file = File::from(rustix::fs::openat(&dir, "spaces.json", flags, Mode::empty()).ok()?);
    let meta = file.metadata().ok()?;
    const LIMIT: u64 = 16 << 20;
    if !meta.is_file()
        || meta.len() > LIMIT
        || meta.mode() & 0o022 != 0
        || meta.nlink() != 1
        || meta.uid() != rustix::process::geteuid().as_raw()
    {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > LIMIT {
        return None;
    }
    let spaces: Spaces = serde_json::from_slice(&bytes).ok()?;
    let mut matches = spaces.projects.into_iter().filter(|p| p.root == project);
    let selected = matches.next()?.profile;
    matches.next().is_none().then_some(selected)
}

pub fn single_repository(store: &Path, project: &Path) -> bool {
    tracked(store, project).is_some_and(|paths| paths.iter().all(|path| path == project))
}

pub fn tracked_in_checkpoint(store: &Path, project: &Path, checkpoint: &crate::git::Kept) -> bool {
    tracked(store, project).is_some_and(|paths| {
        paths.len() <= 128
            && paths.iter().all(|path| {
                path == project
                    || path
                        .strip_prefix(project)
                        .ok()
                        .and_then(Path::to_str)
                        .is_some_and(|relative| {
                            checkpoint.repositories().any(|name| name == relative)
                        })
            })
    })
}

fn tracked(store: &Path, project: &Path) -> Option<Vec<PathBuf>> {
    match profile(store, project) {
        Some(profile) => Some(profile.tracked_repositories),
        None => store
            .join("spaces.json")
            .symlink_metadata()
            .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
            .then(Vec::new),
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Roots {
    store: PathBuf,
    approved: Vec<Approval>,
}

fn agent_profile(store: &Path, project: &Path) -> Option<(PathBuf, Profile)> {
    let profile = profile(store, project)?;
    if profile.agent_repositories.is_empty() {
        return None;
    }
    let store = store.canonicalize().ok()?;
    if profile.agent_repositories.len() > 128
        || profile.tracked_repositories.len() > 128
        || !local(project)
        || store.starts_with(project)
        || project.starts_with(&store)
    {
        return None;
    }
    Some((store, profile))
}

impl Roots {
    pub fn read(store: &Path, project: &Path) -> Self {
        let Some((store, profile)) = agent_profile(store, project) else {
            return Self::default();
        };
        let mut approved = Vec::new();
        for grant in profile.agent_repositories {
            if profile.tracked_repositories.contains(&grant.path)
                && !approved.contains(&grant)
                && grant.current(&store, project)
            {
                approved.push(grant);
            }
        }
        if approved.is_empty() {
            return Self::default();
        }
        Self { store, approved }
    }

    pub fn allows(&self, path: &Path) -> bool {
        self.approved.iter().any(|grant| grant.path() == path)
    }

    fn is_empty(&self) -> bool {
        self.approved.is_empty()
    }

    fn paths(&self, cwd: &Path) -> io::Result<Vec<&Path>> {
        if self.is_empty() {
            return Ok(Vec::new());
        }
        if Self::read(&self.store, cwd) != *self {
            return Err(io::Error::other(
                "Repository access changed. Check Repositories and send again.",
            ));
        }
        Ok(self.approved.iter().map(Approval::path).collect())
    }
}

impl Settings {
    pub(super) fn claude_repositories(&self, cwd: &Path, process: &mut Command) -> io::Result<()> {
        if self.interaction == InteractionMode::Plan
            || matches!(self.permissions, Permissions::Plan | Permissions::Bypass)
        {
            return Ok(());
        }
        for path in self.repositories.paths(cwd)? {
            process.arg("--add-dir").arg(path);
        }
        Ok(())
    }

    pub(super) fn codex_repositories(
        &self,
        cwd: &Path,
        policy: &mut serde_json::Value,
    ) -> io::Result<()> {
        if self.interaction != InteractionMode::Plan
            && matches!(self.permissions, Permissions::Edits | Permissions::Auto)
            && policy["type"] == "workspaceWrite"
            && !self.repositories.is_empty()
        {
            policy["writableRoots"] = serde_json::json!(self.repositories.paths(cwd)?);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn repository_access_reads_the_full_host_profile_limit_and_rejects_larger_files() {
        let store = tempfile::tempdir().unwrap();
        let project = store.path().join("project");
        let file = store.path().join("spaces.json");
        let mut bytes = json!({"projects":[{"root":project}]})
            .to_string()
            .into_bytes();
        let limit = 16 << 20;
        bytes.resize(limit + 1, b' ');
        fs::write(&file, &bytes[..limit]).unwrap();
        globe_testing::make_private(&file);
        assert!(single_repository(store.path(), &project));
        fs::write(&file, &bytes).unwrap();
        assert!(!single_repository(store.path(), &project));
    }

    #[test]
    fn additional_roots_are_pinned_to_both_folders_and_never_taken_from_a_message() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let project = base.join("project");
        let sibling = base.join("another checkout");
        let profile = base.join("profile");
        for p in [&project, &sibling, &profile] {
            fs::create_dir(p).unwrap();
        }
        crate::git::init(&sibling).unwrap();
        let checkout = Workspace::repository(&sibling).unwrap();
        let approved = Approval::new(&project, &checkout).unwrap();
        assert!(Approval::new(&project, &Workspace::Project(sibling.clone())).is_err());
        assert!(Approval::new(&base, &checkout).is_err());
        let config = json!({"projects":[{"root":project,"profile":{
            "trackedRepositories":[sibling], "agentRepositories":[approved]
        }}]});
        fs::write(project.join("t3.json"), config.to_string()).unwrap();
        fs::write(project.join("spaces.json"), config.to_string()).unwrap();
        globe_testing::make_private(project.join("spaces.json"));
        assert!(Roots::read(&profile, &project).is_empty());
        let file = profile.join("spaces.json");
        symlink(project.join("spaces.json"), &file).unwrap();
        assert!(Roots::read(&profile, &project).is_empty());
        fs::remove_file(&file).unwrap();
        fs::write(&file, config.to_string()).unwrap();
        globe_testing::make_private(&file);
        let roots = Roots::read(&profile, &project);
        assert_eq!(roots.paths(&project).unwrap(), [sibling.as_path()]);
        assert!(roots.paths(&profile).is_err());
        let mut settings = Settings {
            repositories: roots.clone(),
            permissions: Permissions::Edits,
            ..Default::default()
        };
        let mut wire = serde_json::to_value(&settings).unwrap();
        assert!(wire.get("repositories").is_none());
        wire["repositories"] = json!([approved]);
        let untrusted: Settings = serde_json::from_value(wire).unwrap();
        assert!(untrusted.repositories.is_empty());
        let mut direct = std::process::Command::new("fixture");
        settings.claude_repositories(&project, &mut direct).unwrap();
        assert_eq!(
            direct.get_args().collect::<Vec<_>>(),
            [std::ffi::OsStr::new("--add-dir"), sibling.as_os_str()]
        );
        for policy in ["readOnly", "workspaceWrite", "dangerFullAccess"] {
            let mut sandbox = json!({"type":policy, "networkAccess":false});
            settings.codex_repositories(&project, &mut sandbox).unwrap();
            if policy == "workspaceWrite" {
                assert_eq!(sandbox["writableRoots"], json!([sibling]));
            } else {
                assert!(sandbox.get("writableRoots").is_none());
            }
            assert_eq!(sandbox["networkAccess"], false);
        }
        settings.interaction = InteractionMode::Plan;
        let mut plan = Command::new("fixture");
        settings.claude_repositories(&project, &mut plan).unwrap();
        assert_eq!(plan.get_args().count(), 0);
        let mut sandbox = json!({"type":"workspaceWrite"});
        settings.codex_repositories(&project, &mut sandbox).unwrap();
        assert!(sandbox.get("writableRoots").is_none());
        let mut removed = config.clone();
        removed["projects"][0]["profile"]["trackedRepositories"] = json!([]);
        fs::write(&file, removed.to_string()).unwrap();
        assert!(Roots::read(&profile, &project).is_empty());
        assert!(roots.paths(&project).is_err());
        fs::write(&file, config.to_string()).unwrap();
        fs::rename(&sibling, base.join("original")).unwrap();
        symlink(base.join("original"), &sibling).unwrap();
        assert!(Roots::read(&profile, &project).is_empty());
        fs::remove_file(&sibling).unwrap();
        fs::create_dir(&sibling).unwrap();
        crate::git::init(&sibling).unwrap();
        assert!(Roots::read(&profile, &project).is_empty());
        fs::rename(&sibling, base.join("replacement")).unwrap();
        fs::rename(base.join("original"), &sibling).unwrap();
        fs::rename(&project, base.join("old-project")).unwrap();
        fs::create_dir(&project).unwrap();
        assert!(Roots::read(&profile, &project).is_empty());
    }
}
