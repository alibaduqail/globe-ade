use super::{Closed, Job, Phase, Review, Snapshot};
use crate::press::{Press, Serial};
use globe_core::git::{Area, Change};
use gpui::{prelude::*, *};
use gpui_component::input::Input;
use std::ffi::OsStr;

const MUTED: u32 = 0xaaa7b7;
const LAVENDER: u32 = 0xd5cafc;
const RED: u32 = 0xffafa8;
const GREEN: u32 = 0xa9e3c1;

fn bar() -> Div {
    div()
        .flex()
        .items_center()
        .flex_shrink_0()
        .px(px(14.))
        .gap(px(8.))
        .border_color(rgba(0xffffff13))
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
    fn button(
        &self,
        id: &'static str,
        title: &'static str,
        enabled: bool,
        cx: &Context<Self>,
        press: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        div()
            .id(id)
            .debug_selector(move || id.into())
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .h(px(29.))
            .px(px(11.))
            .rounded(px(8.))
            .text_color(rgb(0xdddce5))
            .bg(rgba(0xffffff0c))
            .child(title)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .when(!enabled, |s| s.opacity(0.4))
            .when(enabled, |s| {
                s.cursor_pointer()
                    .hover(|s| s.opacity(0.8))
                    .acts_on(Serial(self.revision))
                    .on_click(cx.listener(move |this, revision, window, cx| {
                        if Serial(this.revision) == *revision {
                            press(this, window, cx);
                        }
                    }))
            })
    }

    fn command(
        &self,
        id: &'static str,
        title: &'static str,
        enabled: bool,
        job: Job,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        self.button(
            id,
            title,
            enabled && matches!(self.phase, Phase::Ready),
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
            .h(px(53.))
            .border_b_1()
            .on_mouse_down(MouseButton::Left, |e, w, _| {
                if e.click_count == 2 {
                    w.zoom_window();
                }
            })
            .child(
                self.button("git-back", "‹  Back", !self.busy(), cx, |_, _, cx| {
                    cx.emit(Closed)
                }),
            )
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Changes"))
            .child(label(branch).text_color(rgb(LAVENDER)))
            .child(match &self.phase {
                Phase::Writing(stop) => {
                    let stopping = stop.stopped();
                    let title = if stopping { "Stopping…" } else { "Stop" };
                    let stop = stop.clone();
                    self.button("git-stop", title, !stopping, cx, move |_, _, cx| {
                        stop.now();
                        cx.notify();
                    })
                }
                Phase::Reading => self.button("git-refresh", "Loading…", false, cx, |_, _, _| {}),
                _ => self.command("git-refresh", "Refresh", true, Job::Refresh, cx),
            })
    }

    fn file_row(&self, index: usize, view: Entity<Self>) -> Stateful<Div> {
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
            'A' | '?' => GREEN,
            'D' | 'U' => RED,
            _ => 0xf4c779,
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
            .when(index == snapshot.index, |s| s.bg(rgba(0xb9a2ff26)))
            .child(
                div()
                    .text_color(rgb(color))
                    .font_family("Menlo")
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
                            .text_color(rgb(MUTED))
                            .child(detail),
                    ),
            )
            .when(
                matches!(self.phase, Phase::Ready) && index != snapshot.index,
                |s| {
                    let changes = snapshot.changes.clone();
                    s.cursor_pointer()
                        .hover(|s| s.bg(rgba(0xffffff0b)))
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
            .h(px(46.))
            .border_b_1()
            .child(label(path_label(file.path.as_os_str())).font_weight(FontWeight::MEDIUM));
        match file.area {
            Area::Working => {
                if matches!(file.kind, 'M' | 'D' | 'T' | '?') {
                    let title = match file.kind {
                        '?' => "Delete…",
                        _ => "Discard…",
                    };
                    let job = Job::Discard(file.clone());
                    header = header.child(
                        self.command("git-discard", title, true, job, cx)
                            .text_color(rgb(RED)),
                    );
                }
                let job = Job::Stage(vec![file.clone()]);
                header.child(
                    self.command("git-stage", "Stage", true, job, cx)
                        .text_color(rgb(GREEN)),
                )
            }
            Area::Staged => {
                let job = Job::Unstage(vec![file.clone()]);
                header.child(self.command("git-unstage", "Unstage", true, job, cx))
            }
            Area::Committed => header.child(div().text_color(rgb(MUTED)).child("Committed")),
        }
    }

    fn body(&self, snapshot: &Snapshot, narrow: bool, cx: &Context<Self>) -> Div {
        let body = div().flex().flex_1().min_h_0().overflow_hidden();
        let Some(file) = snapshot.file() else {
            return body
                .debug_selector(|| "git-empty".into())
                .items_center()
                .justify_center()
                .text_color(rgb(MUTED))
                .child("No changes in this worktree.");
        };
        let view = cx.entity();
        let files = div()
            .flex_shrink_0()
            .p(px(7.))
            .border_color(rgba(0xffffff13))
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
                            .map(|i| view.read(cx).file_row(i, view.clone()))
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
                    .text_color(rgb(RED))
                    .child(error.clone()),
            ),
            Ok(patch) if patch.rows.is_empty() => diff.child(
                div()
                    .p(px(14.))
                    .text_color(rgb(MUTED))
                    .child("No text changes."),
            ),
            Ok(patch) => {
                let rows = patch.rows.clone();
                diff.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .overflow_hidden()
                        .bg(rgb(0x17171b))
                        .child(
                            list(self.lines.clone(), move |i, _, _| {
                                line(i, &rows[i]).into_any_element()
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
            .border_color(rgba(0xffffff13))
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
                            self.button("git-cancel", "Cancel", true, cx, |this, _, cx| {
                                this.set_phase(Phase::Ready, cx)
                            }),
                        )
                        .child(
                            self.button("git-confirm", title, true, cx, move |this, w, cx| {
                                this.start(job.clone(), w, cx)
                            })
                            .bg(rgb(0x6e3e46)),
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
        let message = self.message.read(cx).value();
        footer
            .when(any_staged || !working.is_empty(), |footer| {
                footer.child(
                    bar()
                        .child(label(uncommitted).text_color(rgb(MUTED)))
                        .child(self.command(
                            "git-stage-all",
                            "Stage all",
                            !working.is_empty(),
                            Job::Stage(working),
                            cx,
                        ))
                        .child(self.command(
                            "git-unstage-all",
                            "Unstage all",
                            any_staged,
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
                            "git-commit",
                            "Commit staged",
                            any_staged && !message.trim().is_empty(),
                            Job::Commit(message, changes.clone()),
                            cx,
                        )
                        .bg(rgb(LAVENDER))
                        .text_color(rgb(0x231b34))
                        .font_weight(FontWeight::SEMIBOLD),
                    ),
            )
            .child(
                bar()
                    .child(label(summary).text_color(rgb(MUTED)))
                    .child(self.command(
                        "git-merge",
                        if changes.merged { "Merged" } else { "Merge…" },
                        count > 0 && base.is_some() && changes.branch.is_some() && !changes.merged,
                        Job::Merge(changes.clone()),
                        cx,
                    ))
                    .child(self.command(
                        "git-push",
                        if changes.has_origin {
                            "Push…"
                        } else {
                            "No origin"
                        },
                        count > 0 && changes.has_origin && changes.branch.is_some(),
                        Job::Push(changes.clone()),
                        cx,
                    )),
            )
    }
}

fn line(index: usize, (marker, text): &(char, SharedString)) -> Div {
    let row = div()
        .debug_selector(move || format!("git-line-{index}"))
        .px(px(13.))
        .font_family("Menlo")
        .text_size(px(12.))
        .line_height(px(20.))
        .min_h(px(20.));
    let row = match marker {
        '+' => row.bg(rgba(0x49bf7922)).text_color(rgb(GREEN)),
        '-' => row.bg(rgba(0xe4666c21)).text_color(rgb(RED)),
        '@' => row.bg(rgba(0x7d94ff16)).text_color(rgb(0xaacbff)),
        ' ' => row.text_color(rgb(0xd3d0de)),
        _ => row.text_color(rgb(MUTED)),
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
                Ok(text) => ("git-success", GREEN, text.as_str()),
                Err(text) => ("git-error", RED, text.as_str()),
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
                    .text_color(rgb(color))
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
