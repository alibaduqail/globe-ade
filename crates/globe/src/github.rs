//! GitHub for one linked thread. Publishing always reviews a frozen message and head.
use crate::{
    glyph,
    press::{Fixed, Press, Serial},
    ui::{self, button},
};
use globe_core::git::{
    Target,
    github::{self, ORIGIN, Pull, Snapshot},
};
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputState, Textarea, TextareaState};
use std::{sync::Arc, time::Duration};

#[derive(Clone)]
pub(crate) struct Address(pub String);
impl EventEmitter<Address> for GitHub {}

enum Publication {
    Create {
        base: String,
        title: String,
        body: String,
        draft: bool,
    },
    Comment(String),
}

impl Publication {
    fn label(&self) -> &'static str {
        match self {
            Self::Create { draft: true, .. } => "Create draft PR",
            Self::Create { .. } => "Create PR",
            Self::Comment(_) => "Post comment",
        }
    }
    fn publish(&self, target: &Target, snapshot: &Snapshot) -> Result<String, String> {
        match self {
            Self::Create {
                base,
                title,
                body,
                draft,
            } => github::create(target, snapshot, base, title, body, *draft),
            Self::Comment(body) => {
                github::comment(target, snapshot, body).map(|()| "Comment posted.".to_string())
            }
        }
    }
}

pub(crate) struct GitHub {
    target: Target,
    title: Entity<InputState>,
    base: Entity<InputState>,
    description: Entity<TextareaState>,
    comment: Entity<TextareaState>,
    focus: FocusHandle,
    snapshot: Option<Arc<Snapshot>>,
    review: Option<Publication>,
    notice: Option<String>,
    error: Option<String>,
    loading: bool,
    publishing: bool,
    revision: usize,
    feedback_page: usize,
    timer: Option<Task<()>>,
    due: bool,
}

impl GitHub {
    pub fn new(target: Target, title: &str, w: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut view = Self::empty(target, title, w, cx);
        view.refresh(cx);
        view
    }

