//! Only project settings or an explicit choice can extend discovery past the project.
use crate::environment::project_config::{self, ProjectFile};
use globe_core::git::{NestedWorktree, RepositoryStatus, Workspace};
use std::{
    collections::{BTreeSet, VecDeque},
    fs,
    path::{Component, Path, PathBuf},
};

pub(super) const MAX_REPOSITORIES: usize = 128;

pub(super) fn validate_folder(project: &Path, path: &Path) -> Result<PathBuf, &'static str> {
    if project.starts_with(path) || path.to_str().is_none() {
        return Err("Choose a Git repository outside the project’s ancestors.");
    }
    Workspace::repository(path)
        .map_err(|_| "Select a repository root without symlinks or other threads’ worktrees.")?;
    Ok(path.to_owned())
}

/// Reading a workspace file only lists names. Only an explicit Add may
/// inspect one of the listed folders, including paths outside the project.
pub(super) fn suggestions(project: &Path, file: &Path) -> Result<Vec<PathBuf>, &'static str> {
    #[derive(serde::Deserialize)]
    struct Folder {
        path: Option<String>,
    }
    #[derive(serde::Deserialize)]
    struct WorkspaceFile {
        folders: Vec<Folder>,
    }
    let choose = "Choose a local .code-workspace file.";
    let parent = file.parent().ok_or(choose)?;
    if !file.is_absolute() || file.extension().is_none_or(|ext| ext != "code-workspace") {
        return Err(choose);
    }
    let config =
        project_config::read_document::<WorkspaceFile>(parent, file.file_name().ok_or(choose)?)?
            .ok_or(choose)?;
    let mut paths = BTreeSet::new();
    for name in config.folders.into_iter().filter_map(|f| f.path) {
        if name.trim().is_empty() || name.chars().any(char::is_control) || name.contains("://") {
            continue;
        }
        let mut path = PathBuf::new();
        for part in parent.join(name).components() {
            match part {
                Component::ParentDir => {
                    path.pop();
                }
                Component::CurDir => {}
                _ => path.push(part),
            }
        }
        if path.is_absolute() && !project.starts_with(&path) {
            paths.insert(path);
            if paths.len() > MAX_REPOSITORIES {
                return Err("Choose a workspace file with at most 128 local folders.");
            }
        }
    }
    Ok(paths.into_iter().collect())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Source {
    Project,
    Worktree,
    Discovered,
    Added,
}

pub(super) struct Entry {
    pub path: PathBuf,
    pub source: Source,
    pub status: Result<RepositoryStatus, String>,
}

pub(super) struct Listing {
    pub root: PathBuf,
    pub folders: Vec<PathBuf>,
    pub entries: Vec<Entry>,
    pub project: Result<ProjectFile, &'static str>,
    pub truncated: bool,
}

pub(super) fn scan(workspace: &Workspace, tracked: &[PathBuf]) -> Result<Listing, String> {
    let (project, local) = match workspace {
        Workspace::Project(path) => (path, true),
        Workspace::Worktree(target) => (&target.project, false),
        Workspace::Repository(_) => return Err("Choose a thread workspace.".into()),
    };
    let here = workspace.check()?.into_path();
    let root = here
        .canonicalize()
        .map_err(|_| "The thread folder is unavailable.")?;
    if local && root != *project {
        return Err("The project folder moved. Open it again.".into());
    }
    let mut list = Listing {
        root: root.clone(),
        folders: Vec::new(),
        entries: Vec::new(),
        project: project_config::read(project),
        truncated: false,
    };
    if !local || root.join(".git").symlink_metadata().is_ok() {
        let status = if local {
            Workspace::repository(&root).and_then(|scope| RepositoryStatus::read(&scope))
        } else {
            RepositoryStatus::read(workspace)
        };
        list.entries.push(Entry {
            path: root.clone(),
            source: if local {
                Source::Project
            } else {
                Source::Worktree
            },
            status,
        });
    }
    // A single worktree must never fall back to an external folder's main checkout.
    let added: BTreeSet<_> = tracked
        .iter()
        .filter(|p| local && p.is_absolute() && !root.starts_with(p))
        .take(MAX_REPOSITORIES)
        .cloned()
        .collect();
    if let Ok(file) = &list.project {
        let mut available = MAX_REPOSITORIES - added.len();
        let (paths, limited) = candidates(&root, &file.ignore_repositories, &mut list.folders)?;
        list.truncated = limited;
        for (examined, path) in paths.into_iter().enumerate() {
            if added.contains(&path) {
                continue;
            }
            if available == 0 || examined >= MAX_REPOSITORIES * 2 {
                list.truncated = true;
                break;
            }
            let Ok(scope) = Workspace::repository(&path).or_else(|why| match workspace {
                Workspace::Worktree(parent) => NestedWorktree::open(parent, &path),
                _ => Err(why),
            }) else {
                continue;
            };
            available -= 1;
            list.entries.push(Entry {
                path,
                source: Source::Discovered,
                status: RepositoryStatus::read(&scope),
            });
        }
    }
    for path in added {
        let status = Workspace::repository(&path).and_then(|scope| RepositoryStatus::read(&scope));
        list.entries.push(Entry {
            path,
            source: Source::Added,
            status,
        });
    }
    Ok(list)
}

