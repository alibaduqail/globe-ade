use crate::{
    accounts::Provider, history::Record, icon::Icon, models::Model, motion::Motion,
    placement::Placement, saved_file, text_size::TextSize, theme::Theme,
};
use globe_core::runtime::{Own, Permissions};
use globe_engine::board::Team;
use gpui::{BackgroundExecutor, Pixels, ScrollDelta, ScrollEvent, TouchPhase, px};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub name: String,
    pub symbol: String,
    pub model: Model,
    /// What a new thread may do without asking.
    #[serde(skip_serializing_if = "is_manual")]
    pub permissions: Permissions,
    pub environment: crate::environment::Environment,
    /// Who works on the space's board. Without one, the main agent uses the
    /// space's model and there are no seats.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub team: Option<Team>,
}

impl Profile {
    /// What a new thread runs with. That is [`Profile::permissions`] where the model can
    /// do it, and never what each thread asks for itself.
    pub fn starts_on(&self) -> Permissions {
        starts_on(self.permissions, self.model.provider)
    }
}

pub fn starts_on(chosen: Permissions, provider: Provider) -> Permissions {
    match chosen {
        Permissions::Bypass => Permissions::Manual,
        chosen if chosen.only_claude() && provider == Provider::Codex => Permissions::Manual,
        chosen => chosen,
    }
}

fn is_manual(permissions: &Permissions) -> bool {
    *permissions == Permissions::Manual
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
    /// When the space was last in use, in milliseconds since 1970.
    #[serde(default)]
    pub used_ms: u64,
    /// The user has seen every mention on the board up to this entry.
    #[serde(default)]
    pub seen: u64,
    /// Whether agents here get the project's own `CLAUDE.md` or `AGENTS.md`. None
    /// until the user has said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<bool>,
    /// Unsent text for the message board, by the number of the task whose thread
    /// it is in. 0 is Main Chat.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub drafts: BTreeMap<u64, String>,
}

impl Project {
    /// An empty thread here, on what the space starts its threads on.
    pub fn new_thread(&self) -> Record {
        let mut record = Record::new(self.root.clone());
        record.permissions = self.profile.starts_on();
        record.started_on = record.permissions;
        record
    }

