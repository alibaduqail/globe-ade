use crate::theme::Theme;
use gpui::{ScrollEvent, TouchPhase, px};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub root: PathBuf,
    pub theme: Theme,
}

impl Project {
    pub fn name(&self) -> String {
        self.root
            .file_name()
            .unwrap_or(self.root.as_os_str())
            .to_string_lossy()
            .replace(['\n', '\r'], " ")
    }
}

#[derive(Default, Serialize, Deserialize)]
pub struct Settings {
    pub projects: Vec<Project>,
    pub active: usize,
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
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent)?;
        }
        let temp = file.with_extension(format!("{}.tmp", std::process::id()));
        fs::write(&temp, serde_json::to_vec_pretty(self)?)?;
        fs::rename(temp, file)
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
    // most one space per gesture, and leave vertical motion entirely to Flow.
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
    use super::{Intent, Project, Settings, Swipe, Theme};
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
    fn settings_restore_per_folder_colors_and_the_active_space() {
        let dir = std::env::temp_dir().join(format!("globe-prefs-{}", std::process::id()));
        let file = dir.join("spaces.json");
        let saved = Settings {
            projects: (0..2)
                .map(|i| Project {
                    root: dir.join(i.to_string()),
                    theme: Theme::for_space(i),
                })
                .collect(),
            active: 1,
        };
        saved.save(&file).unwrap();
        let read = Settings::load(&file).unwrap();
        assert_eq!(read.projects, saved.projects);
        assert_eq!(read.active, 1);
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
