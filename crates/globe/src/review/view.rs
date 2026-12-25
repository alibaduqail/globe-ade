use super::{Closed, Job, Phase, Review, Snapshot};
use crate::{
    press::{Press, Serial},
    ui::{self, Button, button},
};
use globe_core::git::{Area, Change};
use gpui::{prelude::*, *};
use gpui_component::input::Input;
use std::ffi::OsStr;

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
    div()
        .min_w_0()
        .flex_1()
        .truncate()
        .text_ellipsis_middle()
        .child(text)
}

fn path_label(path: &OsStr) -> String {
    match path.to_str() {
        Some(s) if !s.chars().any(char::is_control) => s.to_owned(),
        _ => format!("{path:?}"),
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
    fn waiting(&self) -> Option<&'static str> {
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
                if let Some((title, question)) = job.confirmation(&this.target) {
                    this.notice = None;
                    this.set_phase(
                        Phase::Confirm {
                            job: job.clone(),
                            title,
                            question,
                        },
                        cx,
                    );
                } else {
                    if let Job::Commit(message, _) = &job
                        && message != &this.message.read(cx).value()
                    {
                        return;
                    }
                    this.start(job.clone(), window, cx);
                }
            },
        )
    }

    fn header(&self, cx: &Context<Self>) -> Div {
        let branch = match &self.snapshot {
            Some(snapshot) => {
                let branch = snapshot.changes.branch.clone();
                branch.unwrap_or_else(|| "Not on a branch right now".into())
            }
            None => self.target.tree.branch.clone(),
        };
        bar()
            .h(ui::HEADER)
            .border_b_1()
            .on_mouse_down(MouseButton::Left, |e, w, _| {
                if e.click_count == 2 {
                    w.zoom_window();
                }
            })
            .child(
                self.act(
                    button("git-back", "‹ Chat").small().name("Back to chat"),
                    self.busy().then_some("Wait until Git is done"),
                    cx,
                    |_, _, cx| cx.emit(Closed),
                ),
            )
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Changes"))
            .child(label(branch).text_color(ui::ACCENT))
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
    }

    fn file_row(&self, index: usize, view: Entity<Self>, cx: &App) -> Stateful<Div> {
        let snapshot = self.snapshot.as_ref().expect("loaded file list");
        let file = &snapshot.changes.files[index];
        let area = match file.area {
            Area::Working if file.kind == 'U' => "Conflict",
            Area::Working if file.kind == '?' => "Untracked",
            Area::Working => "Unstaged",
            Area::Staged => "Staged",
            Area::Committed => "Committed",
        };
        let color = match file.kind {
            'A' | '?' => ui::GOOD,
            'D' | 'U' => ui::DANGER,
            _ => ui::WARNING,
        };
        let name = path_label(file.path.file_name().unwrap_or_default());
        let parent = file.path.parent().filter(|p| !p.as_os_str().is_empty());
        let detail = parent.map_or_else(
            || area.to_owned(),
            |p| format!("{area}  ·  {}", path_label(p.as_os_str())),
        );
        div()
            .id(("git-file", index))
            .debug_selector(move || format!("git-file-{index}"))
            .w_full()
            .h(px(44.))
            .flex()
            .items_center()
            .gap(px(9.))
            .px(px(11.))
            .rounded(px(8.))
            .when(index == snapshot.index, |s| s.bg(ui::SELECTED))
            .child(
                div()
                    .text_color(color)
                    .font_family(ui::code(cx))
                    .child(file.kind.to_string()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().text_ellipsis_middle().child(name))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(ui::MUTED)
                            .child(detail),
                    ),
            )
            .when(
                matches!(self.phase, Phase::Ready) && index != snapshot.index,
                |s| {
                    let changes = snapshot.changes.clone();
                    s.cursor_pointer()
                        .hover(|s| s.bg(ui::HOVER))
                        .acts_on(Serial(self.revision))
                        .on_click(move |revision, window, cx| {
                            view.update(cx, |this, cx| {
                                if Serial(this.revision) == *revision {
                                    this.start(Job::Select(changes.clone(), index), window, cx);
                                }
                            })
                        })
                },
            )
    }

    fn patch_header(&self, file: &Change, cx: &Context<Self>) -> Div {
        let mut header = bar()
            .h(ui::HEADER)
            .border_b_1()
            .child(label(path_label(file.path.as_os_str())).font_weight(FontWeight::MEDIUM));
        match file.area {
            Area::Working => {
                if matches!(file.kind, 'M' | 'D' | 'T' | '?') {
                    let title = match file.kind {
                        '?' => "Delete…",
                        _ => "Discard…",
                    };
                    header = header.child(self.command(
                        button("git-discard", title).small().danger(),
                        None,
                        Job::Discard(file.clone()),
                        cx,
                    ));
                }
                let job = Job::Stage(vec![file.clone()]);
                header.child(
                    self.command(button("git-stage", "Stage").small(), None, job, cx),
                )
            }
            Area::Staged => header.child(self.command(
                button("git-unstage", "Unstage").small(),
                None,
                Job::Unstage(vec![file.clone()]),
                cx,
            )),
            Area::Committed => header.child(div().text_color(ui::MUTED).child("Committed")),
        }
    }

    fn body(&self, snapshot: &Snapshot, narrow: bool, cx: &Context<Self>) -> Div {
        let body = div().flex().flex_1().min_h_0().overflow_hidden();
        let Some(file) = snapshot.file() else {
            return body
                .debug_selector(|| "git-empty".into())
                .items_center()
                .justify_center()
                .text_color(ui::MUTED)
                .child("No changes in this worktree.");
        };
        let view = cx.entity();
        let files = div()
            .flex_shrink_0()
            .p(px(7.))
            .border_color(ui::BORDER)
            .when(narrow, |s| s.h(relative(0.32)).border_b_1())
            .when(!narrow, |s| {
                s.w(relative(0.29)).max_w(px(310.)).border_r_1()
            })
            .child(
                uniform_list(
                    "git-files",
                    snapshot.changes.files.len(),
                    move |range, _, cx| {
                        range
                            .map(|i| view.read(cx).file_row(i, view.clone(), cx))
                            .collect()
                    },
                )
                .track_scroll(&self.files)
                .size_full(),
            );
        let diff = div()
            .debug_selector(|| "git-diff".into())
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.patch_header(file, cx));
        let diff = match &snapshot.patch {
            Err(error) => diff.child(
                div()
                    .debug_selector(|| "git-preview-error".into())
                    .p(px(14.))
                    .text_color(ui::DANGER)
                    .child(error.clone()),
            ),
            Ok(patch) if patch.rows.is_empty() => diff.child(
                div()
                    .p(px(14.))
                    .text_color(ui::MUTED)
                    .child("No text changes."),
            ),
            Ok(patch) => {
                let rows = patch.rows.clone();
                diff.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .overflow_hidden()
                        .bg(ui::SUNKEN)
                        .child(
                            list(self.lines.clone(), move |i, _, cx| {
                                line(i, &rows[i], cx).into_any_element()
                            })
                            .size_full()
                            .py(px(8.)),
                        ),
                )
            }
        };
        body.when(narrow, |s| s.flex_col()).child(files).child(diff)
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
                        .max_h(px(60.))
                        .overflow_y_scroll()
                        .child(question.clone()),
                )
                .child(
                    // Keep confirmation away from the original Push and Merge buttons.
                    bar()
                        .child(
                            self.act(button("git-cancel", "Cancel"), None, cx, |this, _, cx| {
                                this.set_phase(Phase::Ready, cx)
                            }),
                        )
                        .child(
                            self.act(
                                button("git-confirm", *title).map(|confirm| match job {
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
        let (working, staged) = (snapshot.all(Area::Working), snapshot.all(Area::Staged));
        let left = changes.files.iter().filter(|f| f.area == Area::Working);
        let uncommitted = format!("{} unstaged  ·  {} staged", left.count(), staged.len());
        let any_staged = !staged.is_empty();
        let count = changes.commits;
        let base = self.target.tree.base.as_deref();
        let summary = format!(
            "{count} {}  ·  {}",
            if count == 1 { "commit" } else { "commits" },
            base.map_or_else(|| "No base branch".into(), |b| format!("Base  {b}"))
        );
        let nothing = if changes.branch.is_none() {
            Some("This folder isn’t on a branch right now")
        } else {
            (count == 0).then_some("Commit something first")
        };
        let message = self.message.read(cx).value();
        footer
            .when(any_staged || !working.is_empty(), |footer| {
                footer.child(
                    bar()
                        .child(label(uncommitted).text_color(ui::MUTED))
                        .child(self.command(
                            button("git-stage-all", "Stage all").small(),
                            working.is_empty().then_some("Everything is staged"),
                            Job::Stage(working),
                            cx,
                        ))
                        .child(self.command(
                            button("git-unstage-all", "Unstage all").small(),
                            (!any_staged).then_some("Nothing is staged"),
                            Job::Unstage(staged),
                            cx,
                        )),
                )
            })
            .child(
                bar()
                    .child(
                        div()
                            .debug_selector(|| "git-commit-message".into())
                            .flex_1()
                            .min_w_0()
                            .child(
                                Input::new(&self.message)
                                    .aria_label("Commit message")
                                    .disabled(self.busy()),
                            ),
                    )
                    .child(
                        self.command(
                            button("git-commit", "Commit staged").main(),
                            match (any_staged, message.trim().is_empty()) {
                                (false, _) => Some("Stage a file and write a message first"),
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
                    .child(label(summary).text_color(ui::MUTED))
                    .child(self.command(
                        button(
                            "git-merge",
                            if changes.merged { "Merged" } else { "Merge…" },
                        ),
                        if changes.merged {
                            Some("The base branch has every commit of this one")
                        } else if base.is_none() {
                            Some("This branch has no base branch to merge into")
                        } else {
                            nothing
                        },
                        Job::Merge(changes.clone()),
                        cx,
                    ))
                    .child(self.command(
                        button("git-push", "Push…"),
                        if changes.has_origin {
                            nothing
                        } else {
                            Some("This project has no remote repository named origin")
                        },
                        Job::Push(changes.clone()),
                        cx,
                    )),
            )
    }
}

fn line(index: usize, (marker, text): &(char, SharedString), cx: &App) -> Div {
    let row = div()
        .debug_selector(move || format!("git-line-{index}"))
        .px(px(13.))
        .font_family(ui::code(cx))
        .text_size(px(12.))
        .line_height(px(20.))
        .min_h(px(20.));
    let row = match marker {
        '+' => row.bg(rgba(0x49bf7922)).text_color(ui::GOOD),
        '-' => row.bg(rgba(0xe4666c21)).text_color(ui::DANGER),
        '@' => row.bg(rgba(0x7d94ff16)).text_color(rgb(0xaacbff)),
        ' ' => row.text_color(ui::TEXT),
        _ => row.text_color(ui::MUTED),
    };
    row.child(text.clone())
}

impl Render for Review {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut card = div()
            .id(("git-review", self.revision))
            .debug_selector(|| "git-review".into())
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .text_size(px(13.))
            .child(self.header(cx));
        if let Some(snapshot) = &self.snapshot {
            card = card.child(self.body(snapshot, window.viewport_size().width < px(960.), cx));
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
        if let Some(snapshot) = &self.snapshot {
            card = card.child(self.footer(snapshot, cx));
        }
        card
    }
}
