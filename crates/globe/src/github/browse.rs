use super::{GitHub, Tab, column, files, heading, row};
use crate::ui::{self, button};
use globe_core::git::github::{Filter, Matches, Reader, Stage};
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputEvent, InputState};

pub(super) struct Browser {
    pub visible: bool,
    pub selection: Option<(String, u64)>,
    input: Entity<InputState>,
    pub(super) results: Option<Matches>,
    filter: Filter,
    query: String,
    history: Vec<String>,
}

impl Browser {
    pub(super) fn new(w: &mut Window, cx: &mut Context<GitHub>) -> Self {
        let input = cx.new(|cx| InputState::new(w, cx).placeholder("Search or enter #number"));
        cx.subscribe(&input, |view, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) && view.browser.visible {
                view.search(view.browser.filter, cx);
            }
        })
        .detach();
        Self {
            visible: false,
            selection: None,
            input,
            results: None,
            filter: Filter::Open,
            query: String::new(),
            history: Vec::new(),
        }
    }
}

impl GitHub {
    pub(super) fn show_browser(&mut self, cx: &mut Context<Self>) {
        if self.loading || self.publishing || self.review.is_some() {
            return;
        }
        if !self.can_change_repository(cx) {
            self.error =
                Some("Finish or clear your draft before browsing other pull requests.".into());
            cx.notify();
            return;
        }
        self.browser.visible = !self.browser.visible;
        self.revision += 1;
        self.error = None;
        self.notice = None;
        if self.browser.visible && self.browser.results.is_none() {
            self.load_page(cx);
        }
        cx.notify();
    }

    fn search(&mut self, filter: Filter, cx: &mut Context<Self>) {
        if self.loading || !self.browser.visible {
            return;
        }
        let query = self.browser.input.read(cx).value().trim().to_string();
        if let Ok(number) = query.trim_start_matches('#').parse::<u64>()
            && let Some(repo) = self
                .browser
                .results
                .as_ref()
                .map(|p| p.repository.clone())
                .or_else(|| self.snapshot.as_ref().map(|s| s.repo.clone()))
        {
            self.select(Some((repo, number)), cx);
            return;
        }
        self.browser.filter = filter;
        self.browser.query = query;
        self.browser.history.clear();
        self.load_page(cx);
    }

    pub(super) fn load_page(&mut self, cx: &mut Context<Self>) {
        if self.loading || !self.browser.visible {
            return;
        }
        let repo = self
            .snapshot
            .as_ref()
            .map(|s| s.repo.clone())
            .or_else(|| self.browser.results.as_ref().map(|p| p.repository.clone()));
        self.loading = true;
        self.error = None;
        self.notice = None;
        self.revision += 1;
        self.browser.results = None;
        let target = self.target.clone();
        let filter = self.browser.filter;
        let query = self.browser.query.clone();
        let cursor = self.browser.history.last().cloned();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    Reader::open(&target, repo.as_deref())?.search(
                        filter,
                        &query,
                        cursor.as_deref(),
                    )
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.loading = false;
                view.revision += 1;
                match result {
                    Ok(matches) => view.browser.results = Some(matches),
                    Err(error) => view.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn select(&mut self, selection: Option<(String, u64)>, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        if !self.can_change_repository(cx) {
            self.error = Some("Save or clear your draft before changing pull requests.".into());
            cx.notify();
            return;
        }
        self.browser.visible = false;
        self.browser.selection = selection;
        self.snapshot = None;
        self.files = files::Files::default();
        self.feedback_page = 0;
        self.tab = Tab::Discussion;
        self.error = None;
        self.notice = None;
        self.revision += 1;
        self.refresh(cx);
    }

    pub(super) fn results(&self, cx: &mut Context<Self>) -> Div {
        let search = row()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.browser.input).aria_label("Find a pull request")),
            )
            .child(
                button("pr-search", "Search")
                    .small()
                    .acts_on(self.shown())
                    .on_click(cx.listener(|view, _, _, cx| view.search(view.browser.filter, cx))),
            );
        let mut filters = row().flex_wrap().gap(px(4.));
        for (id, name, filter) in [
            ("open", "Open", Filter::Open),
            ("review", "To review", Filter::Reviewing),
            ("mine", "Mine", Filter::Authored),
            ("merged", "Merged", Filter::Merged),
            ("closed", "Closed", Filter::Closed),
            ("all", "All", Filter::All),
        ] {
            filters = filters.child(
                button(id, name)
                    .small()
                    .selected(filter == self.browser.filter)
                    .acts_on(self.shown())
                    .on_click(cx.listener(move |view, _, _, cx| view.search(filter, cx))),
            );
        }
        let mut list = column()
            .child(heading("Pull requests"))
            .child(search)
            .child(filters);
        let Some(results) = &self.browser.results else {
            return list;
        };
        let mut pages = row().child(
            div()
                .flex_1()
                .text_color(ui::MUTED)
                .child(format!("Page {}", self.browser.history.len() + 1)),
        );
        if !self.browser.history.is_empty() {
            pages = pages.child(
                button("pr-results-prev", "Previous")
                    .small()
                    .acts_on(self.shown())
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.browser.history.pop();
                        view.load_page(cx);
                    })),
            );
        }
        if let Some(cursor) = results.next.clone() {
            pages = pages.child(
                button("pr-results-next", "Next")
                    .small()
                    .acts_on(self.shown())
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.browser.history.push(cursor.clone());
                        view.load_page(cx);
                    })),
            );
        }
        if !self.browser.history.is_empty() || results.next.is_some() {
            list = list.child(pages);
        }
        if results.items.is_empty() {
            return list.child(
                div()
                    .text_color(ui::MUTED)
                    .child("No matching pull requests."),
            );
        }
        for (i, item) in results.items.iter().enumerate() {
            let number = item.number;
            let repo = results.repository.clone();
            let stage = match item.stage {
                Stage::Open => "Open",
                Stage::Draft => "Draft",
                Stage::Merged => "Merged",
                Stage::Closed => "Closed",
            };
            let (state, color) = match item.checks.as_deref() {
                Some("SUCCESS") => ("Checks passed", ui::GOOD),
                Some("FAILURE" | "ERROR") => ("Checks failed", ui::DANGER),
                Some(_) => ("Checks running", ui::WARNING),
                None => ("", ui::MUTED),
            };
            let branch = format!("@{} · {} → {}", item.author, item.branch, item.base);
            list = list.child(
                column()
                    .gap(px(4.))
                    .rounded(px(8.))
                    .p(px(10.))
                    .bg(ui::RAISED)
                    .child(
                        row()
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .child(item.title.clone()),
                            )
                            .child(
                                button(("pr-result", i), format!("#{number}"))
                                    .small()
                                    .tip("Open this pull request")
                                    .acts_on(self.shown())
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        view.select(Some((repo.clone(), number)), cx)
                                    })),
                            ),
                    )
                    .child(
                        row()
                            .text_color(ui::MUTED)
                            .child(stage)
                            .child(div().flex_1().min_w_0().truncate().child(branch))
                            .child(div().text_color(color).child(state)),
                    ),
            );
        }
        list
    }
}

