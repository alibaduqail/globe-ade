use crate::{
    accounts::Provider, history::Record, icon::Icon, models::Model, motion::Motion,
    placement::Placement, saved_file, text_size::TextSize, theme::Theme,
};
use globe_core::runtime::{Own, Permissions};
use globe_engine::{board::Team, thread::WorkspaceChoice};
use gpui::{BackgroundExecutor, Pixels, ScrollDelta, ScrollEvent, TouchPhase, px};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

/// The two values shared by t3.json and the native project override. Saved
/// threads use their own wire format and keep the choice they started with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ThreadEnvMode {
    Local,
    Worktree,
}

impl ThreadEnvMode {
    fn choice(self) -> WorkspaceChoice {
        match self {
            Self::Local => WorkspaceChoice::Project,
            Self::Worktree => WorkspaceChoice::NewWorktree,
        }
    }
}

/// Read once on project open. Only the personal override belongs in spaces.json.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum InheritedWorkspace {
    #[default]
    BuiltIn,
    Environment(ThreadEnvMode),
    File(ThreadEnvMode),
    Unavailable(&'static str),
}

impl InheritedWorkspace {
    pub(crate) fn with_environment(self, mode: Option<ThreadEnvMode>) -> Self {
        mode.map_or(self, Self::Environment)
    }

    pub(crate) fn choice(self) -> WorkspaceChoice {
        match self {
            Self::Environment(mode) | Self::File(mode) => mode.choice(),
            Self::BuiltIn | Self::Unavailable(_) => WorkspaceChoice::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    #[serde(skip_serializing_if = "BoardSettings::unused")]
    pub(crate) board: BoardSettings,
    pub name: String,
    pub symbol: String,
    pub model: Model,
    #[serde(
        rename = "defaultThreadEnvMode",
        skip_serializing_if = "Option::is_none"
    )]
    pub(crate) workspace: Option<ThreadEnvMode>,
    #[serde(skip)]
    pub(crate) inherited_workspace: InheritedWorkspace,
    #[serde(skip)]
    pub(crate) environment_workspace: Option<ThreadEnvMode>,
    #[serde(rename = "trackedRepositories", skip_serializing_if = "Vec::is_empty")]
    pub(crate) tracked_repositories: Vec<PathBuf>,
    #[serde(rename = "agentRepositories", skip_serializing_if = "Vec::is_empty")]
    pub(crate) agent_repositories: Vec<globe_core::runtime::repositories::Approval>,
    #[serde(rename = "sharedRepositories", skip_serializing_if = "Vec::is_empty")]
    pub(crate) shared_repositories: Vec<globe_core::runtime::repositories::SharedRepository>,
    /// What a new thread may do without asking.
    #[serde(skip_serializing_if = "is_manual")]
    pub permissions: Permissions,
    pub environment: crate::environment::Environment,
}

