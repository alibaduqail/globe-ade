//! GitHub for one checkout. Publishing always reviews a frozen message and head.
use crate::{
    press::{Fixed, Serial},
    ui::{self, button},
};
use globe_core::git::{
    Workspace,
    github::{self, Action as Change, ORIGIN, Pull, Snapshot, Stage, Thread},
};
use globe_engine::{
    engine::ThreadHandle,
    links::{Edit, Item, Kind},
    thread::Action,
};
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputState, Textarea, TextareaState};
use std::{sync::Arc, time::Duration};

mod actions;
mod browse;
mod checks;
mod details;
mod files;
mod guide;
mod stack;

#[cfg(test)]
pub(crate) struct TestPull(pub async_channel::Sender<(Workspace, String, u64)>);

#[cfg(test)]
impl Global for TestPull {}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Discussion,
    Guide,
    Files,
    Checks,
    Actions,
    Details,
    Stack,
}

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
    Change(Change),
    Update(Box<details::Update>),
}

impl Publication {
    fn link(&self, snapshot: &Snapshot, result: &str) -> Option<Edit> {
        let (url, number) = match self {
            Self::Create { .. } => (result, None),
            _ => {
                let pull = snapshot.pr.as_ref()?;
                (pull.url.as_str(), Some(pull.number))
            }
        };
        let item = Item::parse(Kind::Pull, url).ok()?;
        if number.is_some_and(|n| n != item.number)
            || url != format!("https://github.com/{}/pull/{}", snapshot.repo, item.number)
        {
            return None;
        }
        Some(Edit::Link {
            kind: Kind::Pull,
            urls: vec![url.into()],
        })
    }

    fn label(&self) -> &'static str {
        match self {
            Self::Create { draft: true, .. } => "Create draft PR",
            Self::Create { .. } => "Create PR",
            Self::Comment(_) => "Post comment",
            Self::Change(action) => actions::label(action),
            Self::Update(update) => update.label,
        }
    }
    fn publish(
        &self,
        target: &Workspace,
        snapshot: &Snapshot,
        selected: bool,
    ) -> Result<String, String> {
        let (change, message) = match self {
            Self::Create {
                base,
                title,
                body,
                draft,
            } if !selected => {
                return github::create(target, snapshot, base, title, body, *draft);
            }
            Self::Create { .. } => {
                return Err("Return to the current branch before creating a pull request.".into());
            }
            Self::Change(action) if !selected => {
                return github::apply(target, snapshot, action)
                    .map(|()| actions::done(action).into());
            }
            Self::Comment(body) if !selected => {
                return github::comment(target, snapshot, body).map(|()| "Comment posted.".into());
            }
            Self::Update(update) => (
                update.change.clone(),
                if matches!(update.change, github::Mutation::Rerun(_)) {
                    "Rerun requested."
                } else {
                    "Pull request updated."
                },
            ),
            Self::Comment(body) => (github::Mutation::Comment(body.clone()), "Comment posted."),
            Self::Change(change) => (
                github::Mutation::Change(change.clone()),
                actions::done(change),
            ),
        };
        github::Reader::open(target, Some(&snapshot.repo))?.update(snapshot, change, !selected)?;
        Ok(message.into())
    }
}

pub(crate) struct GitHub {
    thread: Option<ThreadHandle>,
    target: Workspace,
    initial_title: String,
    title: Entity<InputState>,
    base: Entity<InputState>,
    description: Entity<TextareaState>,
    comment: Entity<TextareaState>,
    reply: Entity<TextareaState>,
    reply_to: Option<Thread>,
    tab: Tab,
    browser: browse::Browser,
    editor: Option<details::Editor>,
    log: Option<checks::Log>,
    files: files::Files,
    viewed: files::Viewed,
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
    pub fn new(
        thread: ThreadHandle,
        target: Workspace,
        title: &str,
        pull: Option<(String, u64)>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self::empty(target, title, w, cx);
        view.thread = Some(thread);
        view.browser.selection = pull;
        view.refresh(cx);
        view
    }

