//! Counts how often each part of the window is drawn, so a test can say what a
//! change may cost. Times swing too much on a shared machine to fail a build.

#[derive(Clone, Copy)]
pub(crate) enum Part {
    Window,
    /// The thread list or the space switcher.
    Sidebar,
    ThreadRow,
    MessageRow,
}

#[cfg(not(test))]
pub(crate) fn drew(_: Part) {}

#[cfg(test)]
pub(crate) use counting::{count, drew};

#[cfg(test)]
mod counting {
    use super::Part;
    use std::cell::Cell;

    thread_local!(static DRAWN: Cell<[usize; 4]> = const { Cell::new([0; 4]) });

    pub(crate) fn drew(part: Part) {
        let mut drawn = DRAWN.get();
        drawn[part as usize] += 1;
        DRAWN.set(drawn);
    }

    /// How often `part` is drawn while `f` runs.
    pub(crate) fn count(part: Part, f: impl FnOnce()) -> usize {
        let before = DRAWN.get()[part as usize];
        f();
        DRAWN.get()[part as usize] - before
    }
}
