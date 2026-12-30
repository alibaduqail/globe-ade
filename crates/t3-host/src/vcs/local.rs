use super::{Fault, Method, Options, Stop};
use globe_core::{
    git,
    process::{Leftovers, Limit, capture},
};
use serde_json::{Value, json};
use std::{
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

pub(super) struct Git<'a> {
    cwd: &'a Path,
    stop: &'a Stop,
    filters: Vec<String>,
}

impl<'a> Git<'a> {
    pub(super) fn checked(cwd: &'a Path, stop: &'a Stop) -> Result<Self, Fault> {
        let mut git = Self {
            cwd,
            stop,
            filters: Vec::new(),
        };
        git.disable_filters()?;
        Ok(git)
    }

    pub(super) fn command(&self) -> Command {
        let mut cmd = Command::new("/usr/bin/git");
        cmd.env_clear()
            .current_dir(self.cwd)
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
                "--literal-pathspecs",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "gc.auto=0",
                "-c",
                "maintenance.auto=false",
                "-c",
                "submodule.recurse=false",
                "-c",
                "color.ui=false",
            ]);
        for key in &self.filters {
            let value = if key.ends_with(".required") || key.ends_with(".enabled") {
                "false"
            } else {
                ""
            };
            cmd.arg("-c").arg(format!("{key}={value}"));
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        cmd
    }

    pub(super) fn run(&self, args: &[&str], allow_missing: bool) -> Result<String, Fault> {
        let mut cmd = self.command();
        cmd.args(args);
        self.output(cmd, allow_missing)
    }

    // Read identity with the user's Git settings. The commands that write
    // objects and refs still run without global hooks, filters or signers.
    pub(super) fn author(&self) -> Result<[(&'static str, String); 4], Fault> {
        let setting = |key: &str, boolean: bool| {
            let mut config = self.command();
            config.env_remove("GIT_CONFIG_GLOBAL");
            for name in ["HOME", "XDG_CONFIG_HOME", "GIT_CONFIG_GLOBAL"] {
                if let Some(value) = std::env::var_os(name) {
                    config.env(name, value);
                }
            }
            config.arg("config");
            if boolean {
                config.arg("--bool");
            }
            config.args(["--get", key]);
            let value = self.output(config, boolean)?;
            let value = value.trim();
            if !boolean
                && (value.is_empty() || value.len() > 4096 || value.chars().any(char::is_control))
            {
                return Err(Fault::Unavailable);
            }
            Ok(value.to_owned())
        };
        if setting("commit.gpgSign", true)? == "true" {
            return Err(Fault::Unsupported);
        }
        let name = setting("user.name", false)?;
        let email = setting("user.email", false)?;
        Ok([
            ("GIT_AUTHOR_NAME", name.clone()),
            ("GIT_COMMITTER_NAME", name),
            ("GIT_AUTHOR_EMAIL", email.clone()),
            ("GIT_COMMITTER_EMAIL", email),
        ])
    }

    pub(super) fn output(&self, mut cmd: Command, allow_missing: bool) -> Result<String, Fault> {
        if self.stop.stopped() {
            return Err(Fault::Unavailable);
        }
        let output = capture(
            &mut cmd,
            Duration::from_secs(8),
            Limit::Complete(4 * 1024 * 1024),
            Leftovers::Stop,
            |_| self.stop.stopped(),
        )
        .map_err(|_| Fault::Unavailable)?;
        if !output.status.success() {
            if allow_missing && output.status.code() == Some(1) {
                return Ok(String::new());
            }
            return Err(Fault::Unavailable);
        }
        String::from_utf8(output.stdout).map_err(|_| Fault::Unavailable)
    }

    fn branch(&self) -> Result<Option<String>, Fault> {
        let name = self.run(&["symbolic-ref", "--quiet", "HEAD"], true)?;
        Ok(name
            .trim_end()
            .strip_prefix("refs/heads/")
            .map(str::to_owned))
    }
}

pub(super) fn snapshot(
    cwd: &Path,
    repo: bool,
    method: Method,
    options: &Options,
    stop: &Stop,
) -> Result<Value, Fault> {
    let git = Git {
        cwd,
        stop,
        filters: Vec::new(),
    };

    match method {
        Method::Branch => Ok(Value::Null),
        Method::SubscribeBranch => {
            let branch = if repo { git.branch()? } else { None };
            Ok(json!({"refName":branch,"isRepo":repo}))
        }
        Method::ListRefs => git.refs(repo, options),
        Method::Status | Method::SubscribeStatus => git.status(repo, method, options),
    }
}

#[derive(Default)]
struct Primary {
    remote: Option<String>,
    branch: Option<String>,
}

