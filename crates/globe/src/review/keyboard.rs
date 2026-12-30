//! The whole review from the keyboard. Every key does what a button or a click
//! does, and the buttons name theirs.
use super::{Job, Phase, Picker, Review, Source};
use globe_core::git::Area;
use gpui::{prelude::*, *};

impl Review {
    /// Closes what is smaller than the page, and says whether there was any.
    pub fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if matches!(self.phase, Phase::Confirm { .. } | Phase::Choosing(_)) {
            self.set_phase(Phase::Ready, cx);
            return true;
        }
        if self.finder.is_some() {
            self.close_find(window, cx);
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
        if self
            .finder
            .as_ref()
            .is_some_and(|finder| finder.read(cx).focused(window, cx))
        {
            return;
        }
        if let Phase::Choosing(picker) = &mut self.phase {
            if key.modifiers.modified() {
                return;
            }
            match key.key.as_str() {
                "escape" if !held => {
                    self.escape(window, cx);
                }
                "t" if !held => self.choose_turn(window, cx),
                "h" if !held => self.choose_commits(window, cx),
                "w" if !held => self.look_at(Source::Current, window, cx),
                key => {
                    let (cursor, count) = match picker {
                        Picker::Turns(cursor) => (cursor, self.turns.len()),
                        Picker::Commits { entries, cursor } if !entries.is_empty() => {
                            (cursor, entries.len())
                        }
                        _ => return,
                    };
                    let last = count.saturating_sub(1);
                    let next = match key {
                        "up" | "k" => cursor.saturating_sub(1),
                        "down" | "j" => (*cursor + 1).min(last),
                        "home" => 0,
                        "end" => last,
                        "enter" | "space" if !held => {
                            let index = *cursor;
                            if let Some(source) = self.pick(index) {
                                self.look_at(source, window, cx);
                            }
                            return cx.stop_propagation();
                        }
                        _ => return,
                    };
                    *cursor = next;
                    self.picker_scroll
                        .scroll_to_item(next, ScrollStrategy::Nearest);
                    cx.notify();
                }
            }
            return cx.stop_propagation();
        }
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
            "o" if !held && !key.modifiers.modified() && self.focus.is_focused(window) => {
                self.open_working(cx)
            }
            "s" if !held => self.stage_selected(window, cx),
            "c" if !held && matches!(self.source, Source::Current) => {
                self.message.focus_handle(cx).focus(window, cx)
            }
            "t" if !held => self.choose_turn(window, cx),
            "h" if !held => self.choose_commits(window, cx),
            "w" if !held && !matches!(self.source, Source::Current) => {
                self.look_at(Source::Current, window, cx)
            }
            "/" if !held => {
                self.filter.focus_handle(cx).focus(window, cx);
                cx.notify();
            }
            // Pressed out of habit, it must not start a file that nobody read.
            "enter" if !held && !self.asks_for_a_look() => self.confirm(window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    pub(super) fn choose_turn(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.phase, Phase::Choosing(Picker::Turns(_))) {
            self.escape(window, cx);
            return;
        }
        if !matches!(self.phase, Phase::Ready | Phase::Choosing(_)) {
            return;
        }
        self.history();
        if self.turns.is_empty() {
            return;
        }
        self.keep_comment(cx);
        self.focus.focus(window, cx);
        let current = self.source.turn();
        let cursor = self
            .turns
            .iter()
            .position(|t| Some(t.number) == current)
            .unwrap_or(0);
        self.picker_scroll
            .scroll_to_item(cursor, ScrollStrategy::Nearest);
        self.set_phase(Phase::Choosing(Picker::Turns(cursor)), cx);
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
            self.finder = None;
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
        let Some(changes) = snapshot.changes.current() else {
            return;
        };
        let message = self.message.read(cx).value();
        let staged = changes.files.iter();
        let staged = staged.filter(|file| file.area == Area::Staged).count() > 0;
        if self.waiting().is_none() && staged && !message.trim().is_empty() {
            let job = Job::Commit(message, changes.clone());
            self.ask_or_start(job, window, cx);
        }
    }

    fn asks_for_a_look(&self) -> bool {
        matches!(&self.phase, Phase::Confirm { job, .. } if job.starts_files(&self.place))
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Phase::Confirm { job, .. } = &self.phase {
            let job = job.clone();
            self.start(job, window, cx);
        }
    }

    pub(super) fn ask_or_start(&mut self, job: Job, window: &mut Window, cx: &mut Context<Self>) {
        let question = job.confirmation(&self.place, &self.words(cx));
        let Some((title, question)) = question else {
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
