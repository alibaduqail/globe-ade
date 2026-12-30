//! A GitHub file is a patch for a particular PR revision, never a path on this Mac.
use super::{GitHub, column, row};
use crate::{
    press::Press,
    shell::{ReviewedDiff, ReviewedPatch},
    split_diff::{Kind, Mode, Unified, hunk},
    ui::{self, button},
};
use globe_core::{
    git::github::{self, Change, FILES_PER_PAGE, Pull, ReviewLine},
    readable::visible,
};
use gpui::{prelude::*, *};
use gpui_component::input::Textarea;
use std::{
    collections::{HashSet, VecDeque},
    sync::Arc,
};

struct File {
    change: Change,
    patch: Option<Arc<ReviewedPatch>>,
    positions: Arc<Vec<Option<(bool, u32)>>>,
}

fn positions(text: &str) -> Vec<Option<(bool, u32)>> {
    let mut parser = Unified::default();
    let (mut before, mut after) = (0, 0);
    text.lines()
        .take(100_000)
        .map(|line| {
            let kind = parser.classify(line);
            let pos = match kind {
                Kind::Removed => Some((true, before)),
                Kind::Added => Some((false, after)),
                _ => None,
            };
            match kind {
                Kind::Removed => before += 1,
                Kind::Added => after += 1,
                Kind::Context => {
                    before += 1;
                    after += 1;
                }
                _ => {
                    if let Some(([(old, _), (new, _)], _)) = hunk(line) {
                        before = old;
                        after = new;
                    }
                }
            }
            pos
        })
        .collect()
}

pub(super) fn line_note(line: &ReviewLine) -> Div {
    column()
        .child(format!(
            "{} · {} line {}",
            visible(&line.path),
            if line.before { "Old" } else { "New" },
            line.number
        ))
        .child(
            div()
                .text_color(ui::MUTED)
                .child(visible(&line.quote).into_owned()),
        )
}

fn prepare(changes: Vec<Change>) -> Vec<File> {
    changes
        .into_iter()
        .map(|mut change| {
            let positions = Arc::new(change.patch.as_deref().map(positions).unwrap_or_default());
            let patch = change
                .patch
                .take()
                .map(|text| Arc::new(ReviewedPatch::new(text, Vec::new())));
            File {
                change,
                patch,
                positions,
            }
        })
        .collect()
}

struct ReadFiles {
    id: String,
    head: String,
    base: String,
    paths: HashSet<String>,
}

impl ReadFiles {
    fn matches(&self, pr: &Pull) -> bool {
        self.id == pr.id && self.head == pr.head && self.base == pr.base_oid
    }
}

#[derive(Default)]
pub(super) struct Viewed(VecDeque<ReadFiles>);

impl Viewed {
    fn paths(&self, pr: &Pull) -> Option<&HashSet<String>> {
        self.0
            .iter()
            .find(|set| set.matches(pr))
            .map(|set| &set.paths)
    }

    fn count(&self, pr: &Pull) -> usize {
        self.paths(pr).map_or(0, HashSet::len)
    }

    fn toggle(&mut self, pr: &Pull, path: &str) {
        if let Some(set) = self.0.iter_mut().find(|set| set.matches(pr)) {
            if !set.paths.remove(path) {
                set.paths.insert(path.to_owned());
            }
        } else {
            self.0.push_front(ReadFiles {
                id: pr.id.clone(),
                head: pr.head.clone(),
                base: pr.base_oid.clone(),
                paths: HashSet::from([path.to_owned()]),
            });
            self.0.truncate(8);
        }
    }
}

#[derive(Default)]
pub(super) struct Files {
    loading: bool,
    error: Option<String>,
    page: u64,
    files: Vec<File>,
    selected: Option<usize>,
    diff: Option<ReviewedDiff>,
    mode: Mode,
    pub(super) draft: Option<ReviewLine>,
}