impl Default for Profile {
    fn default() -> Self {
        let policy = globe_core::policy::current();
        Self {
            name: String::new(),
            symbol: String::new(),
            model: Model::default(),
            board: BoardSettings::default(),
            workspace: None,
            inherited_workspace: InheritedWorkspace::default(),
            environment_workspace: None,
            tracked_repositories: Vec::new(),
            agent_repositories: Vec::new(),
            shared_repositories: Vec::new(),
            permissions: if policy.default_locked() {
                Permissions::Manual
            } else {
                policy.runtime_default(None)
            },
            environment: Default::default(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct BoardSettings {
    pub opened: bool,
    pub team: Option<Team>,
    pub seen: u64,
    /// Zero is Main chat. The other keys are task numbers.
    pub drafts: BTreeMap<u64, String>,
}

impl BoardSettings {
    fn unused(&self) -> bool {
        self == &Self::default()
    }
}

impl Profile {
    pub(crate) fn workspace_source(&self) -> InheritedWorkspace {
        self.inherited_workspace
            .with_environment(self.environment_workspace)
    }

    pub(crate) fn starting_workspace(&self) -> WorkspaceChoice {
        self.workspace
            .map_or_else(|| self.workspace_source().choice(), ThreadEnvMode::choice)
    }

    /// What a new thread runs with. That is [`Profile::permissions`] where the model can
    /// do it, and never what each thread asks for itself.
    pub fn starts_on(&self) -> Permissions {
        self.starts_on_for(self.model.provider)
    }

    pub(crate) fn starts_on_for(&self, provider: Provider) -> Permissions {
        starts_on(
            globe_core::policy::current().runtime_default(Some(self.permissions)),
            provider,
        )
    }
}

pub fn starts_on(chosen: Permissions, provider: Provider) -> Permissions {
    match chosen {
        _ if provider == Provider::Acp => Permissions::Manual,
        Permissions::Bypass => Permissions::Manual,
        chosen if chosen.only_claude() && provider == Provider::Codex => Permissions::Manual,
        chosen => chosen,
    }
}

fn is_manual(permissions: &Permissions) -> bool {
    *permissions == Permissions::Manual && globe_core::policy::current().default_mode().is_none()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub root: PathBuf,
    pub theme: Theme,
    #[serde(default)]
    pub profile: Profile,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_thread: Option<String>,
    #[serde(default, skip_serializing_if = "crate::groups::ThreadGroups::is_empty")]
    pub groups: crate::groups::ThreadGroups,
    /// Thread IDs hidden in the all-projects inbox until they need attention.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub snoozed: BTreeSet<String>,
    /// When the space was last in use, in milliseconds since 1970.
    #[serde(default)]
    pub used_ms: u64,
    /// Whether agents here get the project's own `CLAUDE.md` or `AGENTS.md`. None
    /// until the user has said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<bool>,
}

impl Project {
    /// Read both the original Globe and Connect project layouts. Only a saved
    /// project needs an upgrade. New projects can still inherit t3.json.
    fn read(
        mut saved: serde_json::Value,
        legacy: bool,
        intact: &mut bool,
    ) -> serde_json::Result<Self> {
        use serde_json::Value;
        let old_board = saved["profile"].get("board").is_none();
        let team = if old_board {
            "/profile/team"
        } else {
            "/profile/board/team"
        };
        let team = saved.pointer_mut(team).map(Value::take);
        let seen = saved.get_mut("seen").map(Value::take);
        let drafts = saved.get_mut("drafts").map(Value::take);
        let pin_workspace = legacy && saved["profile"].get("defaultThreadEnvMode").is_none();
        let manual = legacy && saved["profile"].get("permissions").is_none();
        let mut project: Self = serde_json::from_value(saved)?;
        if pin_workspace {
            project.profile.workspace = Some(ThreadEnvMode::Worktree);
        }
        if manual {
            project.profile.permissions = Permissions::Manual;
        }
        let board = &mut project.profile.board;
        if old_board {
            if let Some(seen) = seen {
                board.seen = serde_json::from_value(seen)?;
            }
            if let Some(drafts) = drafts {
                board.drafts = serde_json::from_value(drafts)?;
            }
            board.opened = board.seen > 0 || !board.drafts.is_empty();
        }
        if let Some(team) = team {
            match serde_json::from_value::<Option<Team>>(team) {
                Ok(team) => {
                    board.opened |= old_board && team.is_some();
                    board.team = team;
                }
                Err(_) => {
                    // Keep the project and make a private copy of the unreadable team.
                    *intact = false;
                    board.opened = false;
                }
            }
        }
        Ok(project)
    }

    pub(crate) fn team(&self) -> Team {
        self.profile.board.team.clone().unwrap_or_else(|| {
            let mut team = Team::default();
            let model = &self.profile.model;
            if model.provider != Provider::Acp && model.backend.is_none() {
                team.main.model = model.clone();
            }
            team
        })
    }

    /// An empty thread here, on what the space starts its threads on.
    pub fn new_thread(&self) -> Record {
        let mut record =
            Record::new_in_workspace(self.root.clone(), self.profile.starting_workspace());
        record.permissions = self.profile.starts_on();
        record.started_on = record.permissions;
        record
    }

    pub fn name(&self) -> String {
        match self.profile.name.trim() {
            "" => self.folder_name(),
            name => name.replace(['\n', '\r'], " "),
        }
    }

    pub fn folder_name(&self) -> String {
        self.root
            .file_name()
            .unwrap_or(self.root.as_os_str())
            .to_string_lossy()
            .replace(['\n', '\r'], " ")
    }
}

/// What this computer remembers of a space on another one. Its colors, name and
/// model are those of the other computer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Elsewhere {
    /// The computer's id on the device list.
    pub computer: String,
    /// What stands for the space's folder here.
    pub root: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_thread: Option<String>,
    #[serde(default, skip_serializing_if = "crate::groups::ThreadGroups::is_empty")]
    pub groups: crate::groups::ThreadGroups,
    #[serde(default)]
    pub used_ms: u64,
}

#[derive(Serialize, Deserialize)]
pub struct Settings {
    pub projects: Vec<Project>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub elsewhere: Vec<Elsewhere>,
    /// A Connect profile can still have the board name here until the host takes it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub username: String,
    /// Null means Inherit. Older Globe settings had no workspace preference at all.
    #[serde(default, rename = "defaultThreadEnvMode")]
    pub(crate) workspace: Option<ThreadEnvMode>,
    #[serde(default, rename = "threadGroupsEnabled")]
    pub(crate) thread_groups_enabled: bool,
    #[serde(default)]
    pub active: usize,
    #[serde(default)]
    pub icon: Icon,
    #[serde(default = "default_sidebar_width")]
    pub sidebar_width: Pixels,
    #[serde(default)]
    pub sidebar_collapsed: bool,
    /// Where the window was. None until it has been open once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<Placement>,
    /// Spaces the user removed, the latest last. Adding the folder again brings
    /// its settings back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<Project>,
    /// Whether to tell the user about threads while they are in another app.
    #[serde(default = "yes")]
    pub notify: bool,
    /// Whether to keep the computer awake while agents work.
    #[serde(default = "yes")]
    pub stay_awake: bool,
    #[serde(default)]
    pub text_size: TextSize,
    #[serde(default)]
    pub motion: Motion,
    #[serde(default)]
    pub(crate) activity: crate::chat::activity::Preferences,
    #[serde(default = "yes", rename = "pullRequestLinksOpenInApp")]
    pub(crate) pull_request_links_open_in_app: bool,
    #[serde(default)]
    pub(crate) popout_windows: bool,
    /// What Claude Code gets of the user's own setup.
    #[serde(default)]
    pub own: Own,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub local_agents: Vec<globe_engine::models::LocalAgent>,
    #[serde(default, skip_serializing_if = "crate::shell::SavedRoutes::is_empty")]
    pub(crate) server_routes: crate::shell::SavedRoutes,
}

fn yes() -> bool {
    true
}

fn default_sidebar_width() -> Pixels {
    px(264.)
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            projects: Vec::new(),
            elsewhere: Vec::new(),
            username: String::new(),
            workspace: None,
            thread_groups_enabled: false,
            active: 0,
            icon: Icon::default(),
            sidebar_width: default_sidebar_width(),
            sidebar_collapsed: false,
            window: None,
            removed: Vec::new(),
            notify: yes(),
            stay_awake: yes(),
            text_size: TextSize::default(),
            motion: Motion::default(),
            activity: Default::default(),
            pull_request_links_open_in_app: yes(),
            popout_windows: false,
            own: Own::default(),
            local_agents: Vec::new(),
            server_routes: Default::default(),
        }
    }
}

/// The saved spaces as found at launch.
#[derive(Default)]
pub struct Opened {
    pub settings: Settings,
    /// Nothing was saved before.
    pub first_run: bool,
    /// Why some or all of the saved spaces aren't here.
    pub damage: Option<Damage>,
}

/// A saved file that couldn’t be read in full.
pub struct Damage {
    pub file: PathBuf,
    /// How many projects were left out. `None` when nothing in the file could be read, and none
    /// when only another setting couldn’t.
    pub left_out: Option<usize>,
    /// The folders of those projects, as far as the file still names them.
    pub folders: Vec<PathBuf>,
    /// The file as it was found. Without this copy, nothing may be saved over it.
    pub copy: Option<PathBuf>,
}

/// The projects that this build can't read.
#[derive(Default)]
struct LeftOut {
    count: usize,
    folders: Vec<PathBuf>,
}

// The host accepts settings up to this size. Refuse anything it cannot save back.
const MAX_SETTINGS: u64 = 16 << 20;

fn check_settings(meta: &fs::Metadata) -> io::Result<()> {
    // Older versions saved readable 0644 files. The next save makes those private.
    if !meta.is_file()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.nlink() != 1
        || meta.mode() & 0o400 == 0
        || meta.mode() & 0o022 != 0
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    if meta.len() > MAX_SETTINGS {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

fn settings_directory(folder: &Path) -> io::Result<fs::File> {
    let directory = globe_core::workspace_files::open_root(folder)?;
    let meta = directory.metadata()?;
    if meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o022 != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(directory)
}

fn read_settings(path: &Path) -> io::Result<Vec<u8>> {
    use globe_core::workspace_files::open_file;
    let directory = settings_directory(path.parent().unwrap_or(Path::new(".")))?;
    let input = open_file(
        &directory,
        path.file_name().ok_or(io::ErrorKind::InvalidInput)?,
    )?;
    let before = input.metadata()?;
    check_settings(&before)?;
    let mut bytes = Vec::new();
    (&input).take(before.len() + 1).read_to_end(&mut bytes)?;
    let after = input.metadata()?;
    if bytes.len() as u64 != before.len() || before.modified()? != after.modified()? {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

impl Settings {
    /// Reads the saved spaces, and keeps a copy of a file that this build can’t
    /// read in full before anything replaces it.
    pub fn open(file: &Path) -> Opened {
        let damaged = |settings, left_out, folders, copy| Opened {
            settings,
            first_run: false,
            damage: Some(Damage {
                file: file.to_owned(),
                left_out,
                folders,
                copy,
            }),
        };
        let bytes = match read_settings(file) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Opened {
                    first_run: true,
                    ..Default::default()
                };
            }
            Err(error) => {
                eprintln!("Couldn’t open {}: {error}", file.display());
                return damaged(Self::default(), None, Vec::new(), None);
            }
        };
        let (settings, left_out, folders) = match Self::parse(&bytes) {
            Ok((settings, LeftOut { count: 0, .. }, true)) => {
                return Opened {
                    settings,
                    ..Default::default()
                };
            }
            Ok((settings, LeftOut { count, folders }, _)) => (settings, Some(count), folders),
            Err(error) => {
                eprintln!("Couldn’t load {}: {error}", file.display());
                (Self::default(), None, Vec::new())
            }
        };
        let copy = keep(file, &bytes)
            .inspect_err(|error| eprintln!("Couldn’t copy {}: {error}", file.display()))
            .ok();
        damaged(settings, left_out, folders, copy)
    }

    /// Reads each project and each setting on its own, so that one this build
    /// can’t read doesn’t take the others with it. Also counts the projects left
    /// out, and says whether every other setting was read.
    fn parse(bytes: &[u8]) -> serde_json::Result<(Self, LeftOut, bool)> {
        let mut saved: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(bytes)?;
        let projects = saved
            .get_mut("projects")
            .and_then(serde_json::Value::as_array_mut)
            .map(std::mem::take)
            .unwrap_or_default();
        let removed = saved
            .get_mut("removed")
            .and_then(serde_json::Value::as_array_mut)
            .map(std::mem::take)
            .unwrap_or_default();
        let fields = saved.len();
        saved.retain(|name, value| {
            let alone = serde_json::json!({"projects": [], (name.as_str()): value});
            let read = serde_json::from_value::<Self>(alone);
            if let Err(error) = &read {
                eprintln!("Couldn’t load the setting {name}: {error}");
            }
            // Without a list of projects there is nothing to keep apart.
            name == "projects" || read.is_ok()
        });
        let mut rest = saved.len() == fields;
        // The first workspace-aware builds always wrote threadGroupsEnabled,
        // even when the environment inherited its workspace and omitted the key.
        let legacy = !saved.contains_key("defaultThreadEnvMode")
            && !saved.contains_key("threadGroupsEnabled");
        let mut settings: Self = serde_json::from_value(saved.into())?;
        for project in removed {
            match Project::read(project, legacy, &mut rest) {
                Ok(project) if project.root.is_absolute() => settings.removed.push(project),
                _ => rest = false,
            }
        }
        let active = settings.active;
        let mut left_out = LeftOut::default();
        for (index, project) in projects.into_iter().enumerate() {
            let folder = project.get("root").and_then(serde_json::Value::as_str);
            let folder = folder
                .map(PathBuf::from)
                .filter(|folder| folder.is_absolute());
            match Project::read(project, legacy, &mut rest) {
                Ok(project) if project.root.is_absolute() => settings.projects.push(project),
                unread => {
                    let why = unread.err().map_or_else(
                        || "its folder is not an absolute path".to_owned(),
                        |error| error.to_string(),
                    );
                    eprintln!("Couldn’t load project {}: {why}", index + 1);
                    left_out.count += 1;
                    left_out.folders.extend(folder);
                    // The same space stays on screen.
                    if index < active {
                        settings.active -= 1;
                    }
                }
            }
        }
        settings.active = settings
            .active
            .min(settings.projects.len().saturating_sub(1));
        Ok((settings, left_out, rest))
    }

    pub fn path() -> Option<PathBuf> {
        dirs::config_dir().map(|dir| dir.join("Globe ADE").join("spaces.json"))
    }

    #[cfg(test)]
    pub fn load(file: &Path) -> io::Result<Self> {
        Ok(Self::parse(&read_settings(file)?)?.0)
    }

    pub fn save(&self, file: &Path) -> io::Result<()> {
        let directory = file.parent().unwrap_or(Path::new("."));
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(directory)?;
        let root = settings_directory(directory)?;
        let temp = saved_file::prepare(directory, |file| {
            Ok(serde_json::to_writer_pretty(file, self)?)
        })?;
        check_settings(&temp.as_file().metadata()?)?;
        let before = root.metadata()?;
        let now = directory.symlink_metadata()?;
        if (before.dev(), before.ino()) != (now.dev(), now.ino()) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        match file.symlink_metadata() {
            Ok(meta) => check_settings(&meta)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        // Written before it replaces the old file, so that a system crash can't leave neither.
        // `sync_all` also waits until a Mac's drive has emptied its cache, and quitting waits
        // for this.
        rustix::fs::fsync(temp.as_file())?;
        temp.persist(file)?;
        Ok(())
    }
}

type WriteSettings = Box<dyn FnOnce() -> io::Result<()> + Send>;

/// Writes the spaces away from the thread that draws, because a busy disk can
/// take its time. Only the newest state counts, so one that waits is replaced.
pub struct Saver {
    waiting: Arc<Mutex<Option<WriteSettings>>>,
    /// Serialize writes and retain the latest failure even if its notice is dismissed.
    writing: Arc<Mutex<bool>>,
    executor: BackgroundExecutor,
    told: async_channel::Sender<io::Result<()>>,
    /// How each write ended.
    pub outcomes: async_channel::Receiver<io::Result<()>>,
}

impl Saver {
    pub fn new(executor: BackgroundExecutor) -> Self {
        let (told, outcomes) = async_channel::unbounded();
        Self {
            waiting: Default::default(),
            writing: Default::default(),
            executor,
            told,
            outcomes,
        }
    }

    pub fn save(&self, write: impl FnOnce() -> io::Result<()> + Send + 'static) {
        *self.waiting.lock().unwrap_or_else(PoisonError::into_inner) = Some(Box::new(write));
        self.flushed().detach();
    }

    pub(crate) fn flushed(&self) -> gpui::Task<()> {
        let (waiting, writing) = (self.waiting.clone(), self.writing.clone());
        let told = self.told.clone();
        let write = async move { write_waiting(&waiting, &writing, &told) };
        self.executor.spawn(write)
    }

    /// Returns once the last state is in the file.
    pub fn finish(&self) {
        write_waiting(&self.waiting, &self.writing, &self.told);
    }

    pub(crate) fn unconfirmed(&self) -> bool {
        let Ok(failed) = self.writing.try_lock() else {
            return true;
        };
        *failed
            || self
                .waiting
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_some()
    }
}

fn write_waiting(
    waiting: &Mutex<Option<WriteSettings>>,
    writing: &Mutex<bool>,
    told: &async_channel::Sender<io::Result<()>>,
) {
    let mut failed = writing.lock().unwrap_or_else(PoisonError::into_inner);
    let next = waiting
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    if let Some(write) = next {
        let result = write();
        *failed = result.is_err();
        let _ = told.try_send(result);
    }
}

/// Copies a saved file to a name beside it that no earlier copy has.
fn keep(file: &Path, bytes: &[u8]) -> io::Result<PathBuf> {
    let directory = file.parent().unwrap_or(Path::new("."));
    let mut temp = saved_file::prepare(directory, |file| file.write_all(bytes))?;
    temp.as_file().sync_all()?;
    let mut number = 1;
    loop {
        let copy = file.with_file_name(format!("spaces-unreadable-{number}.json"));
        // Every launch finds the same file until something saves over it.
        if read_settings(&copy).is_ok_and(|earlier| earlier == bytes) {
            return Ok(copy);
        }
        match temp.persist_noclobber(&copy) {
            Ok(_) => return Ok(copy),
            Err(taken) if taken.error.kind() == io::ErrorKind::AlreadyExists => temp = taken.file,
            Err(failed) => return Err(failed.error),
        }
        number += 1;
    }
}

#[derive(Default)]
pub struct Swipe {
    last: Option<Instant>,
    axis: Axis,
}
#[derive(Default)]
enum Axis {
    #[default]
    Undecided,
    Globe,
    Vertical,
    Horizontal(f32),
    Committed,
}

pub enum Intent {
    Pass,
    Rotate,
    Preview(f32),
    Switch(isize),
    Consume,
}

impl Swipe {
    /// How far a scroll moved. GPUI triples what a touchpad reports on Linux, where
    /// a short brush would otherwise switch the space.
    pub fn distance(delta: ScrollDelta, linux: bool) -> ScrollDelta {
        match delta {
            ScrollDelta::Pixels(by) if linux => ScrollDelta::Pixels(by / 3.),
            delta => delta,
        }
    }

    // macOS can send phase-less momentum after the finger lifts. Commit at
    // most one space per gesture, and leave vertical motion entirely to the page.
    pub fn feed(&mut self, e: &ScrollEvent, now: Instant, over_globe: bool) -> Intent {
        if e.modifiers.platform || e.modifiers.control || e.modifiers.alt {
            return Intent::Pass;
        }
        if e.touch_phase == TouchPhase::Started
            || self
                .last
                .is_none_or(|last| now.saturating_duration_since(last) > Duration::from_millis(220))
        {
            self.axis = if over_globe {
                Axis::Globe
            } else {
                Axis::Undecided
            };
        }
        self.last = Some(now);
        // Lock the gesture to the view where it began, even if the cursor
        // crosses the sidebar. After lift, Globe replaces the macOS momentum.
        if matches!(self.axis, Axis::Globe) {
            if matches!(e.touch_phase, TouchPhase::Ended | TouchPhase::Cancelled) {
                self.axis = Axis::Committed;
            }
            return Intent::Rotate;
        }
        if matches!(e.touch_phase, TouchPhase::Ended | TouchPhase::Cancelled) {
            return if matches!(self.axis, Axis::Horizontal(_) | Axis::Committed) {
                self.axis = Axis::Committed;
                Intent::Consume
            } else {
                Intent::Pass
            };
        }
        let delta = e.delta.pixel_delta(px(24.));
        let (x, y) = (f32::from(delta.x), f32::from(delta.y));
        if matches!(self.axis, Axis::Undecided) {
            if x.abs().max(y.abs()) < 0.5 {
                return Intent::Pass;
            }
            self.axis = if x.abs() > 1.35 * y.abs() {
                Axis::Horizontal(0.)
            } else {
                Axis::Vertical
            };
        }
        match &mut self.axis {
            Axis::Horizontal(amount) => {
                *amount += x;
                if amount.abs() >= 84. {
                    let direction = if *amount < 0. { 1 } else { -1 };
                    self.axis = Axis::Committed;
                    Intent::Switch(direction)
                } else {
                    Intent::Preview(*amount)
                }
            }
            Axis::Committed => Intent::Consume,
            _ => Intent::Pass,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Icon, InheritedWorkspace, Intent, Profile, Project, Saver, Settings, Swipe, Theme,
        ThreadEnvMode, WorkspaceChoice,
    };
    use gpui::{ScrollDelta, ScrollEvent, TouchPhase, point, px};
    use std::time::Instant;
    #[test]
    fn project_workspace_precedence_and_only_the_user_override_round_trips() {
        let mut profile: Profile = serde_json::from_str("{}").unwrap();
        assert_eq!(profile.starting_workspace(), WorkspaceChoice::NewWorktree);
        profile.inherited_workspace = InheritedWorkspace::File(ThreadEnvMode::Local);
        assert_eq!(profile.starting_workspace(), WorkspaceChoice::Project);
        profile.environment_workspace = Some(ThreadEnvMode::Worktree);
        assert_eq!(profile.starting_workspace(), WorkspaceChoice::NewWorktree);
        profile.workspace = Some(ThreadEnvMode::Local);
        assert_eq!(profile.starting_workspace(), WorkspaceChoice::Project);
        profile.workspace = None;
        profile.environment_workspace = None;
        assert_eq!(profile.starting_workspace(), WorkspaceChoice::Project);
        let inherited = serde_json::to_value(&profile).unwrap();
        assert!(inherited.get("defaultThreadEnvMode").is_none());
        assert!(inherited.get("inherited_workspace").is_none());
        for (mode, name, choice) in [
            (ThreadEnvMode::Local, "local", WorkspaceChoice::Project),
            (
                ThreadEnvMode::Worktree,
                "worktree",
                WorkspaceChoice::NewWorktree,
            ),
        ] {
            profile.workspace = Some(mode);
            let encoded = serde_json::to_value(&profile).unwrap();
            assert_eq!(encoded["defaultThreadEnvMode"], name);
            let mut restored: Profile = serde_json::from_value(encoded).unwrap();
            assert_eq!(restored.inherited_workspace, InheritedWorkspace::BuiltIn);
            restored.inherited_workspace =
                InheritedWorkspace::File(if mode == ThreadEnvMode::Local {
                    ThreadEnvMode::Worktree
                } else {
                    ThreadEnvMode::Local
                });
            assert_eq!(restored.starting_workspace(), choice);
        }
    }

    #[test]
    fn the_first_save_keeps_globe_profiles_in_both_project_lists() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("spaces.json");
        let theme = Theme::for_space(0);
        let original = serde_json::json!({
            "projects": [{
                "root": "/active", "theme": theme, "snoozed": ["thread-a"],
                "profile": {"name": "Notes", "symbol": "N", "permissions": "edits",
                    "environment": {"setup": "echo $GLOBE_PROJECT", "setup_worktrees": true}},
                "instructions": false, "last_thread": "thread-a", "used_ms": 97
            }],
            "removed": [{
                "root": "/away", "theme": theme, "snoozed": ["thread-b"],
                "profile": {"name": "Away"}
            }],
            "notify": false
        });
        std::fs::write(&file, original.to_string()).unwrap();
        let opened = Settings::open(&file);
        assert!(opened.damage.is_none());
        let saved = opened.settings;
        saved.save(&file).unwrap();
        let read = Settings::load(&file).unwrap();
        assert!(!read.notify);
        let active = &read.projects[0];
        let away = &read.removed[0];
        assert_eq!(active.name(), "Notes");
        assert_eq!(active.profile.symbol, "N");
        assert_eq!(
            active.profile.permissions,
            globe_core::runtime::Permissions::Edits
        );
        assert_eq!(active.profile.environment.setup, "echo $GLOBE_PROJECT");
        assert!(active.profile.environment.setup_worktrees);
        assert_eq!(active.last_thread.as_deref(), Some("thread-a"));
        assert_eq!(active.instructions, Some(false));
        assert_eq!(active.used_ms, 97);
        assert_eq!(away.name(), "Away");
        assert_eq!(
            away.profile.permissions,
            globe_core::runtime::Permissions::Manual
        );
        for (project, id) in [(active, "thread-a"), (away, "thread-b")] {
            assert_eq!(project.snoozed, [id.to_owned()].into());
            assert_eq!(project.profile.workspace, Some(ThreadEnvMode::Worktree));
        }
    }

    #[test]
    fn connect_board_drafts_and_remote_projects_survive_a_save_and_restart() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("spaces.json");
        let theme = Theme::for_space(0);
        let saved = serde_json::json!({
            "projects": [{"root": "/notes", "theme": theme, "seen": 15,
                "profile": {"team": {"seats": [{"name": "builder"}], "turns": 8,
                    "cloud": [{"assistant": "remote-agent", "maker": "chatgpt",
                        "name": "guide", "title": "Guide"}]}},
                "drafts": {"0": "Main chat", "3": "Half a thought"}}],
            "removed": [{"root": "/away", "theme": theme,
                "seen": 7, "drafts": {"4": "Still here"}}],
            "elsewhere": [{"computer": "desk", "root": "/other", "last_thread": "remote",
                "used_ms": 73, "groups": [["a", "b"]]}],
            "username": "sam"
        });
        std::fs::write(&file, saved.to_string()).unwrap();
        let opened = Settings::open(&file);
        assert!(opened.damage.is_none());
        opened.settings.save(&file).unwrap();
        let read = Settings::load(&file).unwrap();
        assert_eq!(read.username, "sam");
        assert_eq!(
            serde_json::to_value(&read.elsewhere).unwrap(),
            saved["elsewhere"]
        );
        let board = &read.projects[0].profile.board;
        assert!(board.opened);
        assert_eq!(board.seen, 15);
        assert_eq!(board.drafts[&0], "Main chat");
        assert_eq!(board.drafts[&3], "Half a thought");
        assert_eq!(read.projects[0].team().seats[0].name, "builder");
        assert_eq!(read.projects[0].team().turns, 8);
        assert_eq!(read.projects[0].team().cloud[0].assistant, "remote-agent");
        let removed = &read.removed[0].profile.board;
        assert_eq!(removed.seen, 7);
        assert_eq!(removed.drafts[&4], "Still here");
    }

    #[test]
    fn an_unreadable_removed_project_does_not_erase_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("spaces.json");
        let saved = serde_json::json!({
            "projects": [],
            "removed": [
                {"root": "/bad", "theme": "other"},
                {"root": "/good", "theme": Theme::for_space(0), "snoozed": ["keep"]}
            ]
        });
        std::fs::write(&file, saved.to_string()).unwrap();
        let opened = Settings::open(&file);
        assert_eq!(opened.settings.removed.len(), 1);
        assert!(opened.settings.removed[0].snoozed.contains("keep"));
        let copy = opened.damage.unwrap().copy.unwrap();
        assert_eq!(std::fs::read_to_string(copy).unwrap(), saved.to_string());
    }

    #[test]
    fn linked_or_oversized_settings_cannot_be_adopted_or_replaced() {
        use std::{fs, os::unix::fs::symlink};
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("spaces.json");
        let other = dir.path().join("source.json");
        fs::write(&other, r#"{"projects":[]}"#).unwrap();
        let refused = || {
            let opened = Settings::open(&file);
            assert!(!opened.first_run);
            assert!(opened.damage.unwrap().copy.is_none());
            assert!(Settings::default().save(&file).is_err());
        };
        symlink(&other, &file).unwrap();
        refused();
        fs::remove_file(&file).unwrap();
        fs::hard_link(&other, &file).unwrap();
        refused();
        fs::remove_file(&file).unwrap();
        assert_eq!(fs::read_to_string(&other).unwrap(), r#"{"projects":[]}"#);
        let redirected = dir.path().join("redirected");
        symlink(dir.path(), &redirected).unwrap();
        let alias = redirected.join("source.json");
        assert!(Settings::open(&alias).damage.unwrap().copy.is_none());
        assert!(Settings::default().save(&alias).is_err());
        assert_eq!(fs::read_to_string(&other).unwrap(), r#"{"projects":[]}"#);
        let large = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        large.as_file().set_len(super::MAX_SETTINGS + 1).unwrap();
        large.persist(&file).unwrap();
        refused();
        assert_eq!(file.metadata().unwrap().len(), super::MAX_SETTINGS + 1);
    }

    #[test]
    fn a_team_this_build_cannot_read_leaves_its_project() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("spaces.json");
        let theme = serde_json::to_value(Theme::for_space(0)).unwrap();
        let saved = serde_json::json!({
            "projects": [
                {"root": "/a", "theme": theme, "profile": {"name": "Api", "team": {"seats": 4}}},
                {"root": "/b", "theme": theme, "profile": {"team": {"seats": [{"name": "builder"}]}}},
            ],
        });
        std::fs::write(&file, saved.to_string()).unwrap();
        let opened = Settings::open(&file);
        let [first, second] = &opened.settings.projects[..] else {
            panic!("both projects are there");
        };
        assert_eq!(
            (first.name(), &first.profile.board.team),
            ("Api".into(), &None)
        );
        assert_eq!(second.team().seats[0].name, "builder");
        assert_eq!(second.team().at_once, 3);
        // The team that was left out is still in the copy.
        let damage = opened.damage.unwrap();
        assert_eq!(damage.left_out, Some(0));
        let copy = std::fs::read_to_string(damage.copy.unwrap()).unwrap();
        assert_eq!(copy, saved.to_string());
    }

    #[test]
    fn one_swipe_cannot_skip_across_multiple_spaces() {
        let mut gesture = Swipe::default();
        let mut event = ScrollEvent {
            delta: ScrollDelta::Pixels(point(px(-50.), px(2.))),
            ..Default::default()
        };
        let now = Instant::now();
        assert!(matches!(
            gesture.feed(&event, now, false),
            Intent::Preview(_)
        ));
        assert!(matches!(
            gesture.feed(&event, now, false),
            Intent::Switch(1)
        ));
        event.touch_phase = TouchPhase::Ended;
        gesture.feed(&event, now, false);
        event.touch_phase = TouchPhase::Moved;
        for _ in 0..5 {
            assert!(matches!(gesture.feed(&event, now, false), Intent::Consume));
        }
        event.touch_phase = TouchPhase::Started;
        event.delta = ScrollDelta::Pixels(point(px(120.), px(-3.)));
        assert!(matches!(
            gesture.feed(&event, now, false),
            Intent::Switch(-1)
        ));
    }

    #[test]
    fn a_short_brush_on_a_linux_touchpad_stays_in_the_space() {
        let brush = ScrollDelta::Pixels(point(px(90.), px(0.)));
        let feed = |linux| {
            let event = ScrollEvent {
                delta: Swipe::distance(brush, linux),
                ..Default::default()
            };
            Swipe::default().feed(&event, Instant::now(), false)
        };
        assert!(matches!(feed(false), Intent::Switch(-1)));
        assert!(matches!(feed(true), Intent::Preview(_)));
    }

    #[gpui::test]
    fn only_the_newest_state_is_written_and_quitting_waits_for_it(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("spaces.json");
        let saver = Saver::new(cx.executor());
        let save = |width| {
            let state = Settings {
                sidebar_width: px(width),
                ..Default::default()
            };
            let path = file.clone();
            saver.save(move || state.save(&path));
        };
        save(300.);
        save(310.);
        assert!(!file.exists(), "the caller waited for the disk");
        cx.run_until_parked();
        let width = || Settings::load(&file).unwrap().sidebar_width;
        assert_eq!(width(), px(310.));
        assert_eq!(saver.outcomes.len(), 1);
        save(320.);
        saver.finish();
        assert_eq!(width(), px(320.));
        // What was scheduled before has nothing left to write.
        cx.run_until_parked();
        assert_eq!(saver.outcomes.len(), 2);
    }

    #[test]
    fn saved_settings_are_private_because_they_hold_environment_variables() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Globe ADE/spaces.json");
        Settings::default().save(&file).unwrap();
        let mode = || file.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(), 0o600);
        // An earlier version saved this file as readable by everyone.
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(Settings::open(&file).damage.is_none());
        Settings::default().save(&file).unwrap();
        assert_eq!(mode(), 0o600);
    }

    #[test]
    fn each_damaged_file_gets_its_own_private_copy_once() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("spaces.json");
        let kept = |text: &str| {
            std::fs::write(&file, text).unwrap();
            let damage = Settings::open(&file).damage.unwrap();
            assert_eq!(damage.left_out, None);
            damage.copy.unwrap()
        };
        let first = kept("{");
        // Another launch before anything saved over the file.
        assert_eq!(kept("{"), first);
        let second = kept("");
        assert_ne!(second, first);
        assert_eq!(std::fs::read(&first).unwrap(), b"{");
        assert_eq!(std::fs::read(&second).unwrap(), b"");
        for copy in [first, second] {
            let mode = copy.metadata().unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 3);
    }

    #[test]
    fn only_a_missing_file_is_a_first_run() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("spaces.json");
        let opened = Settings::open(&file);
        assert!(opened.first_run && opened.damage.is_none());
        Settings::default().save(&file).unwrap();
        let opened = Settings::open(&file);
        assert!(!opened.first_run && opened.damage.is_none());
        // A folder can be neither read nor copied.
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        let opened = Settings::open(&file);
        assert!(!opened.first_run);
        assert!(opened.damage.unwrap().copy.is_none());
    }

