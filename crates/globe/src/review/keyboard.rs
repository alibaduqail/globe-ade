//! The whole review from the keyboard. Every key does what a button or a click
//! does, and the buttons name theirs.
use super::{Job, Phase, Review, Source};
use globe_core::git::Area;
use gpui::{prelude::*, *};

impl Review {
    /// Goes to the filter, which is the search of this page.
    pub fn find(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter.update(cx, |filter, cx| {
            filter.select_all(window, cx);
            filter.focus(window, cx);
        });
        cx.notify();
    }

    /// Closes what is smaller than the page, and says whether there was any.
    pub fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if matches!(self.phase, Phase::Confirm { .. }) {
            self.set_phase(Phase::Ready, cx);
            return true;
        }
        if self.end_comment(window, cx) {
            return true;
        }
        let filtered = !self.filter.read(cx).value().is_empty();
        if filtered {
            self.filter
                .update(cx, |filter, cx| filter.set_value("", window, cx));
            self.filtered(cx);
        }
        if filtered || self.filter.focus_handle(cx).is_focused(window) {
            self.focus.focus(window, cx);
            cx.notify();
            return true;
        }
        false
    }

    fn types(&self, window: &Window, cx: &App) -> bool {
        self.message.focus_handle(cx).is_focused(window)
            || self.filter.focus_handle(cx).is_focused(window)
            || self.comments.writes(window, cx)
    }

    /// Gives the keyboard back to the list from a button, which can be gone when
    /// its job is done. Someone who types goes on typing.
    pub(super) fn rest(&self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.types(window, cx) && self.page.contains_focused(window, cx) {
            self.focus.focus(window, cx);
        }
    }

    pub(super) fn key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (key, held) = (&event.keystroke, event.is_held);
        if key.key == "enter" && key.modifiers.secondary(cx) && !held {
            match self.comments.writes(window, cx) {
                true => self.send_comments(cx),
                false => self.commit(window, cx),
            }
            return cx.stop_propagation();
        }
        let types = self.types(window, cx);
        let shift = key.modifiers.shift;
        if types || key.modifiers.modified() && key.modifiers != Modifiers::shift() {
            return;
        }
        match key.key.as_str() {
            "up" | "k" => self.step(false, cx),
            "down" | "j" => self.step(true, cx),
            "space" => self.turn_page(!shift, cx),
            "pagedown" => self.turn_page(true, cx),
            "pageup" => self.turn_page(false, cx),
            "s" if !held => self.stage_selected(window, cx),
            "c" if !held && !self.recent && matches!(self.source, Source::Here(_)) => {
                self.message.focus_handle(cx).focus(window, cx)
            }
            "/" if !held => self.filter.focus_handle(cx).focus(window, cx),
            // Pressed out of habit, it must not start a file that nobody read.
            "enter" if !held && !self.asks_for_a_look() => self.confirm(window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// Selects the file above or below. The ends of the list are ends.
    pub(super) fn step(&mut self, down: bool, cx: &mut Context<Self>) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        let files: Vec<_> = self.listed().collect();
        let at = files
            .iter()
            .position(|index| Some(*index) == snapshot.index);
        let next = match at {
            Some(at) if down => files.get(at + 1),
            Some(at) => at.checked_sub(1).and_then(|at| files.get(at)),
            // The filter leaves the selected file out.
            None => files.first(),
        };
        if let Some(&next) = next {
            self.select(next, cx);
        }
    }

    /// Scrolls the text by a little less than its height, so that no line goes
    /// by unseen. From the end of a file it goes on with the next one.
    fn turn_page(&mut self, down: bool, cx: &mut Context<Self>) {
        if down && self.lines.is_scrolled_to_end() == Some(true) {
            return self.step(true, cx);
        }
        let page = self.lines.viewport_bounds().size.height;
        let step = (page - px(40.)).max(page / 2.);
        self.lines.scroll_by(if down { step } else { -step });
        cx.notify();
    }

    fn stage_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.waiting().is_some() || self.reading.is_some() {
            return;
        }
        let file = self.snapshot.as_ref().and_then(|snapshot| snapshot.file());
        let Some(file) = file.cloned() else { return };
        let job = match file.area {
            Area::Working => Job::Stage(vec![file]),
            Area::Staged => Job::Unstage(vec![file]),
            Area::Committed | Area::Since => return,
        };
        self.start(job, window, cx);
    }

    fn commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        let message = self.message.read(cx).value();
        let Some(changes) = snapshot.files.local() else {
            return;
        };
        let staged = changes.files.iter();
        let staged = staged.filter(|file| file.area == Area::Staged).count() > 0;
        if self.waiting().is_none() && staged && !message.trim().is_empty() {
            let job = Job::Commit(message, changes.clone());
            self.ask_or_start(job, window, cx);
        }
    }

    fn asks_for_a_look(&self) -> bool {
        matches!((&self.source, &self.phase), (Source::Here(place), Phase::Confirm { job, .. }) if job.starts_files(place))
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Phase::Confirm { job, .. } = &self.phase {
            let job = job.clone();
            self.start(job, window, cx);
        }
    }

    pub(super) fn ask_or_start(&mut self, job: Job, window: &mut Window, cx: &mut Context<Self>) {
        let Source::Here(place) = &self.source else {
            return self.start(job, window, cx);
        };
        let Some((title, question)) = job.confirmation(place, &self.words(cx)) else {
            return self.start(job, window, cx);
        };
        self.notice = None;
        // So that Enter and Escape answer the question.
        if self.page.contains_focused(window, cx) {
            self.focus.focus(window, cx);
        }
        self.set_phase(
            Phase::Confirm {
                job,
                title,
                question,
            },
            cx,
        );
    }
}