impl Files {
    pub(super) fn empty(&self) -> bool {
        !self.loading && self.files.is_empty()
    }

    fn select(&mut self, path: &str) {
        self.selected = self.files.iter().position(|file| file.change.path == path);
        self.diff = self
            .selected
            .and_then(|index| self.files[index].patch.clone())
            .map(ReviewedDiff::new);
    }
}

impl GitHub {
    pub(super) fn fetch_files(&mut self, page: u64, cx: &mut Context<Self>) {
        self.load_file_page(page, None, cx);
    }

    pub(super) fn open_guide_file(&mut self, page: u64, path: &str, cx: &mut Context<Self>) {
        if self.files.loading || self.loading {
            return;
        }
        self.tab = super::Tab::Files;
        self.revision += 1;
        self.files.error = None;
        if self.files.page == page && self.files.files.iter().any(|file| file.change.path == path) {
            self.files.select(path);
        } else {
            self.load_file_page(page, Some(path.to_owned()), cx);
        }
        cx.notify();
    }

    fn load_file_page(&mut self, page: u64, path: Option<String>, cx: &mut Context<Self>) {
        let Some(snapshot) = self.snapshot.clone() else {
            return;
        };
        if self.files.loading
            || !snapshot.pr.as_ref().is_some_and(|pr| {
                (pr.open() || self.browser.selection.is_some())
                    && page < pr.files.div_ceil(FILES_PER_PAGE)
            })
        {
            return;
        }
        self.files.loading = true;
        self.files.error = None;
        let target = self.target.clone();
        let selected = self.browser.selection.is_some();
        cx.spawn(async move |this, cx| {
            let expected = snapshot.clone();
            let result = cx
                .background_spawn(async move {
                    if selected {
                        github::Reader::open(&target, Some(&expected.repo))?
                            .reviewed(&expected)?
                            .files(page)
                            .map(prepare)
                    } else {
                        github::files(target, &expected, page).map(prepare)
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if !this
                    .snapshot
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &snapshot))
                {
                    return;
                }
                this.files.loading = false;
                match result {
                    Ok(files) => {
                        this.files.files = files;
                        this.files.page = page;
                        this.files.selected = None;
                        this.files.diff = None;
                        if let Some(path) = path {
                            this.files.select(&path);
                        }
                    }
                    Err(error) => this.files.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn patches(&self, pr: &Pull, cx: &mut Context<Self>) -> Div {
        let files = &self.files;
        if let Some(line) = &files.draft {
            return column()
                .child(line_note(line))
                .child(
                    div().debug_selector(|| "pr-line-text".into()).child(
                        Textarea::new(&self.reply)
                            .h(px(86.))
                            .aria_label("Comment on this line"),
                    ),
                )
                .child(
                    row()
                        .child(
                            button("pr-line-cancel", "Cancel")
                                .acts_on(self.shown())
                                .on_click(cx.listener(|this, _, w, cx| {
                                    this.files.draft = None;
                                    this.reply
                                        .update(cx, |input, cx| input.set_value("", w, cx));
                                    this.error = None;
                                    this.revision += 1;
                                    cx.notify();
                                })),
                        )
                        .child(
                            button("pr-line-review", "Review comment")
                                .acts_on(self.shown())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(line) = this.files.draft.clone() {
                                        let body = this.reply.read(cx).value().to_string();
                                        this.change(github::Action::Inline(line, body), cx);
                                    }
                                })),
                        ),
                );
        }
        if files.loading {
            return column().child("Loading published changes…");
        }
        if let Some(error) = &files.error {
            return column().child(div().text_color(ui::DANGER).child(error.clone()));
        }
        if let Some(file) = files.selected.and_then(|index| files.files.get(index)) {
            let mut view = column().child(
                row()
                    .child(
                        button("pr-files-back", "All files")
                            .small()
                            .acts_on(self.shown())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.files.diff = None;
                                this.files.selected = None;
                                this.revision += 1;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .child(visible(&file.change.path).into_owned()),
                    )
                    .when_some(file.patch.clone(), |bar, copy| {
                        bar.child(
                            button("pr-diff-copy", "Copy")
                                .small()
                                .tip("Copy the published patch")
                                .acts_on(self.shown())
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(copy.copy()))
                                }),
                        )
                        .child(
                            button("pr-diff-mode", files.mode.label())
                                .small()
                                .tip(files.mode.tip())
                                .acts_on(files.mode)
                                .on_click(cx.listener(|this, mode: &Mode, _, cx| {
                                    this.files.mode = mode.next();
                                    cx.notify();
                                })),
                        )
                    }),
            );
            let path = file.change.path.clone();
            let viewed = self
                .viewed
                .paths(pr)
                .is_some_and(|files| files.contains(&path));
            view = view.child(
                row()
                    .child(
                        button(
                            "pr-file-viewed",
                            if viewed { "Viewed ✓" } else { "Mark viewed" },
                        )
                        .small()
                        .selected(viewed)
                        .tip("Track progress in this panel for this version of the pull request.")
                        .acts_on(self.shown())
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if let Some(pr) = view.snapshot.as_ref().and_then(|s| s.pr.as_ref()) {
                                view.viewed.toggle(pr, &path);
                                cx.notify();
                            }
                        })),
                    )
                    .child(div().text_color(ui::MUTED).child(format!(
                        "{} of {} viewed",
                        self.viewed.count(pr),
                        pr.files
                    ))),
            );
            if let Some(previous) = &file.change.previous {
                view = view.child(format!("Renamed from {}", visible(previous)));
            }
            if !file.change.complete {
                view = view.child(div().text_color(ui::WARNING).child(
                    "GitHub omitted some or all of this patch. Open the PR on GitHub for details.",
                ));
            }
            return view.when_some(files.diff.as_ref(), |view, diff| {
                let patch = file.patch.clone();
                let positions = file.positions.clone();
                let mode = files.mode;
                let page = files.page;
                let path = file.change.path.clone();
                let serial = self.shown();
                let owner = cx.weak_entity();
                let open = pr.open();
                let lines = diff.lines_with(mode, cx, move |index, row| {
                    if !open || mode != Mode::Unified {
                        return row;
                    }
                    let Some(&(before, number)) = positions.get(index).and_then(Option::as_ref)
                    else {
                        return row;
                    };
                    let Some(quote) = patch
                        .as_ref()
                        .and_then(|p| p.diff_line(index))
                        .filter(|quote| quote.len() <= 4096)
                    else {
                        return row;
                    };
                    let target = ReviewLine {
                        page,
                        path: path.clone(),
                        before,
                        number,
                        row: index,
                        quote: quote.to_owned(),
                    };
                    let owner = owner.clone();
                    let title = format!(
                        "Comment on {} line {}",
                        if before { "old" } else { "new" },
                        number
                    );
                    div().child(
                        row.id(("pr-line", index))
                            .debug_selector(move || format!("pr-line-{index}"))
                            .role(Role::Button)
                            .aria_label(title)
                            .cursor_pointer()
                            .hover(|s| s.bg(ui::HOVER))
                            .acts_on(serial)
                            .on_click(move |serial, _, cx| {
                                let _ = owner.update(cx, |this, cx| {
                                    if this.shown() != *serial || this.loading {
                                        return;
                                    }
                                    this.files.draft = Some(target.clone());
                                    this.revision += 1;
                                    cx.notify();
                                });
                            }),
                    )
                });
                view.child(div().text_color(ui::MUTED).child(if mode == Mode::Unified {
                    "Select an added or removed line to comment."
                } else {
                    "Switch to Unified to comment on a line."
                }))
                .child(
                    div()
                        .debug_selector(|| "pr-patch".into())
                        .h(px(310.))
                        .w_full()
                        .child(lines),
                )
            });
        }
        let pages = pr.files.div_ceil(FILES_PER_PAGE);
        let page = files.page;
        let mut view = column().child(
            row()
                .child(div().flex_1().child(format!(
                    "{} {} · +{} −{}",
                    pr.files,
                    if pr.files == 1 { "file" } else { "files" },
                    pr.additions,
                    pr.deletions
                )))
                .when(pages > 1, |bar| {
                    bar.child(format!("{} / {pages}", page + 1))
                })
                .when(page > 0, |bar| {
                    bar.child(
                        button("pr-files-prev", "Previous")
                            .small()
                            .acts_on(self.shown())
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.fetch_files(page - 1, cx)),
                            ),
                    )
                })
                .when(page + 1 < pages, |bar| {
                    bar.child(
                        button("pr-files-next", "Next")
                            .small()
                            .acts_on(self.shown())
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.fetch_files(page + 1, cx)),
                            ),
                    )
                }),
        );
        let viewed = self.viewed.paths(pr);
        view = view.child(div().text_color(ui::MUTED).child(format!(
            "{} of {} viewed in this panel",
            self.viewed.count(pr),
            pr.files
        )));
        for (i, file) in files.files.iter().enumerate() {
            let change = &file.change;
            let read = viewed.is_some_and(|paths| paths.contains(&change.path));
            view = view.child(
                row()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(visible(&change.path).into_owned()),
                    )
                    .child(
                        div()
                            .text_color(ui::GOOD)
                            .child(format!("+{}", change.additions)),
                    )
                    .child(
                        div()
                            .text_color(ui::DANGER)
                            .child(format!("−{}", change.deletions)),
                    )
                    .child(
                        button(("pr-file", i), if read { "Viewed ✓" } else { "View" })
                            .small()
                            .selected(read)
                            .tip(format!("{} · {}", visible(&change.path), change.status))
                            .acts_on((self.shown(), change.path.clone()))
                            .on_click(cx.listener(
                                |this, (_, path): &(crate::press::Serial, String), _, cx| {
                                    this.files.select(path);
                                    this.revision += 1;
                                    cx.notify();
                                },
                            )),
                    ),
            );
        }
        view
    }
}

