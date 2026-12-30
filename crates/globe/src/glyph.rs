//! The line icons of the app, by name. They share one grid of 16 and one weight of
//! line, so that any two of them look alike side by side. A letter such as ⚙ can't
//! do that: each font draws its own, and some have none.
//!
//! Draw one at 16 in what is read and at 18 in the sidebar. The marks of a thread's
//! state are filled, so that they stand out, and stay in `assets/status`.
use gpui::{prelude::*, *};

/// A line icon.
#[derive(Clone, Copy)]
pub(crate) struct Glyph(&'static [u8]);

impl Glyph {
    /// It takes its colour here, because an image without one doesn't show, and
    /// doesn't follow the text around it.
    pub fn draw(self, size: impl Clone + Into<Length>, colour: impl Into<Hsla>) -> Svg {
        let icon = svg().data(self.0).size(size);
        icon.flex_shrink_0().text_color(colour.into())
    }
}

/// An icon from the path of its lines, and one for the parts that are filled.
macro_rules! line {
    ($lines:literal) => {
        line!($lines, "")
    };
    ($lines:literal, $filled:literal) => {
        Glyph(
            concat!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><path fill="none" stroke="black" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round" d=""#,
                $lines,
                r#""/><path d=""#,
                $filled,
                r#""/></svg>"#
            )
            .as_bytes(),
        )
    };
}

// Signs.
pub(crate) const PLUS: Glyph = line!("M8 3.2v9.6M3.2 8h9.6");
pub(crate) const MINUS: Glyph = line!("M3.2 8h9.6");
pub(crate) const CLOSE: Glyph = line!("M4.4 4.4l7.2 7.2M11.6 4.4l-7.2 7.2");
pub(crate) const CHECK: Glyph = line!("M3.3 8.5l3.1 3.1 6.3-7");
pub(crate) const UP: Glyph = line!("M8 13V3M4 7l4-4 4 4");
pub(crate) const DOWN: Glyph = line!("M8 3v10M4 9l4 4 4-4");
/// Leads out of what is on screen.
pub(crate) const AWAY: Glyph = line!("M4.8 11.2l6.4-6.4M5.6 4.8h5.6v5.6");
/// Opens a menu, or marks a part that is open.
pub(crate) const OPEN: Glyph = line!("M4.5 6.3L8 9.8l3.5-3.5");
/// Marks a part that can be opened.
pub(crate) const CLOSED: Glyph = line!("M6.3 4.5L9.8 8l-3.5 3.5");
pub(crate) const SEARCH: Glyph =
    line!("M7 2.3a4.7 4.7 0 1 1 0 9.4a4.7 4.7 0 0 1 0-9.4zM10.4 10.4l3.3 3.3");

pub(crate) const FILTER: Glyph = line!("M1.8 3.5h12.4M4 8h8M6.5 12.5h3");
pub(crate) const FOLDER_PLUS: Glyph = line!(
    "M2.8 2.6h3.1l1.9 2h5.4a1.3 1.3 0 0 1 1.3 1.3v6.2a1.3 1.3 0 0 1-1.3 1.3H2.8a1.3 1.3 0 0 1-1.3-1.3V3.9a1.3 1.3 0 0 1 1.3-1.3zM6 9h4M8 7v4"
);
pub(crate) const COMPOSE: Glyph = line!(
    "M7 2.4H3.7A1.7 1.7 0 0 0 2 4.1v8.2A1.7 1.7 0 0 0 3.7 14h8.2a1.7 1.7 0 0 0 1.7-1.7V9M6 10l.6-2.7 5.2-5.2a1.5 1.5 0 0 1 2.1 2.1l-5.2 5.2z"
);

// Choices. The first two take one of several, the others any number.
pub(crate) const ONE: Glyph = line!("M8 2.5a5.5 5.5 0 1 1 0 11a5.5 5.5 0 0 1 0-11z");
pub(crate) const ONE_CHOSEN: Glyph = line!(
    "M8 2.5a5.5 5.5 0 1 1 0 11a5.5 5.5 0 0 1 0-11z",
    "M8 5.4a2.6 2.6 0 1 1 0 5.2a2.6 2.6 0 0 1 0-5.2z"
);
pub(crate) const BOX: Glyph = line!(
    "M5.2 2.7h5.6a2.5 2.5 0 0 1 2.5 2.5v5.6a2.5 2.5 0 0 1-2.5 2.5H5.2a2.5 2.5 0 0 1-2.5-2.5V5.2a2.5 2.5 0 0 1 2.5-2.5z"
);
pub(crate) const BOX_CHOSEN: Glyph = line!(
    "M5.2 2.7h5.6a2.5 2.5 0 0 1 2.5 2.5v5.6a2.5 2.5 0 0 1-2.5 2.5H5.2a2.5 2.5 0 0 1-2.5-2.5V5.2a2.5 2.5 0 0 1 2.5-2.5zM5.5 8.2l1.8 1.8 3.3-3.7"
);