impl Primary {
    fn preferred(&self, name: &str) -> bool {
        match &self.branch {
            Some(branch) => branch == name,
            None => matches!(name, "main" | "master"),
        }
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Ref<'a> {
    name: &'a str,
    current: bool,
    is_default: bool,
    is_remote: bool,
    worktree_path: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    remote_name: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    upstream_ref: Option<&'a str>,
}

impl Git<'_> {
    fn primary(&self, repo: bool) -> Result<Primary, Fault> {
        if !repo {
            return Ok(Primary::default());
        }
        let remotes = self.run(&["remote"], false)?;
        let Some(remote) = remotes
            .lines()
            .find(|line| *line == "origin")
            .or_else(|| remotes.lines().next())
        else {
            return Ok(Primary::default());
        };
        let prefix = format!("refs/remotes/{remote}/");
        let name = self.run(&["symbolic-ref", "--quiet", &format!("{prefix}HEAD")], true)?;
        Ok(Primary {
            remote: Some(remote.to_owned()),
            branch: name.trim().strip_prefix(&prefix).map(str::to_owned),
        })
    }

    fn refs(&self, repo: bool, options: &Options) -> Result<Value, Fault> {
        #[expect(
            clippy::disallowed_methods,
            reason = "runs on the background reader pool"
        )]
        let at_root = repo && git::checkout_root(self.cwd) == Some(self.cwd);
        let primary = self.primary(repo)?;
        let branch = if repo { self.branch()? } else { None };
        let data = if repo {
            self.run(
                &[
                    "for-each-ref",
                    "--format=%(refname)%00%(upstream)%00%(symref)",
                    "refs/heads/",
                    "refs/remotes/",
                ],
                false,
            )?
        } else {
            String::new()
        };
        let locals: std::collections::HashSet<_> = data
            .lines()
            .filter_map(|line| line.split('\0').next()?.strip_prefix("refs/heads/"))
            .collect();
        let query = options.query.as_deref().unwrap_or("").to_lowercase();
        let mut refs = Vec::new();
        for line in data.lines() {
            let mut fields = line.split('\0');
            let full = fields.next().ok_or(Fault::Unavailable)?;
            let upstream = fields.next().ok_or(Fault::Unavailable)?;
            if fields.next() != Some("") {
                continue;
            }
            let (name, remote_name, is_default) =
                if let Some(name) = full.strip_prefix("refs/heads/") {
                    if options.ref_kind == super::Kind::Remote {
                        continue;
                    }
                    (name, None, primary.preferred(name))
                } else if let Some(name) = full.strip_prefix("refs/remotes/") {
                    let Some((remote, short)) = name.split_once('/') else {
                        continue;
                    };
                    if options.ref_kind == super::Kind::Local
                        || (options.ref_kind == super::Kind::All
                            && !options.include_matching_remote_refs
                            && locals.contains(short))
                    {
                        continue;
                    }
                    (
                        name,
                        Some(remote),
                        primary.remote.as_deref() == Some(remote) && primary.preferred(short),
                    )
                } else {
                    continue;
                };
            if !query.is_empty() && !name.to_lowercase().contains(&query) {
                continue;
            }
            let current = remote_name.is_none() && branch.as_deref() == Some(name);
            refs.push(Ref {
                name,
                current,
                is_default,
                is_remote: remote_name.is_some(),
                remote_name,
                upstream_ref: (!upstream.is_empty()).then_some(upstream),
                worktree_path: (current && at_root).then_some(&options.cwd),
            });
        }
        refs.sort_by_key(|r| (!r.current, !r.is_default, r.is_remote));
        let count = refs.len();
        let start = options.cursor.min(count);
        let end = (start + options.limit.unwrap_or(100)).min(count);
        Ok(
            json!({"isRepo":repo,"isAtRepositoryRoot":at_root,"hasPrimaryRemote":primary.remote.is_some(),
            "refs":&refs[start..end],"nextCursor":(end<count).then_some(end),"totalCount":count}),
        )
    }

    fn disable_filters(&mut self) -> Result<(), Fault> {
        let config = self.run(
            &[
                "config",
                "--null",
                "--name-only",
                "--get-regexp",
                r"^(filter\..*\.(clean|process|required)|hook\..*\.(command|event|enabled))$",
            ],
            true,
        )?;
        for key in config.split_terminator('\0') {
            if key.len() > 1024
                || self.filters.len() >= 512
                || key.contains('=')
                || key.chars().any(char::is_control)
            {
                return Err(Fault::Unavailable);
            }
            if key.starts_with("hook.") {
                let (name, _) = key.rsplit_once('.').ok_or(Fault::Unavailable)?;
                self.filters.push(format!("{name}.enabled"));
            } else {
                self.filters.push(key.to_owned());
            }
        }

        Ok(())
    }

    fn status(mut self, repo: bool, method: Method, options: &Options) -> Result<Value, Fault> {
        let primary = self.primary(repo)?;
        let mut branch = None;
        let mut head = None;
        let (mut ahead, mut behind) = (0u64, 0u64);
        let mut upstream = false;
        let data = if repo {
            self.disable_filters()?;
            let state = self.run(
                &[
                    "status",
                    "--porcelain=v2",
                    "-z",
                    "--branch",
                    "--untracked-files=no",
                    "--no-renames",
                    "--ignore-submodules=all",
                    "--",
                    ".",
                ],
                false,
            )?;
            for line in state.split_terminator('\0') {
                if let Some(name) = line
                    .strip_prefix("# branch.head ")
                    .filter(|name| *name != "(detached)")
                {
                    branch = Some(name.to_owned());
                }
                if let Some(oid) = line
                    .strip_prefix("# branch.oid ")
                    .filter(|s| *s != "(initial)")
                {
                    head = Some(oid.to_owned());
                }
                if line.starts_with("# branch.upstream ") {
                    upstream = true;
                }
                if let Some(delta) = line
                    .strip_prefix("# branch.ab +")
                    .and_then(|v| v.split_once(" -"))
                {
                    ahead = delta.0.parse().map_err(|_| Fault::Unavailable)?;
                    behind = delta.1.parse().map_err(|_| Fault::Unavailable)?;
                }
            }
            let mut args = vec![
                "diff",
                "--numstat",
                "-z",
                "--relative",
                "--no-renames",
                "--no-ext-diff",
                "--no-textconv",
                "--ignore-submodules=all",
            ];
            args.push(if head.is_some() { "HEAD" } else { "--cached" });
            args.extend(["--", "."]);
            self.run(&args, false)?
        } else {
            String::new()
        };
        if options.omit_result {
            return Ok(json!({"omitted":true}));
        }
        let tree = working_tree(options, &data)?;
        let mut local = json!({
            "isRepo":repo,"hasPrimaryRemote":primary.remote.is_some(),
            "isDefaultRef":branch.as_deref().is_some_and(|name|primary.preferred(name)),
            "refName":branch,"hasWorkingTreeChanges":tree["fileCount"]!=0,"workingTree":tree
        });
        if let Some(head) = head {
            local["headSha"] = json!(head);
        }
        let remote =
            json!({"hasUpstream":upstream,"aheadCount":ahead,"behindCount":behind,"pr":null});
        if method == Method::SubscribeStatus {
            Ok(
                json!({"_tag":"snapshot","local":local,"remote":(options.include_remote!=Some(false)).then_some(remote)}),
            )
        } else {
            if let (Some(status), Value::Object(fields)) = (local.as_object_mut(), remote) {
                status.extend(fields);
            }
            Ok(local)
        }
    }
}