pub(super) fn candidates(
    root: &Path,
    ignored: &[PathBuf],
    observed: &mut Vec<PathBuf>,
) -> Result<(BTreeSet<PathBuf>, bool), String> {
    let mut found = BTreeSet::new();
    let mut folders = VecDeque::from([root.to_owned()]);
    let mut remaining = 16_384;
    let mix = root.join("mix.exs").is_file();
    while let Some(folder) = folders.pop_front() {
        let first = folder == root;
        let Ok(entries) = fs::read_dir(&folder) else {
            if first {
                return Err("Could not read the project folder.".into());
            }
            continue;
        };
        for entry in entries.flatten() {
            if remaining == 0 {
                return Ok((found, true));
            }
            remaining -= 1;
            let name = entry.file_name();
            let hidden = name.as_encoded_bytes().starts_with(b".");
            if name == ".git"
                || name == "node_modules"
                || (hidden && !first)
                || (first && mix && name == "deps")
                || !entry.file_type().is_ok_and(|ty| ty.is_dir())
            {
                continue;
            }
            let path = entry.path();
            let Ok(relative) = path.strip_prefix(root) else {
                continue;
            };
            if ignored.iter().any(|p| relative.starts_with(p)) {
                continue;
            }
            if !cfg!(target_os = "macos") && observed.len() < MAX_REPOSITORIES * 2 {
                observed.push(path.clone());
            }
            match path.join(".git").symlink_metadata() {
                Ok(info) if info.is_dir() || info.is_file() => {
                    found.insert(path);
                }
                Err(e) if first && !hidden && e.kind() == std::io::ErrorKind::NotFound => {
                    folders.push_back(path);
                }
                _ => {}
            }
        }
    }
    Ok((found, false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn repository(path: &Path) {
        fs::create_dir_all(path).unwrap();
        globe_core::git::init(path).unwrap();
    }

    #[test]
    fn workspace_file_suggests_only_unique_local_paths_and_never_trusts_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let root = base.join("project");
        let sibling = base.join("client");
        fs::create_dir(&root).unwrap();
        repository(&sibling);
        symlink(&sibling, root.join("alias")).unwrap();
        let file = root.join("all.code-workspace");
        fs::write(
            &file,
            r#"{"folders":[ // No automatic approval
            {"path":"."},{"path":".."},{"path":"../client"},
            {"path":"./../client"},{"path":"alias"},{"uri":"vscode-remote://other/project"},
            {"path":"future"},],}"#,
        )
        .unwrap();
        let paths = suggestions(&root, &file).unwrap();
        assert_eq!(
            paths,
            [sibling.clone(), root.join("alias"), root.join("future")]
        );
        assert_eq!(validate_folder(&root, &sibling).unwrap(), sibling);
        assert!(validate_folder(&root, &root.join("alias")).is_err());
        assert!(validate_folder(&root, &root.join("future")).is_err());
        assert!(
            scan(&Workspace::Project(root.clone()), &[])
                .unwrap()
                .entries
                .is_empty()
        );
        let link = root.join("link.code-workspace");
        symlink(&file, &link).unwrap();
        assert!(suggestions(&root, &link).is_err());
    }

    #[test]
    fn scan_limits_discovery_to_local_checkouts_and_explicit_folders() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let root = base.join("project");
        let external = base.join("external");
        let unapproved = base.join("unapproved");
        for dir in [
            "api",
            "src/web",
            "src/hidden",
            "vendor/tool",
            "api/inner",
            "a/b/deep",
            "node_modules/lib",
        ] {
            repository(&root.join(dir));
        }
        repository(&external);
        repository(&unapproved);
        symlink(&unapproved, root.join("alias")).unwrap();
        fs::write(
            root.join("project.code-workspace"),
            r#"{"folders":[{"path":"../unapproved"}]}"#,
        )
        .unwrap();
        fs::write(root.join("t3.json"), r#"{"ignoreRepositories":["./vendor/","src/hidden"],"scripts":[{"name":"Root","command":"touch ran"}],}"#).unwrap();
        fs::write(
            root.join("api/t3.json"),
            r#"{"scripts":[{"name":"Nested","command":"touch nested"}]}"#,
        )
        .unwrap();
        let list = scan(
            &Workspace::Project(root.clone()),
            &[external.clone(), external.clone()],
        )
        .unwrap();
        let repos: Vec<_> = list
            .entries
            .iter()
            .map(|e| (e.path.clone(), e.source))
            .collect();
        assert_eq!(
            repos,
            [
                (root.join("api"), Source::Discovered),
                (root.join("src/web"), Source::Discovered),
                (external, Source::Added)
            ]
        );
        assert_eq!(list.entries[0].status.as_ref().unwrap().untracked, 2);
        assert_eq!(list.project.unwrap().scripts[0].name, "Root");
        assert!(!root.join("ran").exists());
        assert!(!root.join("api/nested").exists());
    }
}