// The window.
pub(crate) const SETTINGS: Glyph = line!(
    "M6.8 3.2L7 1.7L9 1.7L9.2 3.2L10.5 3.8L11.8 2.8L13.2 4.2L12.2 5.5L12.8 6.8L14.3 7L14.3 9L12.8 9.2L12.2 10.5L13.2 11.8L11.8 13.2L10.5 12.2L9.2 12.8L9 14.3L7 14.3L6.8 12.8L5.5 12.2L4.2 13.2L2.8 11.8L3.8 10.5L3.2 9.2L1.7 9L1.7 7L3.2 6.8L3.8 5.5L2.8 4.2L4.2 2.8L5.5 3.8zM8 5.9a2.1 2.1 0 1 1 0 4.2a2.1 2.1 0 0 1 0-4.2z"
);
/// Files that are linked across a globe.
pub(crate) const GRAPH: Glyph = line!(
    "M8 1.9a6.1 6.1 0 1 1 0 12.2a6.1 6.1 0 0 1 0-12.2zM4.9 6.7l5.7-1.5M4.9 6.7l4.5 4.2M10.6 5.2L9.4 10.9",
    "M4.9 5.3a1.4 1.4 0 1 1 0 2.8a1.4 1.4 0 0 1 0-2.8zM10.6 3.9a1.3 1.3 0 1 1 0 2.6a1.3 1.3 0 0 1 0-2.6zM9.4 9.6a1.3 1.3 0 1 1 0 2.6a1.3 1.3 0 0 1 0-2.6z"
);
pub(crate) const SIDEBAR: Glyph = line!(
    "M3.9 2.8h8.2a2.3 2.3 0 0 1 2.3 2.3v5.8a2.3 2.3 0 0 1-2.3 2.3H3.9a2.3 2.3 0 0 1-2.3-2.3V5.1a2.3 2.3 0 0 1 2.3-2.3zM6 2.8v10.4"
);
pub(crate) const SPLIT: Glyph = line!(
    "M3.9 2.8h8.2a2.3 2.3 0 0 1 2.3 2.3v5.8a2.3 2.3 0 0 1-2.3 2.3H3.9a2.3 2.3 0 0 1-2.3-2.3V5.1a2.3 2.3 0 0 1 2.3-2.3zM8 2.8v10.4"
);

// The pages of Settings.
pub(crate) const CLOCK: Glyph =
    line!("M8 1.9a6.1 6.1 0 1 1 0 12.2a6.1 6.1 0 0 1 0-12.2zM8 4.4V8l2.7 1.6");
#[cfg(target_os = "macos")]
pub(crate) const MICROPHONE: Glyph = line!(
    "M5.8 3.8a2.2 2.2 0 1 1 4.4 0v3.4a2.2 2.2 0 1 1-4.4 0zM3.5 7.2a4.5 4.5 0 0 0 9 0M8 11.7v2.7M5.9 14.4h4.2"
);
#[cfg(target_os = "macos")]
pub(crate) const SPEAKER: Glyph =
    line!("M1.5 6h2.7l3.6-3v10l-3.6-3H1.5zM10.4 5.5a3.4 3.4 0 0 1 0 5M12.4 3.5a6 6 0 0 1 0 9");
pub(crate) const APPEARANCE: Glyph = line!(
    "M8 1.9a6.1 6.1 0 1 1 0 12.2a6.1 6.1 0 0 1 0-12.2z",
    "M8 1.9a6.1 6.1 0 0 1 0 12.2z"
);
pub(crate) const SPACES: Glyph = line!(
    "M3.3 2h2.3a1.3 1.3 0 0 1 1.3 1.3v2.3a1.3 1.3 0 0 1-1.3 1.3H3.3A1.3 1.3 0 0 1 2 5.6V3.3A1.3 1.3 0 0 1 3.3 2zM10.4 2h2.3A1.3 1.3 0 0 1 14 3.3v2.3a1.3 1.3 0 0 1-1.3 1.3h-2.3a1.3 1.3 0 0 1-1.3-1.3V3.3A1.3 1.3 0 0 1 10.4 2zM3.3 9.1h2.3a1.3 1.3 0 0 1 1.3 1.3v2.3A1.3 1.3 0 0 1 5.6 14H3.3A1.3 1.3 0 0 1 2 12.7v-2.3a1.3 1.3 0 0 1 1.3-1.3zM10.4 9.1h2.3a1.3 1.3 0 0 1 1.3 1.3v2.3a1.3 1.3 0 0 1-1.3 1.3h-2.3a1.3 1.3 0 0 1-1.3-1.3v-2.3a1.3 1.3 0 0 1 1.3-1.3z"
);
pub(crate) const IMPORT: Glyph =
    line!("M8 2v7.7M4.8 6.6L8 9.8l3.2-3.2M2.2 10.5v1.3a2 2 0 0 0 2 2h7.6a2 2 0 0 0 2-2v-1.3");