#[cfg(test)]
mod tests {
    use super::{Change, prepare};
    use crate::github::tests::{click, panel};
    use globe_engine::{
        engine::{Engine, ThreadHandle},
        history::Record,
        links::{Item, Kind},
        models::Model,
    };
    use gpui::TestAppContext;
    use serde_json::json;

    fn guide_thread(engine: &Engine, saved: bool) -> ThreadHandle {
        let mut record = json!(Record::new("/nonexistent/project".into()));
        let mut link =
            json!(Item::parse(Kind::Pull, "https://github.com/example/app/pull/42").unwrap());
        link["guide_failure"] = json!({
            "head":"b".repeat(40), "failed":"2026-12-02T00:00:00Z", "detail":"GitHub took too long to respond."
        });
        if saved {
            link["guide"] = json!({
                "head":"b".repeat(40),"base":"c".repeat(40),"total":1,"generated":"2026-12-01T00:00:00Z",
                "stops":[{"path":"src/sidebar.rs","page":0,"focus":"Implementation",
                    "status":"modified","additions":1,"deletions":1,"anchor":{"old":false,"line":1}}]
            });
        }
        record["links"] = json!([link]);
        engine.adopt(serde_json::from_value(record).unwrap(), Model::default())
    }

    #[gpui::test]
    fn first_guide_failure_is_visible_without_a_saved_tour(cx: &mut TestAppContext) {
        let (view, w) = panel(cx, true);
        let engine = Engine::new(None);
        let thread = guide_thread(&engine, false);
        view.update(w, |view, cx| {
            view.thread = Some(thread);
            cx.notify();
        });
        w.run_until_parked();
        click(w, "pr-guide");
        assert!(w.debug_bounds("pr-guide-failed").is_some());
        assert!(w.debug_bounds("pr-guide-file-0").is_none());
        engine.shutdown();
    }