    pub fn team(&self) -> Team {
        self.profile.team.clone().unwrap_or_else(|| {
            let mut team = Team::default();
            team.main.model = self.profile.model.clone();
            team
        })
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
    /// Only those of this computer, also when others are on screen.
    pub projects: Vec<Project>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub elsewhere: Vec<Elsewhere>,
    #[serde(default)]
    pub active: usize,
    #[serde(default)]
    pub icon: Icon,
    #[serde(default = "default_sidebar_width")]
    pub sidebar_width: Pixels,
    #[serde(default)]
    pub sidebar_collapsed: bool,
    /// What agents write after `@` to reach the user, as an earlier Globe kept
    /// it. The host has it now, and this goes once it took it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub username: String,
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
    /// What Claude Code gets of the user's own setup.
    #[serde(default)]
    pub own: Own,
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
            active: 0,
            icon: Icon::default(),
            sidebar_width: default_sidebar_width(),
            sidebar_collapsed: false,
            username: String::new(),
            window: None,
            removed: Vec::new(),
            notify: yes(),
            stay_awake: yes(),
            text_size: TextSize::default(),
            motion: Motion::default(),
            own: Own::default(),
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
        let bytes = match fs::read(file) {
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
        let mut settings: Self = serde_json::from_value(saved.into())?;
        let active = settings.active;
        let mut left_out = LeftOut::default();
        for (index, project) in projects.into_iter().enumerate() {
            let folder = project.get("root").and_then(serde_json::Value::as_str);
            let folder = folder
                .map(PathBuf::from)
                .filter(|folder| folder.is_absolute());
            // A team that this build can’t read must not cost the project.
            let teamless = || {
                let mut project = project.clone();
                project
                    .get_mut("profile")?
                    .as_object_mut()?
                    .remove("team")?;
                serde_json::from_value::<Project>(project).ok()
            };
            let read = serde_json::from_value::<Project>(project.clone()).or_else(|error| {
                let read = teamless().ok_or_else(|| error.to_string())?;
                eprintln!("Couldn’t load the team of project {}: {error}", index + 1);
                rest = false;
                Ok::<_, String>(read)
            });
            match read {
                Ok(project) if project.root.is_absolute() => settings.projects.push(project),
                unread => {
                    let relative = || "its folder is not an absolute path".to_owned();
                    let why = unread.err().unwrap_or_else(relative);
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
        Ok(Self::parse(&fs::read(file)?)?.0)
    }

    pub fn save(&self, file: &Path) -> io::Result<()> {
        let directory = file.parent().unwrap_or(Path::new("."));
        let temp = saved_file::prepare(directory, |file| {
            Ok(serde_json::to_writer_pretty(file, self)?)
        })?;
        // Written before it replaces the old file, so that a system crash can't leave neither.
        // `sync_all` also waits until a Mac's drive has emptied its cache, and quitting waits
        // for this.
        rustix::fs::fsync(temp.as_file())?;
        temp.persist(file)?;
        Ok(())
    }
}

/// Writes the spaces away from the thread that draws, because a busy disk can
/// take its time. Only the newest state counts, so one that waits is replaced.
pub struct Saver {
    waiting: Arc<Mutex<Option<(PathBuf, Settings)>>>,
    /// Held while a state is taken and written, which keeps them in order.
    writing: Arc<Mutex<()>>,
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

    pub fn save(&self, file: PathBuf, settings: Settings) {
        *self.waiting.lock().unwrap_or_else(PoisonError::into_inner) = Some((file, settings));
        let (waiting, writing) = (self.waiting.clone(), self.writing.clone());
        let told = self.told.clone();
        let write = async move { write_waiting(&waiting, &writing, &told) };
        self.executor.spawn(write).detach();
    }

    /// Returns once the last state is in the file.
    pub fn finish(&self) {
        write_waiting(&self.waiting, &self.writing, &self.told);
    }
}

fn write_waiting(
    waiting: &Mutex<Option<(PathBuf, Settings)>>,
    writing: &Mutex<()>,
    told: &async_channel::Sender<io::Result<()>>,
) {
    let _turn = writing.lock().unwrap_or_else(PoisonError::into_inner);
    let next = waiting
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    if let Some((file, settings)) = next {
        let _ = told.try_send(settings.save(&file));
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
        if fs::read(&copy).is_ok_and(|earlier| earlier == bytes) {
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
        // crosses the sidebar. After lift, Orbit replaces the macOS momentum.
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
    use super::{Elsewhere, Icon, Intent, Project, Saver, Settings, Swipe, Theme};
    use gpui::{ScrollDelta, ScrollEvent, TouchPhase, point, px};
    use std::time::Instant;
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
            saver.save(file.clone(), state);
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
        assert_eq!((first.name(), &first.profile.team), ("Api".into(), &None));
        assert_eq!(second.team().seats[0].name, "builder");
        assert_eq!(second.team().at_once, 3);
        // The team that was left out is still in the copy.
        let damage = opened.damage.unwrap();
        assert_eq!(damage.left_out, Some(0));
        let copy = std::fs::read_to_string(damage.copy.unwrap()).unwrap();
        assert_eq!(copy, saved.to_string());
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
            elsewhere: vec![Elsewhere {
                computer: "laptop".into(),
                root: "/dev/null/a-space".into(),
                last_thread: Some("a-thread".into()),
                groups: Default::default(),
                used_ms: 7,
            }],
            projects: (0..2)
                .map(|i| Project {
                    root: dir.join(i.to_string()),
                    theme: Theme::for_space(i),
                    profile: Default::default(),
                    last_thread: None,
                    groups: Default::default(),
                    used_ms: i as u64,
                    seen: 7,
                    instructions: None,
                    drafts: [(0, "Half a thought".into())].into(),
                })
                .collect(),
            active: 1,
            icon: Icon::ALL[1],
            sidebar_width: px(366.),
            sidebar_collapsed: true,
            username: "sam".into(),
            notify: false,
            stay_awake: false,
            ..Default::default()
        };
        saved.save(&file).unwrap();
        let read = Settings::load(&file).unwrap();
        assert_eq!(read.projects, saved.projects);
        assert_eq!(read.elsewhere, saved.elsewhere);
        assert_eq!(read.active, 1);
        assert_eq!(read.icon, saved.icon);
        assert_eq!(read.sidebar_width, saved.sidebar_width);
        assert!(read.sidebar_collapsed);
        assert_eq!(read.username, "sam");
        assert!(!read.notify && !read.stay_awake);

        let mut legacy = serde_json::to_value(&saved).unwrap();
        for project in legacy["projects"].as_array_mut().unwrap() {
            project.as_object_mut().unwrap().remove("profile");
            project.as_object_mut().unwrap().remove("used_ms");
            project.as_object_mut().unwrap().remove("seen");
        }
        legacy.as_object_mut().unwrap().remove("username");
        legacy.as_object_mut().unwrap().remove("icon");
        legacy.as_object_mut().unwrap().remove("sidebar_width");
        legacy.as_object_mut().unwrap().remove("sidebar_collapsed");
        legacy.as_object_mut().unwrap().remove("notify");
        legacy.as_object_mut().unwrap().remove("stay_awake");
        std::fs::write(&file, legacy.to_string()).unwrap();
        let mut read = Settings::load(&file).unwrap();
        assert_eq!((read.projects[1].used_ms, read.projects[1].seen), (0, 0));
        assert_eq!(read.username, "");
        read.projects[1].used_ms = 1;
        for project in &mut read.projects {
            project.seen = 7;
        }
        assert_eq!(read.projects, saved.projects);
        assert_eq!(read.projects[1].name(), "1");
        assert_eq!(read.active, 1);
        assert_eq!(read.icon, Icon::default());
        assert_eq!(read.sidebar_width, px(264.));
        assert!(!read.sidebar_collapsed);
        assert!(read.notify && read.stay_awake);
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
