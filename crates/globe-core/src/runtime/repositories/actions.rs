//! The desktop can opt a saved action into automatic worktree runs. A project
//! file is only a source for the editor and can never supply an approval.
use super::{Identity, directory, local, profile};
use crate::{
    git::{self, Checked, Stop, Target, Workspace},
    login_shell,
    policy::{self, Capability},
    process::{Leftovers, Limit, capture},
    readable::visible,
    runtime::Permissions,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::OnceLock,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ScriptIcon {
    #[default]
    Play,
    Test,
    Lint,
    Configure,
    Build,
    Debug,
}

fn icon<'de, D: serde::Deserializer<'de>>(de: D) -> Result<ScriptIcon, D::Error> {
    let name = String::deserialize(de)?;
    ScriptIcon::deserialize(serde::de::value::StringDeserializer::<D::Error>::new(name))
}

fn preview<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<String>, D::Error> {
    let value = String::deserialize(de)?;
    let url = value.trim();
    if url.is_empty() || url.chars().any(char::is_control) {
        return Err(serde::de::Error::custom("Invalid preview URL"));
    }
    Ok(Some(url.to_owned()))
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Script {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub name: String,
    pub command: String,
    #[serde(default, deserialize_with = "icon")]
    pub icon: ScriptIcon,
    #[serde(default)]
    pub run_on_worktree_create: bool,
    #[serde(rename = "async", default = "yes")]
    pub asynchronous: bool,
    #[serde(default)]
    pub run_on_settle: bool,
    #[serde(default)]
    pub stop_on_settle: bool,
    #[serde(
        default,
        deserialize_with = "preview",
        skip_serializing_if = "Option::is_none"
    )]
    pub preview_url: Option<String>,
    #[serde(default)]
    pub auto_open_preview: bool,
}

pub const MAX_SCRIPTS: usize = 50;
pub fn variables(text: &str) -> Result<Vec<(String, String)>, String> {
    let mut seen = HashSet::new();
    let mut pairs = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let number = i + 1;
        let Some((key, value)) = line.split_once('=') else {
            return Err(format!("Line {number} needs KEY=VALUE."));
        };
        if key.is_empty()
            || !key
                .bytes()
                .enumerate()
                .all(|(i, b)| b == b'_' || b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit()))
        {
            return Err(format!("Invalid variable name on line {number}."));
        }
        if value.contains('\0') {
            return Err(format!("Remove the null character on line {number}."));
        }
        if !seen.insert(key) {
            return Err(format!("Duplicate variable name on line {number}."));
        }
        pairs.push((key.to_owned(), value.to_owned()));
    }
    Ok(pairs)
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Approval {
    project: PathBuf,
    folder: Identity,
    git: Identity,
    script: Script,
}

pub struct Prepared {
    pub folder: Checked,
    pub variables: Vec<(String, String)>,
}