    #[test]
    fn a_setting_this_build_cannot_read_leaves_every_project() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("spaces.json");
        let theme = serde_json::to_value(Theme::for_space(0)).unwrap();
        let saved = serde_json::json!({
            "projects": [{"root": "/a", "theme": theme}, {"root": "/b", "theme": theme}],
            "active": 1,
            "sidebar_width": {"from": "a newer build"},
        });
        std::fs::write(&file, saved.to_string()).unwrap();
        let opened = Settings::open(&file);
        assert_eq!(opened.settings.projects.len(), 2);
        assert_eq!(opened.settings.active, 1);
        let damage = opened.damage.unwrap();
        assert_eq!(damage.left_out, Some(0));
        assert!(damage.copy.is_some());
    }

    #[test]
    fn a_project_of_a_newer_build_is_named_by_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("spaces.json");
        let theme = serde_json::to_value(Theme::for_space(0)).unwrap();
        let saved = serde_json::json!({
            "projects": [{"root": "/a", "theme": "of tomorrow"}, {"root": "/b", "theme": theme}],
        });
        std::fs::write(&file, saved.to_string()).unwrap();
        let damage = Settings::open(&file).damage.unwrap();
        assert_eq!(damage.left_out, Some(1));
        assert_eq!(damage.folders, [std::path::Path::new("/a")]);
    }

    #[test]
    fn a_project_without_an_absolute_folder_is_counted_as_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("spaces.json");
        let theme = serde_json::to_value(Theme::for_space(0)).unwrap();
        let saved = serde_json::json!({
            "projects": [{"root": "here", "theme": theme}, {"root": "/b", "theme": theme}],
            "active": 1,
        });
        std::fs::write(&file, saved.to_string()).unwrap();
        let opened = Settings::open(&file);
        assert_eq!(opened.settings.projects.len(), 1);
        assert_eq!(opened.settings.active, 0);
        let damage = opened.damage.unwrap();
        assert_eq!(damage.left_out, Some(1));
        assert!(damage.folders.is_empty());
    }

    #[test]
    fn settings_restore_per_folder_colors_and_the_active_space() {
        let dir = std::env::temp_dir().join(format!("globe-prefs-{}", std::process::id()));
        let file = dir.join("spaces.json");
        let saved = Settings {
            projects: (0..2)
                .map(|i| Project {
                    root: dir.join(i.to_string()),
                    theme: Theme::for_space(i),
                    profile: Default::default(),
                    last_thread: None,
                    groups: Default::default(),
                    snoozed: Default::default(),
                    used_ms: i as u64,
                    instructions: None,
                })
                .collect(),
            active: 1,
            icon: Icon::ALL[1],
            sidebar_width: px(366.),
            sidebar_collapsed: true,
            notify: false,
            stay_awake: false,
            thread_groups_enabled: true,
            ..Default::default()
        };
        saved.save(&file).unwrap();
        let read = Settings::load(&file).unwrap();
        assert_eq!(read.projects, saved.projects);
        assert_eq!(read.active, 1);
        assert_eq!(read.icon, saved.icon);
        assert_eq!(read.sidebar_width, saved.sidebar_width);
        assert!(read.sidebar_collapsed);
        assert!(!read.notify && !read.stay_awake);
        assert!(read.thread_groups_enabled);

        let mut legacy = serde_json::to_value(&saved).unwrap();
        let groups = "threadGroupsEnabled";
        assert_eq!(legacy[groups], true);
        legacy.as_object_mut().unwrap().remove(groups);
        for project in legacy["projects"].as_array_mut().unwrap() {
            project.as_object_mut().unwrap().remove("profile");
            project.as_object_mut().unwrap().remove("used_ms");
        }
        legacy.as_object_mut().unwrap().remove("icon");
        legacy.as_object_mut().unwrap().remove("sidebar_width");
        legacy.as_object_mut().unwrap().remove("sidebar_collapsed");
        legacy.as_object_mut().unwrap().remove("notify");
        legacy.as_object_mut().unwrap().remove("stay_awake");
        std::fs::write(&file, legacy.to_string()).unwrap();
        let mut read = Settings::load(&file).unwrap();
        assert_eq!(read.projects[1].used_ms, 0);
        read.projects[1].used_ms = 1;
        assert_eq!(read.projects, saved.projects);
        assert_eq!(read.projects[1].name(), "1");
        assert_eq!(read.active, 1);
        assert_eq!(read.icon, Icon::default());
        assert_eq!(read.sidebar_width, px(264.));
        assert!(!read.sidebar_collapsed);
        assert!(read.notify && read.stay_awake);
        assert!(!read.thread_groups_enabled);
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