    fn empty(target: Target, title: &str, w: &mut Window, cx: &mut Context<Self>) -> Self {
        let base = target.tree.base.clone().unwrap_or_default();
        let title = if title == "New thread" {
            String::new()
        } else {
            title.to_owned()
        };
        Self {
            target,
            title: cx.new(|cx| {
                InputState::new(w, cx)
                    .placeholder("Pull request title")
                    .default_value(title)
            }),
            base: cx.new(|cx| {
                InputState::new(w, cx)
                    .placeholder("Base branch")
                    .default_value(base)
            }),
            description: cx
                .new(|cx| TextareaState::new(w, cx).placeholder("Summary and testing notes")),
            comment: cx.new(|cx| TextareaState::new(w, cx).placeholder("Write a PR comment…")),
            focus: cx.focus_handle(),
            snapshot: None,
            review: None,
            notice: None,
            error: None,
            loading: false,
            publishing: false,
            revision: 0,
            feedback_page: 0,
            timer: None,
            due: false,
        }
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.loading || self.publishing || self.review.is_some() {
            return;
        }
        self.due = false;
        self.timer = None;
        self.loading = true;
        let target = self.target.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { github::load(&target) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.loading = false;
                this.revision += 1;
                match result {
                    Ok(snapshot) => {
                        this.error = None;
                        this.snapshot = Some(Arc::new(snapshot));
                        this.schedule(cx);
                    }
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    // A hidden chat isn't rendered. It picks up a due refresh when shown again.
    fn schedule(&mut self, cx: &mut Context<Self>) {
        if self.snapshot.as_ref().is_some_and(|s| s.pr.is_some()) {
            self.timer = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_secs(30))
                    .await;
                let _ = this.update(cx, |view, cx| {
                    view.due = true;
                    cx.notify();
                });
            }));
        }
    }

    fn prepare(&mut self, draft: bool, cx: &mut Context<Self>) {
        if self.loading || self.publishing || self.review.is_some() {
            return;
        }
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        self.error = None;
        let proposal = if snapshot.pr.is_some() {
            let body = self.comment.read(cx).value().trim().to_owned();
            if body.is_empty() {
                self.error = Some("Write a comment first.".into());
                cx.notify();
                return;
            }
            Publication::Comment(body)
        } else {
            let title = self.title.read(cx).value().trim().to_owned();
            let base = self.base.read(cx).value().trim().to_owned();
            if title.is_empty() || base.is_empty() || base == snapshot.branch {
                self.error = Some("Enter a title and a different base branch.".into());
                cx.notify();
                return;
            }
            Publication::Create {
                base,
                title,
                body: self.description.read(cx).value().to_string(),
                draft,
            }
        };
        self.review = Some(proposal);
        self.notice = None;
        self.timer = None;
        self.revision += 1;
        cx.notify();
    }

    /// What the buttons under a snapshot act on.
    fn shown(&self) -> Serial {
        Serial(self.revision)
    }

    fn publish(&mut self, revision: usize, w: &mut Window, cx: &mut Context<Self>) {
        if self.revision != revision || self.publishing {
            return;
        }
        let (Some(review), Some(snapshot)) = (self.review.take(), self.snapshot.clone()) else {
            return;
        };
        let target = self.target.clone();
        self.publishing = true;
        self.error = None;
        self.revision += 1;
        cx.spawn_in(w, async move |this, cx| {
            let comment = matches!(review, Publication::Comment(_));
            let result = cx
                .background_spawn(async move { review.publish(&target, &snapshot) })
                .await;
            let _ = cx.update(|w, cx| {
                this.update(cx, |this, cx| {
                    this.publishing = false;
                    this.revision += 1;
                    match result {
                        Ok(message) => {
                            if comment {
                                this.comment
                                    .update(cx, |field, cx| field.set_value("", w, cx));
                            }
                            this.notice = Some(message);
                            this.snapshot = None;
                            this.refresh(cx);
                        }
                        Err(error) => {
                            // A timeout may have followed a successful write. Refresh before retrying.
                            this.snapshot = None;
                            this.error = Some(error);
                        }
                    }
                    cx.notify();
                })
            });
        })
        .detach();
        cx.notify();
    }
}

fn row() -> Div {
    div().flex().items_center().gap(px(8.)).flex_shrink_0()
}
fn column() -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .flex_shrink_0()
        .min_w_0()
}
fn heading(text: impl Into<SharedString>) -> Div {
    div()
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(15.))
        .child(text.into())
}
fn short(sha: &str) -> String {
    sha.chars().take(8).collect()
}