    #[gpui::test]
    fn guide_opens_the_published_patch_only_for_the_saved_revision(cx: &mut TestAppContext) {
        let (view, w) = panel(cx, true);
        w.simulate_resize(gpui::size(gpui::px(430.), gpui::px(720.)));
        let engine = Engine::new(None);
        let thread = guide_thread(&engine, true);
        view.update(w, |view, cx| {
            view.thread = Some(thread);
            view.files.files = prepare(vec![Change {
                path: "src/sidebar.rs".into(),
                previous: None,
                status: "modified".into(),
                additions: 1,
                deletions: 1,
                patch: Some("@@ -1 +1 @@\n-old\n+new".into()),
                complete: true,
            }]);
            cx.notify();
        });
        w.run_until_parked();
        click(w, "pr-guide");
        assert!(w.debug_bounds("pr-guide-failed").is_some());
        click(w, "pr-guide-file-0");
        assert!(w.debug_bounds("pr-patch").is_some());
        click(w, "pr-guide");
        view.update(w, |view, cx| {
            let snapshot = std::sync::Arc::make_mut(view.snapshot.as_mut().unwrap());
            snapshot.pr.as_mut().unwrap().base_oid = "f".repeat(40);
            cx.notify();
        });
        w.run_until_parked();
        assert!(w.debug_bounds("pr-review-guide").is_some());
        assert!(w.debug_bounds("pr-guide-file-0").is_none());
        engine.shutdown();
    }