    fn empty(target: Workspace, title: &str, w: &mut Window, cx: &mut Context<Self>) -> Self {
        let base = Self::base_branch(&target).to_owned();
        let title = if title == "New thread" {
            String::new()
        } else {
            title.to_owned()
        };
        Self {
            thread: None,
            target,
            initial_title: title.clone(),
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
            reply: cx.new(|cx| TextareaState::new(w, cx).placeholder("Reply to this thread…")),
            reply_to: None,
            tab: Tab::Discussion,
            browser: browse::Browser::new(w, cx),
            editor: None,
            log: None,
            files: files::Files::default(),
            viewed: files::Viewed::default(),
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

    fn base_branch(workspace: &Workspace) -> &str {
        match workspace {
            Workspace::Worktree(target) => target.tree.base.as_deref().unwrap_or_default(),
            _ => "",
        }
    }

    pub(crate) fn workspace(&self) -> &Workspace {
        &self.target
    }

    pub(crate) fn can_change_repository(&self, cx: &App) -> bool {
        let changed = |field: &Entity<InputState>, initial: &str| {
            let value = field.read(cx).value();
            !value.trim().is_empty() && value.as_ref() != initial
        };
        !self.publishing
            && self.review.is_none()
            && self.editor.is_none()
            && self.reply_to.is_none()
            && self.files.draft.is_none()
            && self.reply.read(cx).value().trim().is_empty()
            && self.comment.read(cx).value().trim().is_empty()
            && (self
                .snapshot
                .as_ref()
                .is_some_and(|s| s.pr.as_ref().is_some_and(Pull::open))
                || (self.description.read(cx).value().trim().is_empty()
                    && !changed(&self.title, &self.initial_title)
                    && !changed(&self.base, Self::base_branch(&self.target))))
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.loading
            || self.publishing
            || self.review.is_some()
            || self.editor.is_some()
            || self.reply_to.is_some()
            || self.files.draft.is_some()
        {
            return;
        }
        if !self.reply.read(cx).value().trim().is_empty() {
            self.error = Some("Save or clear your unsent reply before refreshing.".into());
            cx.notify();
            return;
        }
        if self.browser.visible {
            self.load_page(cx);
            return;
        }
        self.due = false;
        self.log = None;
        self.timer = None;
        self.loading = true;
        let target = self.target.clone();
        let selection = self.browser.selection.clone();
        #[cfg(test)]
        if let Some(requests) = cx.try_global::<TestPull>() {
            let (repo, number) = selection.expect("expected a specific pull request");
            requests.0.try_send((target, repo, number)).unwrap();
            self.refreshed(Err("Offline".into()), cx);
            return;
        }
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    if let Some((repo, number)) = selection {
                        github::Reader::open(&target, Some(&repo))?.snapshot(number)
                    } else {
                        github::load(&target)
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| this.refreshed(result, cx));
        })
        .detach();
        cx.notify();
    }

    fn refreshed(&mut self, result: Result<Snapshot, String>, cx: &mut Context<Self>) {
        self.loading = false;
        self.revision += 1;
        match result {
            Ok(snapshot) => {
                let previous = self.snapshot.as_ref().and_then(|s| s.pr.as_ref());
                if let Some(next) = &snapshot.pr
                    && previous.is_none_or(|old| old.id != next.id)
                    && !self.comment.read(cx).value().trim().is_empty()
                {
                    self.error = Some(
                        "Save or clear your unsent comment before loading this pull request."
                            .into(),
                    );
                    cx.notify();
                    return;
                }
                if (self.tab == Tab::Actions && !snapshot.pr.as_ref().is_some_and(Pull::open))
                    || (self.tab == Tab::Stack
                        && !snapshot
                            .pr
                            .as_ref()
                            .is_some_and(|p| p.access.merge.stack.is_some()))
                {
                    self.tab = Tab::Discussion;
                }
                self.error = None;
                self.files = files::Files::default();
                self.snapshot = Some(Arc::new(snapshot));
                if self.tab == Tab::Files {
                    self.fetch_files(0, cx);
                }
                self.schedule(cx);
            }
            Err(error) => self.error = Some(error),
        }
        cx.notify();
    }