impl GitHub {
    fn form(&self, s: &Snapshot, cx: &mut Context<Self>) -> Div {
        column()
            .debug_selector(|| "pr-form".into())
            .child(heading("New pull request"))
            .child(
                div().text_color(ui::MUTED).child(
                    "Push this branch from Changes first. Only pushed commits are included.",
                ),
            )
            .child(
                row()
                    .child("From")
                    .child(div().flex_1().truncate().child(s.branch.clone()))
                    .child("into")
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.base).aria_label("Base branch")),
                    ),
            )
            .child(
                div()
                    .debug_selector(|| "pr-title".into())
                    .child(Input::new(&self.title).aria_label("Pull request title")),
            )
            .child(
                Textarea::new(&self.description)
                    .h(px(104.))
                    .aria_label("Pull request description"),
            )
            .child(
                row()
                    .child(
                        button("pr-draft", "Review draft PR")
                            .main()
                            .acts_on(self.shown())
                            .on_click(cx.listener(|this, _, _, cx| this.prepare(true, cx))),
                    )
                    .child(
                        button("pr-create", "Review PR")
                            .acts_on(self.shown())
                            .on_click(cx.listener(|this, _, _, cx| this.prepare(false, cx))),
                    ),
            )
    }

    fn confirm(&self, s: &Snapshot, review: &Publication, cx: &mut Context<Self>) -> Div {
        let mut form = column()
            .debug_selector(|| "pr-confirmation".into())
            .child(heading("Review before publishing"))
            .child(
                div()
                    .debug_selector(|| "pr-viewer".into())
                    .text_color(ui::MUTED)
                    .child(format!("Publish as @{}", s.viewer)),
            );
        match review {
            Publication::Create {
                base, title, body, ..
            } => {
                form = form
                    .child(format!(
                        "{} · {} → {base} · {}",
                        s.repo,
                        s.branch,
                        short(&s.head)
                    ))
                    .child(heading(title.clone()))
                    .child(body.clone());
            }
            Publication::Comment(body) => {
                if let Some(pr) = &s.pr {
                    form = form.child(format!("{} #{} · {}", s.repo, pr.number, pr.title));
                }
                form = form.child(body.clone());
            }
        }
        form.child(
            row()
                .child(
                    button("pr-edit", "Back")
                        .acts_on(self.shown())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.review = None;
                            this.revision += 1;
                            this.schedule(cx);
                            cx.notify();
                        })),
                )
                .child(
                    button("pr-confirm", review.label())
                        .main()
                        .acts_on(self.shown())
                        .on_click(cx.listener(|this, &Serial(revision), w, cx| {
                            this.publish(revision, w, cx)
                        })),
                ),
        )
    }

    fn pull(&self, s: &Snapshot, pr: &Pull, cx: &mut Context<Self>) -> Div {
        let mut view = column()
            .debug_selector(|| "pr-detail".into())
            .child(heading(format!("#{}  {}", pr.number, pr.title)))
            .child(
                row()
                    .child(div().flex_1().min_w_0().truncate().child(format!(
                        "{} → {} · {}",
                        s.branch,
                        pr.base,
                        short(&pr.head)
                    )))
                    .when(pr.url.starts_with("https://github.com/"), |r| {
                        r.child(
                            button("pr-open", "Open on GitHub")
                                .acts_on(pr.url.clone())
                                .on_click(|url, _, cx| cx.open_url(url)),
                        )
                    }),
            )
            .when(s.head != pr.head, |v| {
                v.child(
                    div()
                        .text_color(ui::WARNING)
                        .child("Local HEAD differs. Checks below belong to the published commit."),
                )
            })
            .child(heading(format!("Checks · {}", pr.checks.len())));
        if pr.checks.is_empty() {
            view = view.child("No checks reported.");
        }
        for (i, check) in pr.checks.iter().enumerate() {
            let color = match check.state.to_lowercase().as_str() {
                "success" | "pass" | "passed" => ui::GOOD,
                "failure" | "fail" | "failed" | "timed_out" | "error" => ui::DANGER,
                _ => ui::WARNING,
            };
            let line = row()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(check.name.clone()),
                )
                .child(div().text_color(color).child(check.state.clone()));
            if let Some(url) = check
                .url
                .clone()
                .filter(|u| u.starts_with("https://github.com/"))
            {
                view = view.child(
                    line.id(("pr-check", i))
                        .role(Role::Link)
                        .aria_label(format!("{}, {}", check.name, check.state))
                        .cursor_pointer()
                        .rounded(px(6.))
                        .hover(|s| s.bg(ui::HOVER))
                        .child(glyph::AWAY.draw(px(16.), ui::MUTED))
                        .acts_on(url)
                        .on_click(|url, _, cx| cx.open_url(url)),
                );
            } else {
                view = view.child(line);
            }
        }
        view = view
            .child(heading(format!("Recent feedback · {}", pr.comments.len())))
            .child(
                div().debug_selector(|| "pr-comment".into()).child(
                    Textarea::new(&self.comment)
                        .h(px(74.))
                        .aria_label("PR comment"),
                ),
            )
            .child(
                row().child(
                    button("pr-comment-review", "Review comment")
                        .acts_on(self.shown())
                        .on_click(cx.listener(|this, _, _, cx| this.prepare(false, cx))),
                ),
            );
        const PAGE: usize = 8;
        let pages = pr.comments.len().div_ceil(PAGE);
        let page = self.feedback_page.min(pages.saturating_sub(1));
        if pages > 1 {
            view = view.child(
                row()
                    .child(format!("Page {} of {pages}", page + 1))
                    .when(page > 0, |r| {
                        r.child(
                            button("pr-prev", "Previous")
                                .acts_on(self.shown())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.feedback_page = page - 1;
                                    cx.notify();
                                })),
                        )
                    })
                    .when(page + 1 < pages, |r| {
                        r.child(button("pr-next", "Next").acts_on(self.shown()).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.feedback_page = page + 1;
                                cx.notify();
                            }),
                        ))
                    }),
            );
        }
        for (i, note) in pr.comments.iter().enumerate().skip(page * PAGE).take(PAGE) {
            let title = match &note.location {
                Some(path) => format!("{} · {path}", note.author),
                None => note.author.clone(),
            };
            let body = if note.body.len() > 8192 {
                format!(
                    "{}\n… Excerpt. Open on GitHub for the full comment.",
                    &note.body[..note.body.floor_char_boundary(8192)]
                )
            } else {
                note.body.clone()
            };
            let prompt = format!(
                "Please review this feedback from {} #{} ({title}) and address it if applicable.\n\n> {}",
                s.repo,
                pr.number,
                body.replace('\n', "\n> ")
            );
            view = view.child(
                column()
                    .rounded(px(8.))
                    .p(px(12.))
                    .bg(ui::RAISED)
                    .child(
                        row()
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .text_color(ui::STRONG)
                                    .child(title),
                            )
                            .child(
                                button(("pr-address", i), "Add to chat")
                                    .small()
                                    .acts_on(prompt)
                                    .on_click(cx.listener(|_, prompt: &String, _, cx| {
                                        cx.emit(Address(prompt.clone()))
                                    })),
                            ),
                    )
                    .child(body),
            );
        }
        view
    }
}