    #[gpui::test]
    fn a_published_patch_can_be_compared_and_closed_without_opening_a_local_path(
        cx: &mut TestAppContext,
    ) {
        let (view, w) = panel(cx, true);
        view.update(w, |view, cx| {
            view.files.files = prepare(vec![Change {
                path: "src/sidebar.rs".into(),
                previous: None,
                status: "modified".into(),
                additions: 1,
                deletions: 1,
                patch: Some("@@ -1 +1 @@\n-old\n+new".into()),
                complete: true,
            }]);
            cx.notify();
        });
        w.run_until_parked();
        click(w, "pr-files");
        click(w, "pr-file-0");
        assert!(w.debug_bounds("pr-patch").is_some());
        click(w, "pr-file-viewed");
        view.read_with(w, |v, _| {
            let pr = v.snapshot.as_ref().unwrap().pr.as_ref().unwrap();
            assert_eq!(v.viewed.count(pr), 1);
            let mut changed = pr.clone();
            changed.head = "d".repeat(40);
            assert_eq!(v.viewed.count(&changed), 0);
        });
        click(w, "pr-file-viewed");
        view.read_with(w, |v, _| {
            let pr = v.snapshot.as_ref().unwrap().pr.as_ref().unwrap();
            assert_eq!(v.viewed.count(pr), 0);
        });
        click(w, "pr-diff-copy");
        assert_eq!(
            w.read_from_clipboard().unwrap().text().as_deref(),
            Some("@@ -1 +1 @@\n-old\n+new")
        );
        click(w, "pr-line-2");
        click(w, "pr-line-text");
        w.simulate_input("Check this line.");
        click(w, "pr-line-review");
        view.read_with(w,|v,_|assert!(matches!(&v.review,Some(crate::github::Publication::Change(globe_core::git::github::Action::Inline(line,body))) if line.path=="src/sidebar.rs" && line.number==1 && !line.before && line.quote=="+new" && body=="Check this line.")));
        click(w, "pr-edit");
        click(w, "pr-line-cancel");
        click(w, "pr-diff-mode");
        assert!(w.debug_bounds("remote-diff-before").is_some());
        click(w, "pr-files-back");
        assert!(w.debug_bounds("pr-patch").is_none());
    }
}