impl Approval {
    pub fn new(project: &Path, script: &Script) -> Result<Self, &'static str> {
        let invalid = "Select a local Git project with a stable folder before enabling actions.";
        let root = git::checkout_root(project).ok_or(invalid)?;
        if !local(project)
            || !script.automatic()
            || script.command.trim().is_empty()
            || script.command.contains('\0')
            || visible(&script.command) != script.command
        {
            return Err("Choose a local checkout and a visible command with a worktree trigger.");
        }
        Ok(Self {
            project: project.into(),
            folder: directory(project).ok_or(invalid)?,
            git: directory(&root.join(".git")).ok_or(invalid)?,
            script: script.clone(),
        })
    }

    pub fn script(&self) -> &Script {
        &self.script
    }

    pub fn saved(store: &Path, project: &Path, script: &Script) -> Option<bool> {
        let settings = saved(store, project)?;
        Some(
            settings.actions.contains(script)
                && settings
                    .automatic
                    .iter()
                    .any(|a| a.script() == script && Self::new(project, script).as_ref() == Ok(a)),
        )
    }

    // Called on a worker immediately before launching, including after queueing.
    pub fn prepare(&self, store: &Path, target: &Target) -> Result<Prepared, String> {
        if Self::new(&target.project, &self.script).as_ref() != Ok(self) {
            return Err(
                "The project changed. Review and approve this action again in Repositories.".into(),
            );
        }
        // macOS may spell the profile through /var or /tmp. Resolve only that
        // prefix so a link inside the worktree path still fails the check.
        let profile = store
            .canonicalize()
            .map_err(|_| "Cannot locate the action profile.")?;
        let mut target = target.clone();
        if target.root.is_absolute()
            && let Ok(relative) = target.root.strip_prefix(store)
        {
            target.root = profile.join(relative);
        }
        let workspace = Workspace::Worktree(target.clone());
        let folder = workspace.check()?;
        let path = workspace.path();
        if folder.branch() != Some(&target.tree.branch)
            || path.canonicalize().as_ref().ok() != Some(&path)
        {
            return Err("The worktree changed before the action could start.".into());
        }
        let local = saved(&profile, &target.project)
            .filter(|s| s.automatic.contains(self) && s.actions.contains(self.script()))
            .ok_or("Project action approval changed before launch.")?;
        Ok(Prepared {
            folder,
            variables: worktree_variables(&target, &local.variables)?,
        })
    }
}

