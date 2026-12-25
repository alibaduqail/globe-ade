//! How large the text is that people read and write: the conversation, the
//! composer, Changes, Files, terminals and Run. The sidebar and the headers
//! keep their size, so that nothing in them has to give way.
//!
//! A view gives its sizes with [`pt`], and [`reading`] around it makes them
//! follow the setting. Outside of that they are what they say.
use gpui::{prelude::*, *};
use serde::{Deserialize, Serialize};

actions!(text_size, [LargerText, SmallerText, UsualTextSize]);

/// In percent. The largest one is what people with low vision need to read a
/// page without other help.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "u16", into = "u16")]
pub struct TextSize(u16);

impl Global for TextSize {}

const STEPS: [u16; 8] = [80, 90, 100, 110, 125, 150, 175, 200];

impl Default for TextSize {
    fn default() -> Self {
        Self(100)
    }
}

impl From<u16> for TextSize {
    /// The nearest size there is, because a file can hold any number.
    fn from(percent: u16) -> Self {
        let near = STEPS.into_iter().min_by_key(|step| step.abs_diff(percent));
        Self(near.unwrap_or(100))
    }
}

impl From<TextSize> for u16 {
    fn from(size: TextSize) -> Self {
        size.0
    }
}

impl TextSize {
    pub fn now(cx: &App) -> Self {
        cx.try_global::<Self>().copied().unwrap_or_default()
    }

    pub fn larger(self) -> Option<Self> {
        let next = STEPS.into_iter().find(|step| *step > self.0);
        next.map(Self)
    }

    pub fn smaller(self) -> Option<Self> {
        let next = STEPS.into_iter().rfind(|step| *step < self.0);
        next.map(Self)
    }

    pub fn name(self) -> String {
        format!("{}%", self.0)
    }
}

/// How many times the usual size text has.
pub(crate) fn scale(cx: &App) -> f32 {
    f32::from(TextSize::now(cx).0) / 100.
}

/// What a rem is at the usual size, also in gpui-component.
const REM: f32 = 16.;

/// A length that is `size` pixels at the usual text size.
pub(crate) fn pt(size: f32) -> Rems {
    rems(size / REM)
}

/// Draws `element` and everything in it at the size the user chose.
pub(crate) fn reading(element: impl IntoElement) -> Reading {
    Reading(element.into_any_element())
}

pub(crate) struct Reading(AnyElement);

impl Reading {
    fn sized<T>(
        window: &mut Window,
        cx: &mut App,
        f: impl FnOnce(&mut Window, &mut App) -> T,
    ) -> T {
        let rem = px(REM * scale(cx));
        window.with_rem_size(Some(rem), |window| f(window, cx))
    }
}

impl Element for Reading {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let layout = Self::sized(window, cx, |window, cx| self.0.request_layout(window, cx));
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        Self::sized(window, cx, |window, cx| self.0.prepaint(window, cx));
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        Self::sized(window, cx, |window, cx| self.0.paint(window, cx));
    }
}

#[cfg(test)]
mod tests {
    use super::TextSize;

    #[test]
    fn sizes_go_step_by_step_and_end() {
        let mut size = TextSize::default();
        while let Some(larger) = size.larger() {
            size = larger;
        }
        assert_eq!(size.name(), "200%");
        while let Some(smaller) = size.smaller() {
            size = smaller;
        }
        assert_eq!(size.name(), "80%");
    }

    #[test]
    fn a_number_from_a_file_becomes_the_nearest_size() {
        let read = |text: &str| serde_json::from_str::<TextSize>(text).unwrap().name();
        assert_eq!(
            ["0", "100", "130", "60000"].map(read),
            ["80%", "100%", "125%", "200%"]
        );
    }
}
