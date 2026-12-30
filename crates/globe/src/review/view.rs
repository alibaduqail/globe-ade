use super::{
    Adding, Body, Closed, Job, LINE, Part, Phase, Review, Row, Snapshot,
    comments::Spot,
    copy, count, name,
    patch::{self, Line},
    total,
};
use crate::{
    press::{Press, Serial},
    readable::{SIGN, Side},
    text_size,
    ui::{self, Button, button},
};
use globe_core::git::{Area, Change, Lines};
use gpui::{prelude::*, *};
use gpui_component::{
    input::{Input, MoveDown, MoveUp, Textarea},
    scroll::ScrollableElement,
};
use std::{collections::HashSet, ops::Range};

/// The height of every row of the list, also of a heading.
const ROW: f32 = 42.;
/// A shorter list shows the filter only when the user asks for it.
const FILTERED: usize = 12;

fn bar() -> Div {
    div()
        .flex()
        .items_center()
        .flex_shrink_0()
        .px(px(14.))
        .gap(px(8.))
        .border_color(ui::BORDER)
}

fn label(text: impl IntoElement) -> Div {
    div().min_w_0().flex_1().truncate().child(text)
}

/// `+12 −3`, without a side that has none.
fn counts(lines: Lines, cx: &App) -> Div {
    let side = |side: Side, lines: usize| {
        (lines > 0).then(|| {
            div()
                .text_color(side.ink())
                .child(format!("{}{lines}", side.sign()))
        })
    };
    div()
        .flex()
        .flex_shrink_0()
        .gap(px(6.))
        .font_family(ui::code(cx))
        .text_size(ui::pt(11.))
        .children(side(Side::Added, lines.added))
        .children(side(Side::Removed, lines.removed))
}

/// What happened to a file, for its letter.
fn what(file: &Change) -> &'static str {
    match file.kind {
        'A' | '?' => "new",
        'D' => "deleted",
        'R' => "moved",
        'T' => "another type",
        'U' => "in conflict",
        _ => "changed",
    }
}

impl Review {
    /// A button that acts on what is on screen. `why` dims it.
    fn act(
        &self,
        button: Button,
        why: Option<&'static str>,
        cx: &Context<Self>,
        press: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Button {
        button
            .when_some(why, Button::off)
            .acts_on(Serial(self.revision))
            .on_click(cx.listener(move |this, revision, window, cx| {
                if Serial(this.revision) == *revision {
                    press(this, window, cx);
                }
            }))
    }

    /// Why no job can start now.
    pub(super) fn waiting(&self) -> Option<&'static str> {
        match self.phase {
            Phase::Ready => None,
            Phase::Confirm { .. } => Some("Answer the question below first"),
            _ => Some("Wait until Git is done"),
        }
    }

    fn command(
        &self,
        button: Button,
        why: Option<&'static str>,
        job: Job,
        cx: &Context<Self>,
    ) -> Button {
        self.act(
            button,
            why.or(self.waiting()),
            cx,
            move |this, window, cx| {
                if let Job::Commit(message, _) = &job
                    && message != &this.message.read(cx).value()
                {
                    return;
                }
                this.ask_or_start(job.clone(), window, cx);
            },
        )
    }

    fn can_add(&self) -> bool {
        let snapshot = self.snapshot.as_ref();
        self.adds && copy(&self.place).is_some() && snapshot.is_some_and(|s| s.unmerged)
    }