fn working_tree(options: &Options, data: &str) -> Result<Value, Fault> {
    use base64::{Engine as _, prelude::BASE64_URL_SAFE_NO_PAD};
    use sha2::{Digest, Sha256};
    let digest = BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(data.as_bytes()));
    let count = data.as_bytes().iter().filter(|&&b| b == 0).count();
    let omitted = options.omit_working_tree_files || count > 4096;
    let mut files = Vec::new();
    let (mut added, mut removed) = (0u64, 0u64);
    for line in data.split_terminator('\0') {
        let mut parts = line.splitn(3, '\t');
        let count = |v: Option<&str>| match v {
            Some("-") => Ok(0u64),
            Some(n) => n.parse::<u64>().map_err(|_| Fault::Unavailable),
            None => Err(Fault::Unavailable),
        };
        let insertions = count(parts.next())?;
        let deletions = count(parts.next())?;
        let path = parts.next().ok_or(Fault::Unavailable)?;
        if path.starts_with('/') || path.split('/').any(|c| matches!(c, "" | "." | "..")) {
            return Err(Fault::Stale);
        }
        added = added.checked_add(insertions).ok_or(Fault::Unavailable)?;
        removed = removed.checked_add(deletions).ok_or(Fault::Unavailable)?;

        if !omitted {
            files.push(json!({"path":path,"insertions":insertions,"deletions":deletions}));
        }
    }
    Ok(
        json!({"rootPath":options.cwd,"files":files,"filesDigest":digest,"fileCount":count,"filesOmitted":omitted,
                "insertions":added,"deletions":removed}),
    )
}
