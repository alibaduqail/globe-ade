use crate::{icon::Icon, models::Model, theme::Theme};
use gpui::{Pixels, ScrollEvent, TouchPhase, px};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tempfile::NamedTempFile;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub name: String,
    pub symbol: String,
    pub model: Model,
    pub environment: crate::environment::Environment,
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
}

impl Project {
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

#[derive(Serialize, Deserialize)]
pub struct Settings {
    pub projects: Vec<Project>,
    pub active: usize,
    #[serde(default)]
    pub icon: Icon,
    #[serde(default = "default_sidebar_width")]
    pub sidebar_width: Pixels,
    #[serde(default)]
    pub sidebar_collapsed: bool,
}

fn default_sidebar_width() -> Pixels {
    px(264.)
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            projects: Vec::new(),
            active: 0,
            icon: Icon::default(),
            sidebar_width: default_sidebar_width(),
            sidebar_collapsed: false,
        }
    }
}

impl Settings {
    pub fn path() -> Option<PathBuf> {
        dirs::config_dir().map(|dir| dir.join("Globe ADE").join("spaces.json"))
    }

    pub fn load(file: &Path) -> io::Result<Self> {
        let mut settings: Self = serde_json::from_slice(&fs::read(file)?)?;
        settings
            .projects
            .retain(|project| project.root.is_absolute());
        settings.active = settings
            .active
            .min(settings.projects.len().saturating_sub(1));
        Ok(settings)
    }

    pub fn save(&self, file: &Path) -> io::Result<()> {
        let directory = file.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(directory)?;
        // Only the owner can read this file. It can hold tokens in environment variables.
        let mut temp = NamedTempFile::new_in(directory)?;
        temp.write_all(&serde_json::to_vec_pretty(self)?)?;
        temp.persist(file)?;
        Ok(())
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
    use super::{Icon, Intent, Project, Settings, Swipe, Theme};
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
                    used_ms: i as u64,
                })
                .collect(),
            active: 1,
            icon: Icon::ALL[1],
            sidebar_width: px(366.),
            sidebar_collapsed: true,
        };
        saved.save(&file).unwrap();
        let read = Settings::load(&file).unwrap();
        assert_eq!(read.projects, saved.projects);
        assert_eq!(read.active, 1);
        assert_eq!(read.icon, saved.icon);
        assert_eq!(read.sidebar_width, saved.sidebar_width);
        assert!(read.sidebar_collapsed);

        let mut legacy = serde_json::to_value(&saved).unwrap();
        for project in legacy["projects"].as_array_mut().unwrap() {
            project.as_object_mut().unwrap().remove("profile");
            project.as_object_mut().unwrap().remove("used_ms");
        }
        legacy.as_object_mut().unwrap().remove("icon");
        legacy.as_object_mut().unwrap().remove("sidebar_width");
        legacy.as_object_mut().unwrap().remove("sidebar_collapsed");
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
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
