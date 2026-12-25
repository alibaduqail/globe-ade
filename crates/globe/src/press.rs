//! Clicks that stay with what the user pressed.
//!
//! GPUI joins a mouse press to its release by element id alone. A button that
//! keeps its id while it comes to stand for something else would act on the
//! replacement. [`Press::acts_on`] puts what the click acts on into the id, so
//! that such a release does nothing.
use gpui::{prelude::*, *};
use gpui_component::button::Button;
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    panic::Location,
    path::PathBuf,
};

/// What a click acts on.
#[diagnostic::on_unimplemented(
    message = "a click can't act on a `{Self}`",
    note = "name what the element shows: an entity id, a path, a URL or the label of a toggle",
    note = "a position in a list doesn't work, because another item can move there before the mouse button is released",
    note = "use `Serial` for a number that never comes to mean something else, and `Fixed` for a button that always does the same"
)]
pub(crate) trait Subject: Hash + 'static {}

/// The click does the same whatever else changes on screen, like Cancel or
/// Open settings.
#[derive(Hash)]
pub(crate) struct Fixed;

/// A number that never comes to mean something else: a revision, or a place in
/// a log that only grows. Not a position in a list.
#[derive(Clone, Copy, Hash, PartialEq, Eq)]
pub(crate) struct Serial(pub usize);

impl Subject for Fixed {}
impl Subject for Serial {}
impl Subject for EntityId {}
impl Subject for PathBuf {}
impl Subject for String {}
impl Subject for &'static str {}
impl Subject for SharedString {}
impl Subject for crate::models::Model {}
impl Subject for crate::palette::Pick {}
impl Subject for globe_core::session::RequestId {}
impl<T: Subject> Subject for Option<T> {}
impl<T: Subject> Subject for Vec<T> {}
impl<A: Subject, B: Subject> Subject for (A, B) {}

/// The place in the source keeps two buttons apart that share a name.
pub(crate) fn key(subject: &impl Subject, place: &Location) -> SharedString {
    let mut hasher = DefaultHasher::new();
    (place, subject).hash(&mut hasher);
    format!("{:x}", hasher.finish()).into()
}

pub(crate) trait Press: StatefulInteractiveElement {
    /// Says what a click on this element acts on. `on_click` comes next.
    #[track_caller]
    fn acts_on<S: Subject>(mut self, subject: S) -> Target<Self, S> {
        let key = key(&subject, Location::caller());
        let id = &mut self.interactivity().element_id;
        *id = id.take().map(|name| (name, key).into());
        Target {
            element: self,
            subject,
        }
    }
}

impl<E: StatefulInteractiveElement> Press for E {}

/// An element that knows what a click on it acts on.
#[must_use]
pub(crate) struct Target<E, S> {
    element: E,
    subject: S,
}

impl<E: StatefulInteractiveElement, S: Subject> Target<E, S> {
    /// Calls `act` with the subject once a click starts and ends on this
    /// element while it has the same subject.
    pub fn on_click(self, act: impl Fn(&S, &mut Window, &mut App) + 'static) -> E {
        let subject = self.subject;
        #[expect(clippy::disallowed_methods, reason = "this is its replacement")]
        self.element
            .on_click(move |_, window, cx| act(&subject, window, cx))
    }
}

/// The library's button, which takes its id and its click separately.
#[track_caller]
pub(crate) fn button<S: Subject>(
    name: &'static str,
    subject: S,
    act: impl Fn(&S, &mut Window, &mut App) + 'static,
) -> Button {
    let id = ElementId::from((ElementId::from(name), key(&subject, Location::caller())));
    #[expect(clippy::disallowed_methods, reason = "this is its replacement")]
    Button::new(id).on_click(move |_, window, cx| act(&subject, window, cx))
}

#[cfg(test)]
mod tests;