    // A hidden chat isn't rendered. It picks up a due refresh when shown again.
    fn schedule(&mut self, cx: &mut Context<Self>) {
        if self
            .snapshot
            .as_ref()
            .is_some_and(|s| s.pr.as_ref().is_some_and(Pull::open))
        {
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
        let proposal = if snapshot.pr.as_ref().is_some_and(Pull::open) {
            let body = self.comment.read(cx).value().trim().to_owned();
            if body.is_empty() {
                self.error = Some("Write a comment first.".into());
                cx.notify();
                return;
            }
            Publication::Comment(body)
        } else {
            let title = self.title.read(cx).value().trim().to_owned();
            let mut base = self.base.read(cx).value().trim().to_owned();
            if base.is_empty()
                && let Some(default) = &snapshot.default_branch
            {
                base = default.clone();
            }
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
        self.propose(proposal, cx);
    }

    fn propose(&mut self, proposal: Publication, cx: &mut Context<Self>) {
        self.error = None;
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
        let thread = self.thread.clone();
        let selected = self.browser.selection.is_some();
        let next_tab = if matches!(review, Publication::Update(_)) {
            self.tab
        } else {
            Tab::Discussion
        };
        self.publishing = true;
        self.error = None;
        self.revision += 1;
        cx.spawn_in(w, async move |this, cx| {
            let comment = matches!(
                review,
                Publication::Comment(_) | Publication::Change(Change::Review(_, _))
            );
            let reply = matches!(
                review,
                Publication::Change(Change::Reply(_, _) | Change::Inline(_, _))
            );
            let result = cx
                .background_spawn(async move {
                    let mut message = review.publish(&target, &snapshot, selected)?;
                    if let Some(thread) = thread
                        && !review
                            .link(&snapshot, &message)
                            .is_some_and(|edit| thread.desk(Action::Links(Box::new(edit))).is_ok())
                    {
                        message.push_str(" Globe couldn’t save the link to this thread.");
                    }
                    Ok::<_, String>(message)
                })
                .await;
            let _ = cx.update(|w, cx| {
                this.update(cx, |this, cx| {
                    this.publishing = false;
                    this.editor = None;
                    this.revision += 1;
                    match result {
                        Ok(message) => {
                            if comment {
                                this.comment
                                    .update(cx, |field, cx| field.set_value("", w, cx));
                            }
                            if reply {
                                this.reply
                                    .update(cx, |field, cx| field.set_value("", w, cx));
                            }
                            this.reply_to = None;
                            this.files.draft = None;
                            this.tab = next_tab;
                            this.notice = Some(message);
                            this.browser.results = None;
                            if this.comment.read(cx).value().trim().is_empty() {
                                this.snapshot = None;
                            }
                            this.refresh(cx);
                        }
                        Err(error) => this.publication_failed(error),
                    }
                    cx.notify();
                })
            });
        })
        .detach();
        cx.notify();
    }

    fn publication_failed(&mut self, error: String) {
        // A timeout may have followed a successful write. Refresh before retrying.
        self.reply_to = None;
        self.files.draft = None;
        self.snapshot = None;
        self.error = Some(error);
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
            .when_some(s.pr.as_ref(), |view, pr| {
                view.child(
                    row()
                        .child(div().min_w_0().flex_1().truncate().child(format!(
                            "{} #{} · {}",
                            if pr.stage == Stage::Closed {
                                "Closed"
                            } else {
                                "Merged"
                            },
                            pr.number,
                            pr.title
                        )))
                        .child(
                            button("pr-last", "Open on GitHub")
                                .small()
                                .acts_on(pr.url.clone())
                                .on_click(|url, _, cx| cx.open_url(url)),
                        )
                        .when(pr.access.reopen, |row| {
                            row.child(self.action("pr-reopen", Change::Reopen, cx))
                        }),
                )
            })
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
            .when_some(
                s.default_branch.as_ref().filter(|branch| {
                    branch.as_str() != s.branch && self.base.read(cx).value().trim().is_empty()
                }),
                |form, branch| {
                    form.child(
                        div()
                            .text_color(ui::MUTED)
                            .child(format!("Leave the base blank to target {branch}.")),
                    )
                },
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
            Publication::Change(action) => {
                if let Some(pr) = &s.pr {
                    form = form.child(actions::confirmation(s, pr, action));
                }
            }
            Publication::Update(update) => {
                if let Some(pr) = &s.pr {
                    form = form.child(format!(
                        "{} #{} · {} · {}",
                        s.repo,
                        pr.number,
                        pr.title,
                        short(&pr.head)
                    ));
                }
                form = form
                    .child(heading(update.label))
                    .child(update.detail.clone());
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
        let (guide_title, guide) = self
            .thread
            .as_ref()
            .and_then(|thread| {
                thread.read_open(|t| {
                    let link = t
                        .links()
                        .iter()
                        .find(|link| link.number == pr.number && link.in_project(&s.repo));
                    (
                        link.and_then(guide::tab_title),
                        link.filter(|_| self.tab == Tab::Guide).cloned(),
                    )
                })
            })
            .unwrap_or_default();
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
                        .child("Local HEAD differs. Reviewing the published commit."),
                )
            })
            .child(self.tabs(pr, guide_title, cx));
        match self.tab {
            Tab::Guide => return view.child(self.guide(pr, guide, cx)),
            Tab::Files => return view.child(self.patches(pr, cx)),
            Tab::Actions => return view.child(self.actions(pr, cx)),
            Tab::Stack => return view.child(self.stack(s, pr, cx)),
            Tab::Details => return view.child(self.details(pr, cx)),
            Tab::Checks => return view.child(self.checks(pr, cx)),
            Tab::Discussion => {}
        }
        if let Some(thread) = &self.reply_to {
            return view.child(self.reply_form(pr, thread, cx));
        }
        if pr.open() {
            view = view
                .child(
                    div().debug_selector(|| "pr-comment".into()).child(
                        Textarea::new(&self.comment)
                            .h(px(74.))
                            .aria_label("PR comment"),
                    ),
                )
                .child(
                    row()
                        .child(
                            div()
                                .flex_1()
                                .truncate()
                                .text_color(ui::MUTED)
                                .child(format!("Feedback · {}", pr.comments.len())),
                        )
                        .child(
                            button("pr-comment-review", "Review comment")
                                .acts_on(self.shown())
                                .on_click(cx.listener(|this, _, _, cx| this.prepare(false, cx))),
                        ),
                );
        } else {
            let stage = if pr.stage == Stage::Merged {
                "Merged"
            } else {
                "Closed"
            };
            view = view.child(row().child(stage).when(pr.access.reopen, |row| {
                row.child(self.action("pr-reopen", Change::Reopen, cx))
            }));
        }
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
                    .child(body)
                    .when_some(
                        note.thread.as_ref().filter(|_| pr.open()),
                        |view, thread| view.child(self.thread_actions(thread, i, cx)),
                    ),
            );
        }
        view
    }
}