impl Script {
    pub fn automatic(&self) -> bool {
        self.run_on_worktree_create || self.run_on_settle
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct Local {
    actions: Vec<Script>,
    automatic: Vec<Approval>,
    variables: String,
}

fn saved(store: &Path, project: &Path) -> Option<Local> {
    Some(saved_profile(store, project)?.environment)
}

fn saved_profile(store: &Path, project: &Path) -> Option<super::Profile> {
    let store = store.canonicalize().ok()?;
    if store.starts_with(git::checkout_root(project)?) || project.starts_with(&store) {
        return None;
    }
    let profile = profile(&store, project)?;
    let local = &profile.environment;
    if local.actions.len() > MAX_SCRIPTS || local.automatic.len() > MAX_SCRIPTS {
        return None;
    }
    Some(profile)
}

pub fn worktree_variables(
    target: &Target,
    overrides: &str,
) -> Result<Vec<(String, String)>, String> {
    let mut values = variables(overrides)?;
    values.retain(|(k, _)| {
        k != "GLOBE_PROJECT" && k != "T3_PROJECT_ROOT" && !k.starts_with("T3_WORKTREE_")
    });
    let project = target.project.display().to_string();
    values.extend([
        ("GLOBE_PROJECT".into(), project.clone()),
        ("T3_PROJECT_ROOT".into(), project.clone()),
        ("T3_WORKTREE_ROOT".into(), target.root.display().to_string()),
        (
            "T3_WORKTREE_PROJECT_PATH".into(),
            target.root.join(&target.tree.subdir).display().to_string(),
        ),
        ("T3_WORKTREE_BRANCH".into(), target.tree.branch.clone()),
        (
            "T3_WORKTREE_BASE".into(),
            target.tree.base.clone().unwrap_or_default(),
        ),
        ("T3_WORKTREE_REPOSITORIES".into(), project),
    ]);
    Ok(values)
}

impl Local {
    fn blocking_setup(&self) -> impl Iterator<Item = &Approval> {
        self.actions
            .iter()
            .filter(|s| s.run_on_worktree_create && !s.asynchronous)
            .filter_map(move |s| self.automatic.iter().find(|a| a.script() == s))
    }
}

// Approval order can differ from the saved action order. Pin the whole plan,
// including private variables that must never appear in a review or receipt.
#[derive(PartialEq, Eq, Serialize)]
struct SetupPlan {
    approvals: Vec<Approval>,
    variables: String,
}

#[derive(PartialEq, Eq)]
pub struct HandoffSetup {
    plan: SetupPlan,
    checkout: OnceLock<(Target, Identity)>,
}

impl HandoffSetup {
    pub fn read(store: &Path, project: &Path) -> Result<Self, String> {
        let missing = "Handoff needs at least one approved setup action. In Repositories, give each On creation action a distinct name and approve it, or omit runSetupScript.";
        let profile = saved_profile(store, project).ok_or(missing)?;
        if profile
            .tracked_repositories
            .iter()
            .any(|path| path != project)
        {
            return Err("Worktree setup requires a single repository.".into());
        }
        let local = profile.environment;
        let mut approvals = Vec::new();
        let mut names = HashSet::new();
        let mut ids = HashSet::new();
        let mut bytes = 0;
        for script in local.actions.iter().filter(|s| s.run_on_worktree_create) {
            bytes += script.name.len() + script.command.len();
            if bytes > 32 << 10 {
                return Err("Keep setup names and commands within 32 KiB for review or omit runSetupScript.".into());
            }
            if script.name.trim().is_empty()
                || script.name.chars().any(char::is_control)
                || visible(&script.name) != script.name
                || !names.insert(&script.name)
                || script.id.as_ref().is_some_and(|id| !ids.insert(id))
            {
                return Err(missing.into());
            }
            let approval = Approval::new(project, script).map_err(|_| missing)?;
            let mut grants = local
                .automatic
                .iter()
                .filter(|a| a.script().name == script.name);
            if grants.next() != Some(&approval) || grants.next().is_some() {
                return Err(missing.into());
            }
            approvals.push(approval);
        }
        if approvals.is_empty() {
            return Err(missing.into());
        }
        variables(&local.variables)?;
        Ok(Self {
            plan: SetupPlan {
                approvals,
                variables: local.variables,
            },
            checkout: OnceLock::new(),
        })
    }

    pub fn scripts(&self) -> impl Iterator<Item = &Script> {
        self.plan.approvals.iter().map(Approval::script)
    }

    /// Only the local host and desktop compare this value. Keep it out of receipts.
    pub fn stamp(&self) -> String {
        use std::fmt::Write as _;
        let bytes = serde_json::to_vec(&self.plan)
            .expect("approved actions and variables came from a JSON profile");
        let mut stamp = String::with_capacity(64);
        for byte in Sha256::digest(bytes) {
            write!(stamp, "{byte:02x}").expect("writing to a string");
        }
        stamp
    }

    pub fn background(&self) -> impl Iterator<Item = &Approval> {
        self.plan
            .approvals
            .iter()
            .filter(|a| a.script().asynchronous)
    }

    /// Pin the new directory on the desktop worker before queueing. A replacement
    /// can keep the original .git file, branch and commit while waiting for a slot.
    pub fn pin_checkout(&self, target: &Target) -> Result<(u64, u64), String> {
        let changed = "The worktree changed before setup could start.";
        let folder = directory(&target.root).ok_or(changed)?;
        let (original, identity) = self.checkout.get_or_init(|| (target.clone(), folder));
        if target != original || folder != *identity {
            return Err(changed.into());
        }
        Ok(folder)
    }

    /// Run on a worker after a terminal slot becomes available.
    pub fn prepare_background(
        &self,
        store: &Path,
        target: &Target,
        approval: &Approval,
    ) -> Result<Prepared, String> {
        let policy = policy::current();
        policy.require(Capability::Desktop)?;
        policy.check_mode(Permissions::Bypass)?;
        if !self.background().any(|a| a == approval) {
            return Err("This background action was not approved for the handoff.".into());
        }
        let mut resolved = target.clone();
        if let Ok(relative) = target.root.strip_prefix(store) {
            resolved.root = store
                .canonicalize()
                .map_err(|_| "Cannot locate the action profile.")?
                .join(relative);
        }
        let target = &resolved;
        self.pin_checkout(target)?;
        let prepared = self.prepare(store, target, approval)?;
        self.recheck(store, &target.project)?;
        self.pin_checkout(target)?;
        Ok(prepared)
    }

    fn prepare(
        &self,
        store: &Path,
        target: &Target,
        approval: &Approval,
    ) -> Result<Prepared, String> {
        let prepared = approval.prepare(store, target)?;
        if !prepared.folder.matches_handoff(&target.root, &target.tree)
            || prepared.variables != worktree_variables(target, &self.plan.variables)?
        {
            return Err("The reviewed checkout or setup variables changed.".into());
        }
        Ok(prepared)
    }

    pub fn recheck(&self, store: &Path, project: &Path) -> Result<(), String> {
        if !Self::read(store, project).is_ok_and(|current| current.plan == self.plan) {
            return Err("The approved setup actions or their environment changed. Review setup again in Repositories.".into());
        }
        Ok(())
    }

    pub fn run(
        &self,
        store: &Path,
        target: &Target,
        stop: &Stop,
        before_launch: impl Fn() -> Result<(), String>,
    ) -> Result<(), String> {
        self.pin_checkout(target)?;
        let blocking = self
            .plan
            .approvals
            .iter()
            .filter(|a| !a.script().asynchronous);
        run_setup(store, target, stop, blocking, Some(self), || {
            before_launch()?;
            self.recheck(store, &target.project)?;
            self.pin_checkout(target).map(|_| ())
        })
    }
}

/// Run the approved blocking actions for a fresh desktop checkout.
pub fn setup(store: &Path, target: &Target, stop: &Stop) -> Result<(), String> {
    let Some(local) = saved(store, &target.project) else {
        return Ok(());
    };
    run_setup(store, target, stop, local.blocking_setup(), None, || Ok(()))
}

fn run_setup<'a>(
    store: &Path,
    target: &Target,
    stop: &Stop,
    actions: impl IntoIterator<Item = &'a Approval>,
    reviewed: Option<&HandoffSetup>,
    before_launch: impl Fn() -> Result<(), String>,
) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(600);
    for approval in actions {
        let script = approval.script();
        if stop.stopped() {
            return Err("Setup was cancelled.".into());
        }
        // The desktop can revoke permission while the engine is waiting. A
        // changed profile may be an unrelated save, so recheck this grant.
        let state = store.join("spaces.json");
        let stamp = || {
            state
                .symlink_metadata()
                .ok()
                .map(|m| (m.ino(), m.ctime(), m.ctime_nsec()))
        };
        let mut revision = stamp();
        let mut check_after = Instant::now();
        let mut revoked = false;
        let prepared = match reviewed {
            Some(plan) => plan.prepare(store, target, approval)?,
            None => approval.prepare(store, target)?,
        };
        let cwd = prepared.folder.into_path();
        let mut command = Command::new(login_shell::program());
        if let Some(vars) = login_shell::variables() {
            command.envs(vars.iter().map(|(key, value)| (key, value)));
        }
        command
            .arg("-c")
            .arg(&script.command)
            .current_dir(&cwd)
            .env("PATH", login_shell::path())
            .envs(prepared.variables)
            .env("PWD", &cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        before_launch()?;
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or("Worktree setup timed out.")?;
        let name = visible(&script.name);
        let output = capture(
            &mut command,
            remaining,
            Limit::Complete(1 << 20),
            Leftovers::Stop,
            |_| {
                if stop.stopped() {
                    return true;
                }
                if Instant::now() >= check_after {
                    check_after = Instant::now() + Duration::from_millis(250);
                    let next = stamp();
                    if next.is_none() || next != revision {
                        revision = next;
                        revoked = match reviewed {
                            Some(plan) => plan.recheck(store, &target.project).is_err(),
                            None => Approval::saved(store, &target.project, script) != Some(true),
                        };
                    }
                }
                revoked
            },
        );
        if revoked {
            if reviewed.is_some() {
                return Err("The reviewed setup changed while a command was running.".into());
            }
            return Err(format!("Approval for “{name}” was revoked during setup."));
        }
        let output = output.map_err(|e| format!("Setup action “{name}” failed. {e}"))?;
        if !output.status.success() {
            return Err(format!("Setup action “{name}” failed ({}).", output.status));
        }
    }
    Ok(())
}