impl Render for GitHub {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.due && self.review.is_none() && !self.publishing {
            self.refresh(cx);
        }
        let mut panel =
            div()
                .size_full()
                .flex()
                .flex_col()
                .p(px(15.))
                .gap(px(12.))
                .text_size(px(13.))
                .text_color(ui::STRONG)
                .track_focus(&self.focus)
                .debug_selector(|| "github-panel".into())
                .child(
                    row()
                        .child(heading("GitHub"))
                        .child(div().flex_1().truncate().text_color(ui::MUTED).child(
                            self.snapshot.as_ref().map_or_else(
                                || self.target.tree.branch.clone(),
                                |s| s.repo.clone(),
                            ),
                        ))
                        .when(self.review.is_none() && !self.publishing, |r| {
                            if self.loading {
                                r.child("Refreshing…")
                            } else {
                                r.child(
                                    button("pr-refresh", "Refresh")
                                        .acts_on(Fixed)
                                        .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                                )
                            }
                        }),
                );
        if let Some(error) = &self.error {
            panel = panel
                .child(
                    div()
                        .debug_selector(|| "pr-error".into())
                        .text_color(match error == ORIGIN {
                            // Nothing went wrong.
                            true => ui::MUTED,
                            false => ui::DANGER,
                        })
                        .child(error.clone()),
                )
                .child(
                    div().flex().child(
                        button("github-account", "GitHub account")
                            .acts_on(Fixed)
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(crate::shell::GitHubSettings), cx)
                            }),
                    ),
                );
        }
        if let Some(notice) = &self.notice {
            panel = panel.child(div().text_color(ui::GOOD).child(notice.clone()));
        }
        if self.publishing {
            return panel.child("Publishing…");
        }
        let Some(snapshot) = &self.snapshot else {
            return panel;
        };
        let body = if let Some(review) = &self.review {
            self.confirm(snapshot, review, cx)
        } else if let Some(pr) = &snapshot.pr {
            self.pull(snapshot, pr, cx)
        } else {
            self.form(snapshot, cx)
        };
        panel.child(
            div()
                .id("pr-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(div().id(("pr-snapshot", self.revision)).child(body)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Address, GitHub, Publication};
    use globe_core::git::{
        Target, Worktree,
        github::{Check, Feedback, Pull, Snapshot},
    };
    use gpui::{AppContext, Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
    use gpui_component::Root;
    use std::sync::Arc;

    fn panel(cx: &mut TestAppContext, existing: bool) -> (Entity<GitHub>, &mut VisualTestContext) {
        cx.update(crate::initialize);
        let target = Target {
            project: "/nonexistent/project".into(),
            root: "/nonexistent/worktree".into(),
            tree: Worktree {
                branch: "globe/sidebar".into(),
                base: Some("main".into()),
                start: "0".repeat(40),
                subdir: Default::default(),
            },
        };
        let snapshot = Snapshot {
            repo: "example/app".into(),
            viewer: "reviewer".into(),
            head: "a".repeat(40),
            branch: target.tree.branch.clone(),
            pr: existing.then(|| Pull {
                number: 42,
                title: "Restore sidebar".into(),
                url: "https://github.com/example/app/pull/42".into(),
                head: "b".repeat(40),
                base: "main".into(),
                checks: vec![Check {
                    name: "Build".into(),
                    state: "SUCCESS".into(),
                    url: None,
                }],
                comments: vec![Feedback {
                    author: "Reviewer".into(),
                    location: Some("sidebar.rs:33".into()),
                    body: "Test the narrow layout".into(),
                }],
            }),
        };
        let (host, w) = cx.add_window_view(|w, cx| {
            let pane = cx.new(|cx| {
                let mut view = GitHub::empty(target, "Restore sidebar", w, cx);
                view.snapshot = Some(Arc::new(snapshot));
                view
            });
            Root::new(pane, w, cx)
        });
        let pane = host.read_with(w, |host, _| {
            host.view().clone().downcast::<GitHub>().unwrap()
        });
        w.simulate_resize(size(px(430.), px(484.)));
        w.run_until_parked();
        (pane, w)
    }
    fn click(w: &mut VisualTestContext, id: &'static str) {
        let point = w
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("missing {id}"))
            .center();
        assert!(
            w.debug_bounds("github-panel").unwrap().contains(&point),
            "{id} is clipped"
        );
        w.simulate_click(point, Modifiers::default());
        w.run_until_parked();
    }

    #[gpui::test]
    fn reviewing_a_draft_pr_does_not_publish_it(cx: &mut TestAppContext) {
        let (view, w) = panel(cx, false);
        click(w, "pr-draft");
        assert!(w.debug_bounds("pr-viewer").is_some());
        assert!(w.debug_bounds("pr-confirm").is_some());
        view.read_with(w,|v,_|{
            assert!(matches!(&v.review,Some(Publication::Create{draft:true,base,title,..}) if base=="main" && title=="Restore sidebar"));
            assert!(!v.publishing);
        });
        click(w, "pr-edit");
        click(w, "pr-create");
        view.read_with(w, |v, _| {
            assert!(matches!(
                v.review,
                Some(Publication::Create { draft: false, .. })
            ))
        });
        click(w, "pr-edit");
        assert!(w.debug_bounds("pr-form").is_some());
    }

    #[gpui::test]
    fn feedback_goes_to_draft_and_posting_requires_review(cx: &mut TestAppContext) {
        let (view, w) = panel(cx, true);
        let mut events = w.events(&view);
        click(w, "pr-address-0");
        let Address(text) = events.try_recv().unwrap();
        assert!(text.contains("sidebar.rs:33") && text.contains("Test the narrow layout"));
        click(w, "pr-comment-review");
        assert!(w.debug_bounds("pr-error").is_some());
        click(w, "pr-comment");
        w.simulate_input("Added a regression test.");
        click(w, "pr-comment-review");
        assert!(w.debug_bounds("pr-viewer").is_some());
        view.read_with(w,|v,_|{
            assert!(matches!(&v.review,Some(Publication::Comment(body)) if body=="Added a regression test."));
            assert!(!v.publishing);
        });
        click(w, "pr-edit");
        assert!(w.debug_bounds("pr-detail").is_some());
    }
}
