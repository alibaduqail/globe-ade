//! Whether things move. Globe follows the system, and people who can't or don't
//! want to change that for every app can ask for less motion here alone.
use gpui::App;
use gpui_base::{ReduceMotionPreference, set_reduce_motion_preference};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Motion {
    /// As the system says. On Linux the desktop has to pass its setting on.
    #[default]
    System,
    Reduced,
}

impl Motion {
    /// Also for the parts of the libraries that move.
    pub fn choose(self, cx: &mut App) {
        let preference = match self {
            Self::System => ReduceMotionPreference::System,
            Self::Reduced => ReduceMotionPreference::Reduce,
        };
        set_reduce_motion_preference(preference, cx);
    }
}

/// Whether the user asked for less motion, here or in the system's settings.
pub(crate) fn reduce_motion(cx: &App) -> bool {
    cx.reduce_motion()
}

/// Asks the system again. True if the windows need to be drawn again.
pub(crate) fn look_again(cx: &mut App) -> bool {
    let before = reduce_motion(cx);
    gpui_base::apply_system_reduce_motion(cx);
    reduce_motion(cx) != before
}