    /// All of the work, or the answer to what was said last.
    fn views(&self, cx: &Context<Self>) -> Option<Div> {
        self.earlier.as_ref()?;
        let view = |id: &'static str, title: String, recent: bool| {
            self.act(
                button(id, title)
                    .small()
                    .quiet()
                    .selected(self.recent == recent),
                self.waiting(),
                cx,
                move |this, window, cx| this.look_at(recent, window, cx),
            )
        };
        let note = "To stage, commit or merge, go back to Everything.";
        let since = self.since().replacen('s', "S", 1);
        let older = self
            .earlier
            .as_ref()
            .is_some_and(|then| then.said.is_some());
        let row = bar()
            .h(ui::pt(38.))
            .gap(px(4.))
            .border_b_1()
            .child(view("git-everything", "Everything".into(), false))
            .child(view("git-since", since, true).when(older, |view| {
                view.tip("The replies after that message were stopped, or changed nothing")
            }));
        Some(match self.recent {
            true => row.child(label(note).pl(px(6.)).text_color(ui::MUTED)),
            false => row,
        })
    }

    fn header(&self, cx: &Context<Self>) -> Div {
        let branch = match &self.snapshot {
            Some(snapshot) => {
                let branch = snapshot.changes.branch.clone();
                branch.unwrap_or_else(|| "Not on a branch right now".into())
            }
            None => copy(&self.place).map_or_else(String::new, |copy| copy.tree.branch.clone()),
        };
        let files = self.snapshot.as_ref().map(|s| &s.changes.files);
        let files = files.filter(|files| !files.is_empty());
        bar()
            .min_h(ui::HEADER)
            // In a narrow pane the buttons take a line of their own.
            .flex_wrap()
            .py(px(6.))
            .border_b_1()
            .on_mouse_down(MouseButton::Left, |e, w, _| {
                if e.click_count == 2 {
                    w.zoom_window();
                }
            })
            .child(
                self.act(
                    button("git-back", "‹ Chat")
                        .small()
                        .name("Back to chat")
                        .tip("Back to chat  Esc"),
                    self.busy().then_some("Wait until Git is done"),
                    cx,
                    |_, _, cx| cx.emit(Closed),
                ),
            )
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Changes"))
            .child(
                label(branch)
                    .min_w(px(60.))
                    .text_ellipsis_middle()
                    .text_color(ui::MUTED),
            )
            .children(files.map(|files| {
                div()
                    .debug_selector(|| "git-total".into())
                    .flex()
                    .flex_shrink_0()
                    .items_baseline()
                    .gap(px(8.))
                    .text_color(ui::MUTED)
                    // One can be in two parts of the list.
                    .child(count(
                        files.iter().map(|f| &f.path).collect::<HashSet<_>>().len(),
                    ))
                    .child(counts(total(files), cx))
            }))
            .child(match &self.phase {
                Phase::Writing(stop) => {
                    let stopping = stop.stopped();
                    let title = if stopping { "Stopping…" } else { "Stop" };
                    let stop = stop.clone();
                    self.act(
                        button("git-stop", title).small(),
                        stopping.then_some("Git is stopping"),
                        cx,
                        move |_, _, cx| {
                            stop.now();
                            cx.notify();
                        },
                    )
                }
                Phase::Reading => self.act(
                    button("git-refresh", "Loading…").small(),
                    Some("Wait until Git is done"),
                    cx,
                    |_, _, _| {},
                ),
                _ => self.command(
                    button("git-refresh", "Refresh").small(),
                    None,
                    Job::Refresh,
                    cx,
                ),
            })
            .children(self.can_add().then(|| {
                self.act(
                    button("git-add", "Add to project…").small().main(),
                    self.waiting(),
                    cx,
                    |_, _, cx| cx.emit(Adding),
                )
            }))
    }

    fn heading(&self, part: Part, cx: &Context<Self>) -> Div {
        let snapshot = self.snapshot.as_ref().expect("loaded file list");
        let files = &snapshot.changes.files;
        let all = files.iter().filter(|file| Part::of(file) == part).count();
        // Only what the filter leaves on screen. A button must not take more.
        let shown = self.listed().map(|index| &files[index]);
        let shown: Vec<_> = shown.filter(|f| Part::of(f) == part).cloned().collect();
        let (filtered, none) = (shown.len() < all, shown.is_empty());
        let many = match filtered {
            true => format!("{} of {all}", shown.len()),
            false => all.to_string(),
        };
        let (selector, button) = match part {
            Part::Conflict => ("git-conflicts", None),
            Part::Unstaged => {
                let title = if filtered { "Stage these" } else { "Stage all" };
                let stage = (button("git-stage-all", title), Job::Stage(shown));
                ("git-unstaged", Some(stage))
            }
            Part::Staged => {
                let title = if filtered {
                    "Unstage these"
                } else {
                    "Unstage all"
                };
                let unstage = (button("git-unstage-all", title), Job::Unstage(shown));
                ("git-staged", Some(unstage))
            }
            Part::Committed => ("git-committed", None),
            Part::Since => ("git-recent", None),
        };
        // One file has its own button.
        let button = button.filter(|_| all > 1 && !none);
        div()
            .debug_selector(move || selector.into())
            .w_full()
            .h(ui::pt(ROW))
            .flex()
            .items_center()
            .gap(px(7.))
            .px(px(11.))
            .text_size(ui::pt(12.))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(match part {
                        Part::Conflict => ui::DANGER,
                        _ => ui::STRONG,
                    })
                    .child(match part {
                        Part::Since => self.since().replacen('s', "S", 1),
                        _ => part.title().to_owned(),
                    }),
            )
            .child(div().text_color(ui::MUTED).child(many))
            .child(div().flex_1())
            .children(
                button.map(|(button, job)| self.command(button.small().quiet(), None, job, cx)),
            )
    }

    fn file_row(&self, index: usize, window: &Window, cx: &Context<Self>) -> Stateful<Div> {
        let snapshot = self.snapshot.as_ref().expect("loaded file list");
        let file = &snapshot.changes.files[index];
        let selected = Some(index) == snapshot.index;
        let color = match file.kind {
            'A' | '?' => ui::ADDED,
            'D' => ui::REMOVED,
            'U' => ui::DANGER,
            _ => ui::MUTED,
        };
        let title = name(file.path.file_name().unwrap_or_default().as_ref());
        let shown = from_left(&title.clone().into());
        let parent = file.path.parent().filter(|p| !p.as_os_str().is_empty());
        let detail = match (&file.from, parent) {
            (Some(from), _) => Some(format!("from {}", name(from))),
            (None, parent) => parent.map(name),
        };
        let place = detail.as_ref().map_or(String::new(), |d| format!(", {d}"));
        let part = Part::of(file).title().to_lowercase();
        // The keyboard is in the list, and this is what the keys act on.
        let marked = selected && self.focus.is_focused(window) && window.last_input_was_keyboard();
        div()
            .id(("git-file", index))
            .debug_selector(move || format!("git-file-{index}"))
            .role(Role::ListBoxOption)
            .aria_label(format!("{title}, {}, {part}{place}", what(file)))
            .aria_selected(selected)
            .w_full()
            .h(ui::pt(ROW))
            .flex()
            .items_center()
            .gap(px(9.))
            .px(px(10.))
            .rounded(px(8.))
            .border_1()
            .border_color(ui::NONE)
            .when(selected, |s| s.bg(ui::SELECTED))
            .when(marked, |s| s.border_color(ui::ACCENT))
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(color)
                    .font_family(ui::code(cx))
                    .child(file.kind.to_string()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(label(shown).text_ellipsis_middle())
                    .children(detail.map(|detail| {
                        // The end of a folder's path tells files of one module apart.
                        label(from_left(&detail.into()))
                            .text_ellipsis_start()
                            .text_size(ui::pt(11.))
                            .text_color(ui::MUTED)
                    })),
            )
            .children(file.lines.map(|lines| counts(lines, cx)))
            .when(matches!(self.phase, Phase::Ready) && !selected, |s| {
                s.cursor_pointer()
                    .hover(|s| s.bg(ui::HOVER))
                    .acts_on(Serial(self.revision))
                    .on_click(cx.listener(move |this, revision, _, cx| {
                        if Serial(this.revision) == *revision {
                            this.select(index, cx);
                        }
                    }))
            })
    }

    fn list(&self, snapshot: &Snapshot, narrow: bool, window: &Window, cx: &Context<Self>) -> Div {
        let filter = snapshot.changes.files.len() > FILTERED
            || self.filter.focus_handle(cx).is_focused(window)
            || !self.words(cx).is_empty();
        let rows = uniform_list(
            "git-files",
            self.rows.len(),
            cx.processor(|this, range: Range<usize>, window, cx| {
                let row = |row: &Row| match *row {
                    Row::Heading(part) => this.heading(part, cx).into_any_element(),
                    Row::File(index) => this.file_row(index, window, cx).into_any_element(),
                };
                this.rows[range].iter().map(row).collect::<Vec<_>>()
            }),
        );
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .p(px(7.))
            .gap(px(5.))
            .border_color(ui::BORDER)
            .when(narrow, |s| s.h(relative(0.36)).border_b_1())
            .when(!narrow, |s| {
                s.w(relative(0.32)).max_w(ui::pt(350.)).border_r_1()
            })
            .when(filter, |s| {
                s.child(
                    div()
                        .debug_selector(|| "git-filter".into())
                        .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.step(false, cx)))
                        .capture_action(
                            cx.listener(|this, _: &MoveDown, _, cx| this.step(true, cx)),
                        )
                        .child(
                            Input::new(&self.filter)
                                .aria_label("Filter files")
                                .suffix(div().text_color(ui::FAINT).child("/")),
                        ),
                )
            })
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .when(self.listed().next().is_none(), |s| {
                        s.child(
                            div()
                                .p(px(11.))
                                .text_color(ui::MUTED)
                                .child("No file matches this."),
                        )
                    })
                    .child(rows.track_scroll(&self.files).w_full().flex_1())
                    .vertical_scrollbar(&self.files),
            )
    }

    fn patch_header(&self, file: &Change, cx: &Context<Self>) -> Div {
        let title = match &file.from {
            Some(from) => format!("{} → {}", name(from), name(&file.path)),
            None => name(&file.path),
        };
        // Stage and Discard act on what was read, not on what is on its way.
        let reading = self.reading.is_some().then_some("Wait until it is shown");
        let mut header = bar()
            .h(ui::pt(44.))
            .border_b_1()
            .child(
                label(from_left(&title.into()))
                    .text_ellipsis_start()
                    .font_weight(FontWeight::MEDIUM),
            )
            .children(file.lines.map(|lines| counts(lines, cx)));
        match file.area {
            Area::Working => {
                if matches!(file.kind, 'M' | 'D' | 'T' | 'R' | '?') {
                    let title = match file.kind {
                        '?' => "Delete…",
                        'R' => "Move back…",
                        'D' => "Restore…",
                        _ => "Discard…",
                    };
                    let discard = button("git-discard", title).small();
                    let discard = match file.kind {
                        'R' | 'D' => discard,
                        _ => discard.danger(),
                    };
                    let job = Job::Discard(file.clone());
                    header = header.child(self.command(discard, reading, job, cx));
                }
                let stage = button("git-stage", "Stage").small();
                let stage = stage.tip("Stage this file  S");
                let job = Job::Stage(vec![file.clone()]);
                header.child(self.command(stage, reading, job, cx))
            }
            Area::Staged => {
                let unstage = button("git-unstage", "Unstage").small();
                let unstage = unstage.tip("Unstage this file  S");
                let job = Job::Unstage(vec![file.clone()]);
                header.child(self.command(unstage, reading, job, cx))
            }
            Area::Committed => header.child(div().text_color(ui::MUTED).child("Committed")),
            Area::Since => header,
        }
    }

    fn body(&self, snapshot: &Snapshot, narrow: bool, window: &Window, cx: &Context<Self>) -> Div {
        let body = div().flex().flex_1().min_h_0().overflow_hidden();
        if snapshot.changes.files.is_empty() {
            return body
                .debug_selector(|| "git-empty".into())
                .items_center()
                .justify_center()
                .text_color(ui::MUTED)
                .child(match copy(&self.place) {
                    Some(_) if self.recent => format!("Nothing has changed {}.", self.since()),
                    Some(_) => "Nothing has changed in this thread’s folder.".into(),
                    None => "Everything in your project is committed.".into(),
                });
        }
        let body = body.when(narrow, |s| s.flex_col()).child(
            self.list(snapshot, narrow, window, cx)
                .track_focus(&self.focus),
        );
        let Some(file) = snapshot.file() else {
            return body.child(
                div()
                    .flex_1()
                    .p(px(14.))
                    .text_color(ui::MUTED)
                    .child("No file is selected."),
            );
        };
        let diff = div()
            .debug_selector(|| "git-diff".into())
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.patch_header(file, cx));
        let says = |text: &str| div().p(px(14.)).child(text.to_owned());
        let diff = match &snapshot.body {
            Body::Reading => diff,
            Body::Failed(why) => diff.child(
                says(why)
                    .debug_selector(|| "git-preview-error".into())
                    .text_color(ui::DANGER),
            ),
            Body::Note(why) => diff.child(
                says(why)
                    .debug_selector(|| "git-preview-note".into())
                    .text_color(ui::MUTED),
            ),
            Body::Patch(patch) if patch.rows.is_empty() => {
                let text = match file.kind {
                    'R' => "Only the place of this file changed.",
                    'A' | '?' => "A new, empty file.",
                    'D' => "The file was empty.",
                    _ => "No text changed.",
                };
                diff.child(says(text).text_color(ui::MUTED))
            }
            Body::Patch(_) => {
                let line = cx.processor(|this, index, _, cx| {
                    let line = this.line(index, cx);
                    let left = if index == 0 {
                        this.comments_left_over(cx)
                    } else {
                        Vec::new()
                    };
                    match left.is_empty() {
                        true => line,
                        false => div().w_full().children(left).child(line).into_any_element(),
                    }
                });
                let lines = list(self.lines.clone(), line);
                diff.child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .overflow_hidden()
                        .bg(ui::SUNKEN)
                        .child(lines.size_full().py(px(8.)))
                        .vertical_scrollbar(&self.lines),
                )
            }
        };
        body.child(diff)
    }

    fn footer(&self, snapshot: &Snapshot, cx: &Context<Self>) -> Div {
        let footer = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .border_t_1()
            .border_color(ui::BORDER)
            .py(px(12.))
            .gap(px(9.));
        if let Phase::Confirm {
            job,
            title,
            question,
        } = &self.phase
        {
            let job = job.clone();
            return footer
                .child(
                    div()
                        .id("git-question")
                        .mx(px(14.))
                        .max_h(ui::pt(60.))
                        .overflow_y_scroll()
                        .child(question.clone()),
                )
                .child(
                    // Keep confirmation away from the original Push and Merge buttons.
                    bar()
                        .child(self.act(
                            button("git-cancel", "Cancel").tip("Cancel  Esc"),
                            None,
                            cx,
                            |this, _, cx| this.set_phase(Phase::Ready, cx),
                        ))
                        .child(
                            self.act(
                                button("git-confirm", *title)
                                    .tip(format!("{title}  ↵"))
                                    .map(|confirm| match job {
                                        Job::Discard(..) => confirm.danger(),
                                        _ => confirm.main(),
                                    }),
                                None,
                                cx,
                                move |this, w, cx| this.start(job.clone(), w, cx),
                            ),
                        ),
                );
        }
        let changes = &snapshot.changes;
        let staged = changes.files.iter().filter(|f| f.area == Area::Staged);
        let staged = staged.count();
        let conflicts = snapshot.in_conflict().count();
        let commits = changes.commits;
        let copy = copy(&self.place);
        let base = copy.and_then(|copy| copy.tree.base.as_deref());
        let summary = match copy {
            None => match &snapshot.around {
                Some(name) => {
                    format!(
                        "All of {name}, the repository around this project, with your own edits"
                    )
                }
                None => "Your project folder, with your own edits in it".to_owned(),
            },
            Some(_) => format!(
                "{commits} {}  ·  {}",
                if commits == 1 { "commit" } else { "commits" },
                base.map_or_else(|| "No base branch".into(), |b| format!("Base  {b}"))
            ),
        };
        let nothing = if changes.branch.is_none() {
            Some("This folder isn’t on a branch right now")
        } else {
            (commits == 0).then_some("Commit something first")
        };
        let message = self.message.read(cx).value();
        footer
            .child(
                bar()
                    .items_end()
                    .child(
                        div()
                            .debug_selector(|| "git-commit-message".into())
                            .flex_1()
                            .min_w_0()
                            .child(
                                Textarea::new(&self.message)
                                    .aria_label("Commit message")
                                    .disabled(self.busy()),
                            ),
                    )
                    .child(
                        self.command(
                            button(
                                "git-commit",
                                match staged {
                                    0 => "Commit".into(),
                                    _ => format!("Commit {}", count(staged)),
                                },
                            )
                            .main()
                            // Level with a message of one line.
                            .mb(px(4.))
                            .tip(format!("Commit staged  {}", crate::shell::allow_keys(cx))),
                            match (staged > 0, message.trim().is_empty()) {
                                (false, true) => Some("Stage a file and write a message first"),
                                (false, false) => Some("Stage a file first"),
                                (true, true) => Some("Write a message first"),
                                (true, false) => None,
                            },
                            Job::Commit(message, changes.clone()),
                            cx,
                        ),
                    ),
            )
            .child(
                bar()
                    .when(conflicts > 0, |bar| {
                        bar.child(
                            div()
                                .debug_selector(|| "git-conflict-count".into())
                                .flex_shrink_0()
                                .text_color(ui::DANGER)
                                .child(format!("{} in conflict  ·", count(conflicts))),
                        )
                    })
                    .child(label(summary).text_color(ui::MUTED))
                    // What happens to the user's own branch is up to them.
                    .children(copy.map(|_| {
                        self.command(
                            button(
                                "git-merge",
                                if changes.merged { "Merged" } else { "Merge…" },
                            ),
                            if changes.merged {
                                Some("The base branch has every commit of this one")
                            } else if base.is_none() {
                                Some("This branch has no base branch to merge into")
                            } else if conflicts > 0 {
                                Some("Resolve the conflict first")
                            } else {
                                nothing
                            },
                            Job::Merge(changes.clone()),
                            cx,
                        )
                    }))
                    .children(copy.map(|_| {
                        self.command(
                            button("git-push", "Push…"),
                            if changes.has_origin {
                                nothing
                            } else {
                                Some("Set one push URL for origin before pushing")
                            },
                            Job::Push(changes.clone()),
                            cx,
                        )
                    })),
            )
    }
}