#[cfg(test)]
mod tests {
    use crate::github::tests::{click, panel};
    use globe_core::git::github::{Match, Matches, Stage};
    use gpui::TestAppContext;

    #[gpui::test]
    fn the_repository_list_returns_to_the_same_pr_and_guards_an_unsent_comment(
        cx: &mut TestAppContext,
    ) {
        let (view, w) = panel(cx, true);
        view.update(w, |view, cx| {
            view.browser.results = Some(Matches {
                repository: "example/app".into(),
                items: vec![Match {
                    title: "Restore search".into(),
                    author: "alex".into(),
                    number: 39,
                    branch: "fix/search".into(),
                    base: "main".into(),
                    stage: Stage::Open,
                    checks: Some("SUCCESS".into()),
                }],
                next: Some("next".into()),
            });
            cx.notify();
        });
        w.run_until_parked();
        click(w, "pr-browse");
        assert!(w.debug_bounds("pr-result-0").is_some());
        assert!(w.debug_bounds("pr-results-next").is_some());
        click(w, "pr-browse");
        assert!(w.debug_bounds("pr-detail").is_some());
        click(w, "pr-comment");
        w.simulate_input("Keep this draft");
        click(w, "pr-browse");
        view.read_with(w, |v, cx| {
            assert!(!v.browser.visible);
            assert_eq!(v.snapshot.as_ref().unwrap().pr.as_ref().unwrap().number, 42);
            assert_eq!(v.comment.read(cx).value().as_ref(), "Keep this draft");
        });
        view.update(w, |view, cx| {
            let mut next = view.snapshot.as_deref().unwrap().clone();
            next.pr.as_mut().unwrap().id = "PR_different".into();
            let mut closed = next.clone();
            closed.pr = None;
            view.refreshed(Ok(closed), cx);
            view.refreshed(Ok(next.clone()), cx);
            assert!(view.snapshot.as_ref().unwrap().pr.is_none());
            // A failed publication clears the snapshot until the next refresh.
            view.snapshot = None;
            view.refreshed(Ok(next), cx);
            assert!(view.snapshot.is_none());
            cx.notify();
        });
        w.run_until_parked();
        click(w, "pr-copy-unsent");
        assert_eq!(
            w.read_from_clipboard().unwrap().text().as_deref(),
            Some("Keep this draft")
        );
        click(w, "pr-clear-unsent");
        view.read_with(w, |view, cx| assert!(view.can_change_repository(cx)));
    }
}