pub(crate) const ACCOUNTS: Glyph = line!(
    "M8 2.3a2.9 2.9 0 1 1 0 5.8a2.9 2.9 0 0 1 0-5.8zM2.6 13.7c.4-2.3 2.5-3.5 5.4-3.5s5 1.2 5.4 3.5"
);
pub(crate) const USAGE: Glyph = line!("M2.6 13.6h10.8M4.4 11V7.6M8 11V2.6M11.6 11V5.4");
pub(crate) const PHONE: Glyph = line!(
    "M6 1.7h4a1.8 1.8 0 0 1 1.8 1.8v9a1.8 1.8 0 0 1-1.8 1.8H6a1.8 1.8 0 0 1-1.8-1.8v-9A1.8 1.8 0 0 1 6 1.7zM7.2 11.9h1.6"
);
pub(crate) const BELL: Glyph = line!(
    "M8 1.9a4.1 4.1 0 0 0-4.1 4.1c0 3.2-1.4 4.9-1.4 4.9h11s-1.4-1.7-1.4-4.9A4.1 4.1 0 0 0 8 1.9zM6.7 13.4a1.5 1.5 0 0 0 2.6 0"
);
pub(crate) const KEYBOARD: Glyph = line!(
    "M3.3 3.7h9.4a1.9 1.9 0 0 1 1.9 1.9v4.8a1.9 1.9 0 0 1-1.9 1.9H3.3a1.9 1.9 0 0 1-1.9-1.9V5.6a1.9 1.9 0 0 1 1.9-1.9zM4.3 6.6h.01M6.8 6.6h.01M9.2 6.6h.01M11.7 6.6h.01M5.5 9.5h5"
);

// Tools, and what an agent does with them.
pub(crate) const FILES: Glyph = line!(
    "M1.9 4.4c0-.8.6-1.4 1.4-1.4h2.6l1.6 1.8h5.2c.8 0 1.4.6 1.4 1.4v5.4c0 .8-.6 1.4-1.4 1.4H3.3c-.8 0-1.4-.6-1.4-1.4z"
);
pub(crate) const SERVER: Glyph = line!(
    "M3.5 2.1h9A1.5 1.5 0 0 1 14 3.6v1.7a1.5 1.5 0 0 1-1.5 1.5h-9A1.5 1.5 0 0 1 2 5.3V3.6a1.5 1.5 0 0 1 1.5-1.5zM3.5 9.2h9a1.5 1.5 0 0 1 1.5 1.5v1.7a1.5 1.5 0 0 1-1.5 1.5h-9A1.5 1.5 0 0 1 2 12.4v-1.7a1.5 1.5 0 0 1 1.5-1.5zM4.7 4.45h.6M4.7 11.55h.6"
);
pub(crate) const TERMINAL: Glyph = line!(
    "M4 2.6h8c1.2 0 2.2 1 2.2 2.2v6.4c0 1.2-1 2.2-2.2 2.2H4c-1.2 0-2.2-1-2.2-2.2V4.8c0-1.2 1-2.2 2.2-2.2zM4.8 6l2 2-2 2M8.6 10.2h2.8"
);
pub(crate) const BRANCH: Glyph = line!(
    "M4.4 1.9a1.7 1.7 0 1 1 0 3.4a1.7 1.7 0 0 1 0-3.4zM4.4 10.7a1.7 1.7 0 1 1 0 3.4a1.7 1.7 0 0 1 0-3.4zM11.6 2.7a1.7 1.7 0 1 1 0 3.4a1.7 1.7 0 0 1 0-3.4zM4.4 5.3v5.4M11.6 6.1c0 3.2-7.2 1.4-7.2 4.6"
);
pub(crate) const EDIT: Glyph = line!("M10.7 2.7l2.6 2.6-7.6 7.6-3.2.6.6-3.2zM9 4.4L11.6 7");
pub(crate) const READ: Glyph = line!(
    "M9.2 1.9H4.6c-.8 0-1.4.6-1.4 1.4v9.4c0 .8.6 1.4 1.4 1.4h6.8c.8 0 1.4-.6 1.4-1.4V5.5zM9.2 1.9v3.6h3.6M5.8 8.4h4.4M5.8 11h4.4"
);
pub(crate) const TOOL: Glyph = line!("M8 2l5.2 3v6L8 14l-5.2-3V5zM2.8 5L8 8l5.2-3M8 8v6");
pub(crate) const QUESTION: Glyph = line!(
    "M3.8 2.6h8.4c1 0 1.8.8 1.8 1.8v5.2c0 1-.8 1.8-1.8 1.8H8l-3 2.4v-2.4H3.8c-1 0-1.8-.8-1.8-1.8V4.4c0-1 .8-1.8 1.8-1.8zM5.4 5.8h5.2M5.4 8.2h3.2"
);
pub(crate) const PICTURE: Glyph = line!(
    "M4 2.8h8a2.2 2.2 0 0 1 2.2 2.2v6a2.2 2.2 0 0 1-2.2 2.2H4A2.2 2.2 0 0 1 1.8 11V5A2.2 2.2 0 0 1 4 2.8zM5.4 5.1a1.1 1.1 0 1 1 0 2.2a1.1 1.1 0 0 1 0-2.2zM2.2 11.6l3.3-2.9 2.3 1.9 2.9-3.1 3.2 3.2"
);

