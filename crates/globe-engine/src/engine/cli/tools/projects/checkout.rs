use super::{RefKind, WorktreeList};
use globe_core::{
    git::{self, CheckoutIdentity, Workspace},
    process::{Leftovers, Limit, capture},
    workspace_files::open_physical_root,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

const UNAVAILABLE: &str = "This thread's checkout is unavailable.";

#[derive(PartialEq, Eq)]
pub(super) struct Checkout {
    project: PathBuf,
    folder: PathBuf,
    attached: bool,
    directory: (u64, u64),
    repository: Option<CheckoutIdentity>,
    at_root: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Branch<'a> {
    name: &'a str,
    current: bool,
    is_default: bool,
    is_remote: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    remote_name: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    upstream_ref: Option<&'a str>,
    worktree_path: Option<&'a str>,
}

impl Checkout {
    pub(super) fn open(project: &Path, workspace: &Workspace) -> Result<Self, String> {
        let attached = match workspace {
            Workspace::Project(root) if root == project => false,
            Workspace::Worktree(target) if target.project == project => true,
            _ => return Err(UNAVAILABLE.into()),
        };
        let folder = match workspace {
            Workspace::Worktree(target) if target.tree.subdir.as_os_str().is_empty() => {
                target.root.clone()
            }
            _ => workspace.path(),
        };
        if folder.iter().any(|part| part.eq_ignore_ascii_case(".git")) {
            return Err(UNAVAILABLE.into());
        }
        let dir = open_physical_root(&folder).map_err(|_| UNAVAILABLE)?;
        let meta = dir.metadata().map_err(|_| UNAVAILABLE)?;
        if attached {
            open_physical_root(project).map_err(|_| UNAVAILABLE)?;
        }
        let checked = workspace.check().map_err(|_| UNAVAILABLE)?;
        if checked.into_path() != folder {
            return Err(UNAVAILABLE.into());
        }
        #[allow(
            clippy::disallowed_methods,
            reason = "MCP inspection runs on the host worker"
        )]
        let root = git::checkout_root(&folder);
        if root.is_some_and(|p| p.join(".git").is_symlink())
            || matches!(workspace, Workspace::Worktree(target) if root != Some(target.root.as_path()))
        {
            return Err(UNAVAILABLE.into());
        }
        let repository = git::checkout_identity(&folder).map_err(|_| UNAVAILABLE)?;
        Ok(Self {
            project: project.to_owned(),
            at_root: root == Some(folder.as_path()),
            folder,
            attached,
            directory: (meta.dev(), meta.ino()),
            repository,
        })
    }

    fn git(&self, args: &'static [&'static str]) -> Result<String, String> {
        if self.repository.is_none() {
            return Ok(String::new());
        }
        let mut command = Command::new("/usr/bin/git");
        command
            .current_dir(&self.folder)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("LC_ALL", "C")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_ALLOW_PROTOCOL", "")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .args([
                "--no-pager",
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.fsmonitor=false",
            ])
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let output = capture(
            &mut command,
            Duration::from_secs(8),
            Limit::Complete(4 << 20),
            Leftovers::Stop,
            |_| false,
        )
        .map_err(|_| UNAVAILABLE)?;
        if !output.status.success() {
            if args[0] == "symbolic-ref" && output.status.code() == Some(1) {
                return Ok(String::new());
            }
            return Err(UNAVAILABLE.into());
        }
        String::from_utf8(output.stdout).map_err(|_| UNAVAILABLE.into())
    }

    pub(super) fn status(&self) -> Result<Value, String> {
        let head = self.git(&["symbolic-ref", "--quiet", "HEAD"])?;
        let branch = head.trim_end_matches('\n').strip_prefix("refs/heads/");
        Ok(json!({
            "attached":self.attached,
            "worktreePath":self.attached.then(||self.folder.to_string_lossy()),
            "branch":branch,
            "projectWorkspaceRoot":self.project.to_string_lossy(),
            "defaultStartFromOrigin":false,
        }))
    }

    pub(super) fn refs(&self, request: &WorktreeList) -> Result<Value, String> {
        let remotes = self.git(&["remote"])?;
        let primary = remotes
            .lines()
            .find(|name| *name == "origin")
            .or_else(|| remotes.lines().next());
        let remotes: HashSet<_> = remotes.lines().collect();
        let data = self.git(&[
            "for-each-ref",
            "--sort=refname",
            "--sort=-committerdate",
            "--format=%(refname)%00%(HEAD)%00%(upstream)%00%(symref)%00",
            "refs/heads/",
            "refs/remotes/",
        ])?;
        // Git can print arbitrary branch.*.merge config as the upstream, including newlines.
        let rows = || {
            data.split_terminator("\0\n").filter_map(|line| {
                let mut fields = line.split('\0');
                Some((
                    fields.next()?,
                    fields.next()? == "*",
                    fields.next()?,
                    fields.next()?,
                ))
            })
        };
        let mut known = HashSet::new();
        let mut locals = HashSet::new();
        let prefix = format!("refs/remotes/{}/", primary.unwrap_or("origin"));
        let head = format!("{prefix}HEAD");
        let mut default = None;
        for (full, _, _, target) in rows() {
            known.insert(full);
            if full == head {
                default = target.strip_prefix(&prefix);
            } else if target.is_empty()
                && let Some(name) = full.strip_prefix("refs/heads/")
            {
                locals.insert(name);
            }
        }
        let query = request
            .query
            .as_deref()
            .unwrap_or("")
            .trim_ascii()
            .to_lowercase();
        let mut refs = Vec::new();
        for (full, current, upstream, target) in rows() {
            if !target.is_empty() {
                continue;
            }
            let (name, is_remote) = if let Some(name) = full.strip_prefix("refs/heads/") {
                (name, false)
            } else if let Some(name) = full.strip_prefix("refs/remotes/") {
                (name, true)
            } else {
                continue;
            };
            if matches!(
                (&request.ref_kind, is_remote),
                (RefKind::Local, true) | (RefKind::Remote, false)
            ) || (!query.is_empty() && !name.to_lowercase().contains(&query))
            {
                continue;
            }
            let (remote_name, is_default) = if is_remote {
                let remote = name
                    .rmatch_indices('/')
                    .map(|(i, _)| &name[..i])
                    .find(|prefix| remotes.contains(prefix));
                let short = remote.map(|remote| &name[remote.len() + 1..]);
                if !request.include_matching_remote_refs
                    && ((remote == Some("origin") && short.is_some_and(|s| locals.contains(s)))
                        || (request.ref_kind == RefKind::All && locals.contains(name)))
                {
                    continue;
                }
                (
                    remote,
                    remote.is_some() && remote == primary && short == default,
                )
            } else {
                (None, Some(name) == default)
            };
            let current = current && !is_remote;
            refs.push(Branch {
                name,
                current,
                is_default,
                is_remote,
                remote_name,
                upstream_ref: (!is_remote && known.contains(upstream)).then_some(upstream),
                worktree_path: self.folder.to_str().filter(|_| current && self.at_root),
            });
        }
        refs.sort_by_key(|r| (!r.current, !r.is_default, r.is_remote));
        let count = refs.len();
        let start = request.cursor.min(count);
        let end = (start + request.limit.unwrap_or(100)).min(count);
        let page = json!({
            "refs":&refs[start..end],"isRepo":self.repository.is_some(),"isAtRepositoryRoot":self.at_root,
            "hasPrimaryRemote":primary.is_some(),"nextCursor":(end<count).then_some(end),"totalCount":count,
        });
        if serde_json::to_vec(&page).map_or(true, |bytes| bytes.len() > 512 << 10) {
            return Err(
                "The branch list is too large. Use a smaller limit or a narrower query.".into(),
            );
        }
        Ok(page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(root: &Path, args: &[&str]) {
        let mut command = Command::new("/usr/bin/git");
        command
            .current_dir(root)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@localhost",
            ])
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let result = capture(
            &mut command,
            Duration::from_secs(10),
            Limit::Complete(64 << 10),
            Leftovers::Stop,
            |_| false,
        )
        .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }

    #[test]
    fn status_follows_the_checked_branch_and_rejects_another_checkout() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let project = root.join("project");
        let tree = root.join("attached");
        std::fs::create_dir(&project).unwrap();
        let local = Workspace::Project(project.clone());
        let status = |workspace| {
            Checkout::open(&project, workspace)
                .unwrap()
                .status()
                .unwrap()
        };
        assert_eq!(
            status(&local),
            json!({"attached":false,"worktreePath":null,"branch":null,
            "projectWorkspaceRoot":project,"defaultStartFromOrigin":false})
        );
        git(&project, &["init", "-b", "main"]);
        assert_eq!(status(&local)["branch"], "main");
        git(&project, &["commit", "--allow-empty", "-m", "Initial"]);
        git(&project, &["worktree", "add", "-b", "topic", "../attached"]);
        let target = git::linked_target(&project, &tree, None).unwrap();
        let workspace = Workspace::Worktree(target);
        git(&tree, &["branch", "-m", "renamed"]);
        assert_eq!(
            status(&workspace),
            json!({"attached":true,"worktreePath":tree,"branch":"renamed",
            "projectWorkspaceRoot":project,"defaultStartFromOrigin":false})
        );
        git(&tree, &["switch", "--detach"]);
        assert!(status(&workspace)["branch"].is_null());
        assert!(Checkout::open(&tree, &local).is_err());
        std::fs::rename(&tree, root.join("moved")).unwrap();
        std::os::unix::fs::symlink(&project, &tree).unwrap();
        assert!(Checkout::open(&project, &workspace).is_err());
    }

    #[test]
    fn a_nested_project_does_not_advertise_an_ancestor_or_guess_a_removed_remote() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let project = root.join("package");
        std::fs::create_dir(&project).unwrap();
        git(&root, &["init", "-b", "main"]);
        git(&root, &["commit", "--allow-empty", "-m", "Initial"]);
        git(&root, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        let checkout = Checkout::open(&project, &Workspace::Project(project.clone())).unwrap();
        let page = checkout.refs(&WorktreeList::default()).unwrap();
        assert_eq!(page["isAtRepositoryRoot"], false);
        assert_eq!(page["hasPrimaryRemote"], false);
        assert_eq!(page["totalCount"], 2);
        assert!(page["refs"][0]["worktreePath"].is_null());
        assert_eq!(page["refs"][1]["name"], "origin/main");
        assert_eq!(page["refs"][1]["isRemote"], true);
        assert!(page["refs"][1].get("remoteName").is_none());
    }

    #[test]
    fn pagination_includes_cached_refs_but_only_the_selected_checkout_path() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let project = root.join("project");
        std::fs::create_dir(&project).unwrap();
        let workspace = Workspace::Project(project.clone());
        let list = |args| {
            Checkout::open(&project, &workspace)
                .unwrap()
                .refs(&serde_json::from_value(args).unwrap())
                .unwrap()
        };
        let empty = list(json!({}));
        assert_eq!(empty["isRepo"], false);
        assert_eq!(empty["refs"], json!([]));
        git(&project, &["init", "-b", "main"]);
        git(&project, &["commit", "--allow-empty", "-m", "Initial"]);
        git(
            &project,
            &["worktree", "add", "-b", "feature", "../private-folder"],
        );
        git(
            &project,
            &[
                "remote",
                "add",
                "origin",
                "https://private@example.invalid/org/project",
            ],
        );
        git(
            &project,
            &["update-ref", "refs/remotes/origin/main", "HEAD"],
        );
        git(&project, &["update-ref", "refs/remotes/origin/fix", "HEAD"]);
        git(
            &project,
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/main",
            ],
        );
        git(
            &project,
            &["branch", "--set-upstream-to=origin/main", "main"],
        );
        let first = list(json!({"limit":1}));
        assert_eq!(first["hasPrimaryRemote"], true);
        assert_eq!(first["isAtRepositoryRoot"], true);
        assert_eq!(first["totalCount"], 3);
        assert_eq!(first["nextCursor"], 1);
        assert_eq!(
            first["refs"],
            json!([{
                "name":"main","current":true,"isDefault":true,"isRemote":false,
                "upstreamRef":"refs/remotes/origin/main","worktreePath":project
            }])
        );
        let rest = list(json!({"cursor":first["nextCursor"]}));
        assert_eq!(rest["refs"][0]["name"], "feature");
        assert_eq!(rest["refs"][1]["name"], "origin/fix");
        assert!(rest["nextCursor"].is_null());
        assert!(!rest.to_string().contains("private"));
        assert!(
            rest["refs"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["worktreePath"].is_null())
        );
        let matching =
            list(json!({"refKind":"remote","query":"MaIn","includeMatchingRemoteRefs":true}));
        assert_eq!(
            matching["refs"],
            json!([{"name":"origin/main","remoteName":"origin",
            "current":false,"isRemote":true,"isDefault":true,"worktreePath":null}])
        );
        assert_eq!(
            list(json!({"refKind":"local","query":"origin"}))["totalCount"],
            0
        );
        git(&project, &["config", "branch.main.remote", "."]);
        git(
            &project,
            &[
                "config",
                "branch.main.merge",
                "/private/secret\t\nrefs/heads/forged\t*\t\t",
            ],
        );
        let page = list(json!({}));
        assert_eq!(page["totalCount"], 3);
        assert!(page["refs"][0].get("upstreamRef").is_none());
        assert!(!page.to_string().contains("/private/secret"));
    }
}