/// Text with Arabic or Hebrew in it, held to run from the left like the names
/// and the code around it. Otherwise `عربي.ts` would read as `ts.عربي`.
fn from_left(text: &SharedString) -> SharedString {
    let turns = |c: char| matches!(c, '\u{590}'..='\u{8ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{fefc}');
    match text.chars().any(turns) {
        true => format!("\u{200e}{text}").into(),
        false => text.clone(),
    }
}

impl Review {
    fn line(&self, index: usize, cx: &Context<Self>) -> AnyElement {
        let snapshot = self.snapshot.as_ref().expect("loaded file");
        let Body::Patch(patch) = &snapshot.body else {
            return div().into_any_element();
        };
        let row = div()
            .debug_selector(move || format!("git-line-{index}"))
            .w_full()
            .flex()
            .font_family(ui::code(cx))
            .text_size(ui::pt(12.))
            .line_height(ui::pt(LINE))
            .min_h(ui::pt(LINE));
        let line = match &patch.rows[index] {
            patch::Row::Line(line) => line,
            patch::Row::Gap(name) => {
                // The list measures a row without its margin.
                return div()
                    .w_full()
                    .py(px(6.))
                    .child(
                        row.px(px(13.))
                            .gap(px(10.))
                            .bg(ui::HOVER)
                            .text_color(ui::MUTED)
                            .child("⋯")
                            .child(label(from_left(name))),
                    )
                    .into_any_element();
            }
            patch::Row::Note(note) => {
                return row
                    .px(px(13.))
                    .font_family(".SystemUIFont")
                    .text_color(ui::MUTED)
                    .child(note.clone())
                    .into_any_element();
            }
        };
        let Line {
            side,
            old,
            new,
            text,
            words,
            odd,
            code,
        } = line;
        let number = |number: &Option<u32>| {
            div()
                .flex_shrink_0()
                .w(ui::pt(patch.digits as f32 * 7. + 9.))
                .text_right()
                .text_size(ui::pt(11.))
                .text_color(ui::FAINT)
                .children(number.map(|number| number.to_string()))
        };
        let signed = old.is_some() || new.is_some();
        // The base direction of code is from the left, whatever word comes first.
        let shift = from_left(text).len() - text.len();
        let shifted = |marks: &[Range<usize>]| -> Vec<_> {
            let marks = marks.iter();
            marks.map(|r| r.start + shift..r.end + shift).collect()
        };
        let code = code.iter();
        let code = code.map(|(at, ink)| {
            let style = match side {
                Side::Same => ink.style(),
                Side::Added | Side::Removed => ink.on_a_change(),
            };
            (at.start + shift..at.end + shift, style)
        });
        let shown = side.text(
            from_left(text),
            &shifted(words),
            &shifted(odd),
            code.collect(),
            &[],
        );
        let spot = snapshot.file().and_then(|file| Spot::of(file, line));
        let said = spot.as_ref().map(|spot| self.comments_at(spot, cx));
        let row = row
            .relative()
            .group("git-line")
            .pr(px(13.))
            .bg(side.ground())
            .text_color(ui::TEXT)
            .child(number(old))
            .child(number(new))
            .child(
                div()
                    .flex_shrink_0()
                    .w(ui::pt(SIGN + 5.))
                    .text_center()
                    .font_weight(FontWeight::BOLD)
                    .text_color(side.ink())
                    .when(signed, |s| s.child(side.sign())),
            )
            .child(div().flex_1().min_w_0().child(shown))
            .children(spot.map(|spot| {
                // Only the line under the pointer has it, so Tab doesn't stop at each.
                div()
                    .absolute()
                    .top_0()
                    .right(px(18.))
                    .invisible()
                    .group_hover("git-line", |s| s.visible())
                    .child(
                        button(("git-comment-on", index), "Comment")
                            .small()
                            // No higher than the line, or the next one covers it.
                            .h(ui::pt(LINE))
                            .bg(ui::RAISED)
                            .font_family(".SystemUIFont")
                            .acts_on(spot)
                            .on_click(cx.listener(|this, spot: &Spot, w, cx| {
                                this.comment_on(spot, w, cx);
                            })),
                    )
            }));
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(row)
            .children(said.into_iter().flatten())
            .into_any_element()
    }
}

