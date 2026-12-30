//! Counts drawing and other work on the UI thread, so a test can say what a
//! change may cost. Times swing too much on a shared machine to fail a build.

#[derive(Clone, Copy)]
pub(crate) enum Part {
    Window,
    /// The thread list or the space switcher.
    Sidebar,
    ThreadRow,
    SpaceRow,
    MessageRow,
    /// Rebuilding the lines of the conversation map.
    MapLines,
    /// A line or block of a permission request.
    RequestRow,
    /// A look at the disk for a thread's repository. The engine counts these.
    #[cfg(test)]
    DiskLookup,
}

#[cfg(not(test))]
pub(crate) fn drew(_: Part) {}

#[cfg(test)]
pub(crate) use counting::{count, drew};

#[cfg(test)]
mod counting {
    use super::Part;
    use std::cell::Cell;

    const PARTS: usize = Part::DiskLookup as usize + 1;
    thread_local!(static DRAWN: Cell<[usize; PARTS]> = const { Cell::new([0; PARTS]) });

    pub(crate) fn drew(part: Part) {
        let mut drawn = DRAWN.get();
        drawn[part as usize] += 1;
        DRAWN.set(drawn);
    }

    /// How often `part` is drawn, or done, while `f` runs.
    pub(crate) fn count(part: Part, f: impl FnOnce()) -> usize {
        let done = || match part {
            Part::DiskLookup => globe_engine::thread::disk_lookups(),
            _ => DRAWN.get()[part as usize],
        };
        let before = done();
        f();
        done() - before
    }
}