// How much an agent may do without asking.
pub(crate) const PLAN: Glyph =
    line!("M2.8 4.2l1 1 1.7-2M8 4.4h5.4M2.8 8.2l1 1 1.7-2M8 8.4h5.4M3.4 12.4h1.4M8 12.4h3.6");
pub(crate) const ASKS: Glyph =
    line!("M8 1.8l5 1.9v3.8c0 3.2-2.1 5.6-5 6.7-2.9-1.1-5-3.5-5-6.7V3.7z");
pub(crate) const EDITS: Glyph = line!(
    "M8 1.8l5 1.9v3.8c0 3.2-2.1 5.6-5 6.7-2.9-1.1-5-3.5-5-6.7V3.7zM5.9 10l.5-1.9 2.9-2.9 1.4 1.4-2.9 2.9z"
);
pub(crate) const REVIEWS: Glyph =
    line!("M8 1.8l5 1.9v3.8c0 3.2-2.1 5.6-5 6.7-2.9-1.1-5-3.5-5-6.7V3.7zM5.8 7.9l1.6 1.6 2.9-3.1");
pub(crate) const NEVER_ASKS: Glyph = line!(
    "M5 2.9l3-1.1 5 1.9v3.8c0 1-.2 1.9-.6 2.7M10.9 12.3c-.8.8-1.8 1.5-2.9 1.9-2.9-1.1-5-3.5-5-6.7V4M2 2l12 12"
);

pub(crate) const BACK: Glyph = line!("M9.8 4.5L6.3 8l3.5 3.5");
pub(crate) const PIN: Glyph =
    line!("M9.5 2.5l4 4-2.5 1-2.5 2.5-.5 2.5L4 8.5 6.5 8 9 5.5zM5.8 10.2L3 13");
pub(crate) const REPLY: Glyph = line!("M6.5 4L3 7.5 6.5 11M3 7.5h6.5a3.5 3.5 0 0 1 3.5 3.5v1");
pub(crate) const LINK: Glyph = line!(
    "M6.4 5.1l1.8-1.8a3.2 3.2 0 0 1 4.5 4.5l-1.8 1.8M9.6 10.9l-1.8 1.8a3.2 3.2 0 1 1-4.5-4.5l1.8-1.8M5.8 10.2l4.4-4.4"
);
pub(crate) const COPY: Glyph = line!(
    "M7 5.5h4.5A1.5 1.5 0 0 1 13 7v4.5a1.5 1.5 0 0 1-1.5 1.5H7a1.5 1.5 0 0 1-1.5-1.5V7A1.5 1.5 0 0 1 7 5.5zM10.5 3.5h-6A1.5 1.5 0 0 0 3 5v5.5"
);
pub(crate) const REACT: Glyph = line!(
    "M8 2.4a5.6 5.6 0 1 1 0 11.2 5.6 5.6 0 1 1 0-11.2zM5.6 9.4c1.2 1.6 3.6 1.6 4.8 0M6 6.4v.1M10 6.4v.1"
);

pub(crate) const BOARD: Glyph =
    line!("M3 2.5h10a1 1 0 0 1 1 1v7a1 1 0 0 1-1 1H7l-4.5 2.3V3.5a1 1 0 0 1 .5-1zM5 5.5h6M5 8.5h4");