impl Render for GitHub {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.due
            && !self.browser.visible
            && self.editor.is_none()
            && self.review.is_none()
            && !self.publishing
            && self.reply_to.is_none()
            && self.files.draft.is_none()
            && self.tab != Tab::Files
            && (self.tab != Tab::Checks || self.log.is_none())
            && self.comment.read(cx).value().trim().is_empty()
        {
            self.refresh(cx);
        }
        let mut panel = div()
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
                            || {
                                match &self.target {
                                    Workspace::Worktree(target) => target.tree.branch.clone(),
                                    _ => globe_core::readable::visible(&ui::path(
                                        &self.target.path(),
                                    ))
                                    .into_owned(),
                                }
                            },
                            |s| s.repo.clone(),
                        ),
                    ))
                    .when(
                        self.review.is_none()
                            && self.editor.is_none()
                            && !self.publishing
                            && self.reply_to.is_none()
                            && self.files.draft.is_none(),
                        |r| {
                            if self.loading {
                                r.child("Refreshing…")
                            } else {
                                r.when(
                                    self.browser.selection.is_some() && !self.browser.visible,
                                    |r| {
                                        r.child(
                                            button("pr-branch", "My branch")
                                                .small()
                                                .acts_on(self.shown())
                                                .on_click(cx.listener(|view, _, _, cx| {
                                                    view.select(None, cx)
                                                })),
                                        )
                                    },
                                )
                                .child(
                                    button(
                                        "pr-browse",
                                        if self.browser.visible {
                                            "Back"
                                        } else {
                                            "Browse"
                                        },
                                    )
                                    .small()
                                    .acts_on(self.shown())
                                    .on_click(cx.listener(|view, _, _, cx| view.show_browser(cx))),
                                )
                                .child(
                                    button("pr-refresh", "Refresh")
                                        .small()
                                        .acts_on(Fixed)
                                        .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                                )
                            }
                        },
                    ),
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
                .when(self.snapshot.is_none(), |panel| {
                    panel.child(
                        div().flex().child(
                            button("github-account", "GitHub account")
                                .acts_on(Fixed)
                                .on_click(|_, window, cx| {
                                    window
                                        .dispatch_action(Box::new(crate::shell::GitHubSettings), cx)
                                }),
                        ),
                    )
                });
        }
        if let Some(notice) = &self.notice {
            panel = panel.child(div().text_color(ui::GOOD).child(notice.clone()));
        }
        if self.publishing {
            return panel.child("Publishing…");
        }
        if self.browser.visible {
            return panel.child(
                div()
                    .id(("pr-results", self.revision))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(self.results(cx)),
            );
        }
        let (label, unsent) =
            if self.snapshot.is_none() && !self.reply.read(cx).value().trim().is_empty() {
                ("Unsent reply", &self.reply)
            } else {
                ("Unsent comment", &self.comment)
            };
        if self.review.is_none()
            && !self
                .snapshot
                .as_ref()
                .and_then(|s| s.pr.as_ref())
                .is_some_and(Pull::open)
            && !unsent.read(cx).value().trim().is_empty()
        {
            let field = unsent.clone();
            panel = panel.child(
                row()
                    .child(div().flex_1().text_color(ui::WARNING).child(label))
                    .child(
                        button("pr-copy-unsent", "Copy")
                            .small()
                            .acts_on(unsent.read(cx).value().to_string())
                            .on_click(|text: &String, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                            }),
                    )
                    .child(
                        button("pr-clear-unsent", "Discard")
                            .small()
                            .acts_on(self.shown())
                            .on_click(cx.listener(move |view, _, w, cx| {
                                field.update(cx, |field, cx| field.set_value("", w, cx));
                                view.revision += 1;
                                view.error = None;
                                cx.notify();
                            })),
                    ),
            );
        }
        let Some(snapshot) = &self.snapshot else {
            return panel;
        };
        let body = if let Some(review) = &self.review {
            self.confirm(snapshot, review, cx)
        } else if let Some(pr) = snapshot
            .pr
            .as_ref()
            .filter(|pr| pr.open() || self.browser.selection.is_some())
        {
            self.pull(snapshot, pr, cx)
        } else {
            self.form(snapshot, cx)
        };
        panel.child(
            div()
                .id(("pr-scroll", self.revision))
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
    use globe_core::git::github::{Action, Verdict};
    use globe_core::git::{
        Target, Worktree,
        github::{
            Access, Check, Feedback, Merge, MergePlan, MergeStatus, Pull, Snapshot, Stage, Thread,
        },
    };
    use gpui::{AppContext, Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
    use gpui_component::Root;
    use std::sync::Arc;

    pub(super) fn panel(
        cx: &mut TestAppContext,
        existing: bool,
    ) -> (Entity<GitHub>, &mut VisualTestContext) {
        cx.update(crate::initialize);
        let target = Target {
            project: "/nonexistent/project".into(),
            root: "/nonexistent/worktree".into(),
            tree: Worktree {
                branch: "globe/sidebar".into(),
                base: Some("main".into()),
                start: "0".repeat(40),
                subdir: Default::default(),
                sparse: None,
                companions: Vec::new(),
                from_remote: false,
            },
        };
        let snapshot = Snapshot {
            repo: "example/app".into(),
            viewer: "reviewer".into(),
            default_branch: Some("main".into()),
            head: "a".repeat(40),
            branch: target.tree.branch.clone(),
            pr: existing.then(|| Pull {
                id: "PR_42".into(),
                number: 42,
                title: "Restore sidebar".into(),
                url: "https://github.com/example/app/pull/42".into(),
                head: "b".repeat(40),
                base: "main".into(),
                base_oid: "c".repeat(40),
                stage: Stage::Open,
                metadata: globe_core::git::github::Metadata {
                    edit: true,
                    label: true,
                    ..Default::default()
                },
                access: Access {
                    viewer: "reviewer".into(),
                    change_draft: true,
                    close: true,
                    review: true,
                    merge: {
                        let mut status = MergeStatus::default();
                        status.plans.push(MergePlan::Now(Merge::Squash));
                        status
                    },
                    ..Default::default()
                },
                description: "Fix the layout".into(),
                author: Some("alice".into()),
                decision: None,
                files: 1,
                additions: 3,
                deletions: 2,
                checks: vec![Check {
                    name: "Build".into(),
                    state: "SUCCESS".into(),
                    url: None,
                    job: Some(123),
                }],
                comments: vec![Feedback {
                    author: "Reviewer".into(),
                    location: Some("sidebar.rs:33".into()),
                    body: "Test the narrow layout".into(),
                    thread: Some(Thread {
                        id: "RT_1".into(),
                        last_comment: "RC_1".into(),
                        resolved: false,
                        outdated: false,
                        can_toggle: true,
                        can_reply: true,
                    }),
                }],
            }),
        };
        let (host, w) = cx.add_window_view(|w, cx| {
            let pane = cx.new(|cx| {
                let mut view = GitHub::empty(
                    globe_core::git::Workspace::Worktree(target),
                    "Restore sidebar",
                    w,
                    cx,
                );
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
    pub(super) fn click(w: &mut VisualTestContext, id: &'static str) {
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
            let publication=v.review.as_ref().unwrap();
            let snapshot=v.snapshot.as_ref().unwrap();
            assert!(publication.link(snapshot,"https://github.com/example/app/pull/99").is_some());
            for bad in ["https://github.com/other/repo/pull/99","https://github.com.evil.invalid/example/app/pull/99","https://github.com/example/app/pull/99?token=x"] {
                assert!(publication.link(snapshot,bad).is_none());
            }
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
    fn reviewing_a_verdict_or_merge_keeps_the_commit_and_requires_a_second_click(
        cx: &mut TestAppContext,
    ) {
        let (view, w) = panel(cx, true);
        click(w, "pr-actions");
        click(w, "pr-verdict-approve");
        assert!(w.debug_bounds("pr-viewer").is_some());
        view.read_with(w, |v,_| {
            assert!(matches!(&v.review,Some(Publication::Change(Action::Review(Verdict::Approve, body))) if body.is_empty()));
            assert!(!v.publishing);
            assert_eq!(v.snapshot.as_ref().unwrap().pr.as_ref().unwrap().head, "b".repeat(40));
        });
        click(w, "pr-edit");
        click(w, "pr-verdict-request");
        assert!(w.debug_bounds("pr-error").is_some());
        click(w, "pr-review-text");
        w.simulate_input("Please retain focus.");
        click(w, "pr-verdict-request");
        view.read_with(w, |v,_| {
            assert!(matches!(&v.review,Some(Publication::Change(Action::Review(Verdict::RequestChanges, body))) if body == "Please retain focus."));
        });
        click(w, "pr-edit");
        w.simulate_resize(size(px(430.), px(850.)));
        w.run_until_parked();
        click(w, "pr-merge-squash");
        view.read_with(w, |v, _| {
            assert!(matches!(
                v.review,
                Some(Publication::Change(Action::Merge(MergePlan::Now(
                    Merge::Squash
                ))))
            ));
            assert!(!v.publishing);
        });
        click(w, "pr-edit");
        click(w, "pr-draft-change");
        view.read_with(w, |v, _| {
            assert!(matches!(v.review, Some(Publication::Change(Action::Draft))))
        });
    }

    #[gpui::test]
    fn replies_and_resolutions_keep_the_specific_review_thread(cx: &mut TestAppContext) {
        let (view, w) = panel(cx, true);
        w.simulate_resize(size(px(430.), px(720.)));
        w.run_until_parked();
        click(w, "pr-reply-0");
        click(w, "pr-reply-text");
        w.simulate_input("Fixed");
        click(w, "pr-reply-review");
        view.read_with(w, |v,_| {
            assert!(matches!(&v.review,Some(Publication::Change(Action::Reply(thread, body))) if body == "Fixed" && thread.id == "RT_1"));
        });
        click(w, "pr-edit");
        click(w, "pr-reply-cancel");
        click(w, "pr-resolve-0");
        view.read_with(w, |v,_| {
            assert!(matches!(&v.review,Some(Publication::Change(Action::Toggle(thread))) if thread.id == "RT_1" && !thread.resolved));
        });
        click(w, "pr-edit");
        click(w, "pr-reply-0");
        click(w, "pr-reply-text");
        w.simulate_input("Keep my reply");
        view.update(w, |view, cx| {
            view.publication_failed("Timed out".into());
            assert!(!view.can_change_repository(cx));
            cx.notify();
        });
        w.run_until_parked();
        click(w, "pr-copy-unsent");
        assert_eq!(
            w.read_from_clipboard().unwrap().text().as_deref(),
            Some("Keep my reply")
        );
        click(w, "pr-clear-unsent");
        view.read_with(w, |view, cx| assert!(view.can_change_repository(cx)));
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
