use super::Shell;
use crate::work::{self, Part};
use gpui::{prelude::*, *};

type Draw = fn(&mut Shell, EntityId, &mut Window, &mut Context<Shell>) -> AnyElement;

/// A part of the shell that GPUI can reuse from the last frame, so a reply
/// that streams doesn't draw the sidebar again. Any change to the shell
/// redraws it. `draw` receives the id of the pane.
pub(super) struct Pane {
    shell: WeakEntity<Shell>,
    draw: Draw,
}

impl Pane {
    pub fn new(shell: &Entity<Shell>, draw: Draw, cx: &mut Context<Self>) -> Self {
        cx.observe(shell, |_, _, cx| cx.notify()).detach();
        Self {
            shell: shell.downgrade(),
            draw,
        }
    }
}

/// Draws `view` across its parent, which must have a size of its own. GPUI
/// reuses the last frame of the view until the view or one inside it changes.
pub(super) fn reusable<V: Render>(view: &Entity<V>, window: &Window) -> AnyElement {
    let view = view.clone();
    // A reused view is missing from GPUI's accessibility tree.
    if window.is_a11y_active() {
        return view.into_any_element();
    }
    let id = view.entity_id();
    // GPUI only redraws for items it saw the pointer enter. One that arrived
    // under a still pointer would stay highlighted in a reused frame.
    div()
        .id(("reusable", id))
        .size_full()
        .on_hover(move |inside, _, cx| {
            if !inside {
                cx.notify(id);
            }
        })
        .child(view.cached(StyleRefinement::default().size_full()))
        .into_any_element()
}

impl Render for Pane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        work::drew(Part::Sidebar);
        let id = cx.entity_id();
        self.shell
            .update(cx, |shell, cx| (self.draw)(shell, id, window, cx))
            .unwrap_or_else(|_| Empty.into_any_element())
    }
}

#[cfg(test)]
mod tests;