impl Render for Review {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let snapshot = self.snapshot.as_ref();
        let empty = snapshot.is_none_or(|s| s.changes.files.is_empty());
        let mut card = div()
            .id("git-review")
            .debug_selector(|| "git-review".into())
            .track_focus(&self.page)
            .on_key_down(cx.listener(Self::key))
            .size_full()
            .flex()
            .flex_col()
            .text_size(ui::pt(13.))
            .child(self.header(cx))
            .children(self.views(cx).map(ui::reading))
            // Without a list something else has to hear the keys.
            .when(empty, |card| card.child(div().track_focus(&self.focus)));
        if let Some(snapshot) = &self.snapshot {
            let narrow = window.viewport_size().width < px(960.) * text_size::scale(cx);
            card = card.child(ui::reading(self.body(snapshot, narrow, window, cx)));
        }
        if let Some(notice) = &self.notice {
            let (id, color, message) = match notice {
                Ok(text) => ("git-success", ui::GOOD, text.as_str()),
                Err(text) => ("git-error", ui::DANGER, text.as_str()),
            };
            card = card.child(
                div()
                    .id(id)
                    .debug_selector(move || id.into())
                    .flex_shrink_0()
                    .max_h(relative(0.35))
                    .overflow_y_scroll()
                    .track_scroll(&self.notice_scroll)
                    .px(px(14.))
                    .py(px(8.))
                    .text_color(color)
                    .child(
                        div()
                            .debug_selector(move || format!("{id}-text"))
                            .child(message.to_owned()),
                    ),
            );
        }
        if let Some(bar) = self.comments_bar(cx) {
            let line = div().flex_shrink_0().border_t_1().border_color(ui::BORDER);
            card = card.child(ui::reading(line.py(px(8.)).child(bar)));
        }
        if let Some(snapshot) = self.snapshot.as_ref().filter(|_| !self.recent) {
            card = card.child(ui::reading(self.footer(snapshot, cx)));
        }
        card
    }
}
