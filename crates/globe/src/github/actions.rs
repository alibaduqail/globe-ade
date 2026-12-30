use super::{Change, GitHub, Publication, Tab, column, heading, row, short};
use crate::ui::{self, button};
use globe_core::git::github::{Merge, MergePlan, Pull, Snapshot, Stage, Thread, Verdict};
use gpui::{prelude::*, *};
use gpui_component::input::Textarea;

pub(super) fn label(action: &Change) -> &'static str {
    match action {
        Change::Ready => "Ready for review",
        Change::Draft => "Convert to draft",
        Change::Close => "Close PR",
        Change::Reopen => "Reopen",
        Change::Merge(plan) => plan.label(),
        Change::Review(Verdict::Approve, _) => "Approve",
        Change::Review(Verdict::RequestChanges, _) => "Request changes",
        Change::Review(Verdict::Comment, _) => "Submit review",
        Change::Reply(_, _) => "Post reply",
        Change::Inline(_, _) => "Post line comment",
        Change::Toggle(t) if t.resolved => "Reopen thread",
        Change::Toggle(_) => "Resolve thread",
    }
}

pub(super) fn done(action: &Change) -> &'static str {
    match action {
        Change::Ready => "Ready for review.",
        Change::Draft => "Converted to draft.",
        Change::Close => "Pull request closed.",
        Change::Reopen => "Pull request reopened.",
        Change::Merge(plan) => match plan {
            MergePlan::Now(_) => "Pull request merged.",
            MergePlan::Stack(_) => {
                "Stack merge requested. Refresh to check the result before retrying."
            }
            MergePlan::Auto(_) | MergePlan::AutoQueue | MergePlan::AutoStack(_) => {
                "Auto-merge enabled."
            }
            MergePlan::Cancel | MergePlan::CancelStack => "Auto-merge disabled.",
            MergePlan::Queue => "Added to the merge queue.",
            MergePlan::Dequeue => "Removed from the merge queue.",
        },
        Change::Review(_, _) => "Review submitted.",
        Change::Reply(_, _) => "Reply posted.",
        Change::Inline(_, _) => "Line comment posted.",
        Change::Toggle(t) if t.resolved => "Thread reopened.",
        Change::Toggle(_) => "Thread resolved.",
    }
}

fn location(pr: &Pull, thread: &Thread) -> String {
    pr.comments
        .iter()
        .find(|note| note.thread.as_ref() == Some(thread))
        .and_then(|note| note.location.clone())
        .unwrap_or_else(|| "Review thread".into())
}

pub(super) fn confirmation(s: &Snapshot, pr: &Pull, action: &Change) -> Div {
    let mut result = column()
        .child(heading(label(action)))
        .child(format!("{} #{} · {}", s.repo, pr.number, pr.title))
        .child(format!(
            "{} ({}) → {} ({})",
            s.branch,
            short(&pr.head),
            pr.base,
            short(&pr.base_oid)
        ));
    if let Change::Reply(thread, _) | Change::Toggle(thread) = action {
        result = result.child(location(pr, thread));
    }
    if let Change::Inline(line, body) = action {
        result = result
            .child(super::files::line_note(line))
            .child(body.clone());
    }
    if let Change::Reply(_, body) | Change::Review(_, body) = action {
        result = result.child(body.clone());
    }
    match action {
        Change::Merge(plan) => result.child(div().text_color(ui::WARNING).child(plan.details(pr))),
        Change::Close => {
            result.child("Close this pull request without merging. The branch will stay on GitHub.")
        }
        Change::Ready => result.child("GitHub may notify requested reviewers."),
        Change::Draft => {
            result.child("Further merging will wait until the pull request is ready again.")
        }
        _ => result,
    }
}

impl GitHub {
    pub(super) fn tabs(&self, pr: &Pull, guide_title: Option<&str>, cx: &mut Context<Self>) -> Div {
        let mut tabs = row().gap(px(4.)).flex_wrap();
        if self.reply_to.is_some() || self.files.draft.is_some() || self.editor.is_some() {
            return tabs;
        }
        for (id, title, tab) in [
            ("pr-discussion", "Discussion".into(), Tab::Discussion),
            (
                "pr-guide",
                guide_title.unwrap_or("Guide").into(),
                Tab::Guide,
            ),
            ("pr-files", format!("Files {}", pr.files), Tab::Files),
            (
                "pr-checks",
                format!("Checks {}", pr.checks.len()),
                Tab::Checks,
            ),
            ("pr-actions", "Review".into(), Tab::Actions),
            ("pr-details", "Details".into(), Tab::Details),
            ("pr-stack", "Stack".into(), Tab::Stack),
        ] {
            if (!pr.open() && tab == Tab::Actions)
                || (tab == Tab::Guide && guide_title.is_none() && self.tab != Tab::Guide)
                || (tab == Tab::Stack && pr.access.merge.stack.is_none())
            {
                continue;
            }
            tabs = tabs.child(
                button(id, title)
                    .small()
                    .selected(tab == self.tab)
                    .acts_on(self.shown())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.tab == tab {
                            return;
                        }
                        this.tab = tab;
                        this.revision += 1;
                        this.error = None;
                        if tab == Tab::Files && this.files.empty() {
                            this.fetch_files(0, cx);
                        }
                        cx.notify();
                    })),
            );
        }
        tabs
    }

    pub(super) fn change(&mut self, action: Change, cx: &mut Context<Self>) {
        if self.loading || self.publishing || self.review.is_some() {
            return;
        }
        let Some(pr) = self.snapshot.as_ref().and_then(|s| s.pr.as_ref()) else {
            return;
        };
        if let Err(error) = action.validate(pr) {
            self.error = Some(error);
            cx.notify();
            return;
        }
        self.propose(Publication::Change(action), cx);
    }

    pub(super) fn action(
        &self,
        id: impl Into<ElementId>,
        action: Change,
        cx: &mut Context<Self>,
    ) -> ui::Button {
        let button = button(id, label(&action)).small();
        let button = if matches!(action, Change::Close) {
            button.danger()
        } else {
            button
        };
        button
            .acts_on(self.shown())
            .on_click(cx.listener(move |this, _, _, cx| this.change(action.clone(), cx)))
    }

    pub(super) fn actions(&self, pr: &Pull, cx: &mut Context<Self>) -> Div {
        let mut verdicts = row().gap(px(4.)).flex_wrap();
        for (id, verdict) in [
            ("pr-verdict-approve", Verdict::Approve),
            ("pr-verdict-request", Verdict::RequestChanges),
            ("pr-verdict-comment", Verdict::Comment),
        ] {
            if verdict != Verdict::Comment && !pr.access.review {
                continue;
            }
            let label = label(&Change::Review(verdict, String::new()));
            verdicts = verdicts.child(button(id, label).small().acts_on(self.shown()).on_click(
                cx.listener(move |this, _, _, cx| {
                    let body = this.comment.read(cx).value().to_string();
                    this.change(Change::Review(verdict, body), cx);
                }),
            ));
        }
        let mut lifecycle = row().flex_wrap();
        if pr.access.change_draft {
            lifecycle = lifecycle.child(self.action(
                "pr-draft-change",
                if pr.stage == Stage::Draft {
                    Change::Ready
                } else {
                    Change::Draft
                },
                cx,
            ));
        }
        if pr.access.close {
            lifecycle = lifecycle.child(self.action("pr-close", Change::Close, cx));
        }
        let mut methods = row().flex_wrap();
        for &plan in &pr.access.merge.plans {
            let id = match plan {
                MergePlan::Now(Merge::Commit) => "pr-merge-commit",
                MergePlan::Now(Merge::Squash) => "pr-merge-squash",
                MergePlan::Now(Merge::Rebase) => "pr-merge-rebase",
                MergePlan::Auto(Merge::Commit) => "pr-auto-commit",
                MergePlan::Auto(Merge::Squash) => "pr-auto-squash",
                MergePlan::Auto(Merge::Rebase) => "pr-auto-rebase",
                MergePlan::Stack(Merge::Commit) => "pr-stack-commit",
                MergePlan::Stack(Merge::Squash) => "pr-stack-squash",
                MergePlan::Stack(Merge::Rebase) => "pr-stack-rebase",
                MergePlan::AutoStack(Merge::Commit) => "pr-stack-auto-commit",
                MergePlan::AutoStack(Merge::Squash) => "pr-stack-auto-squash",
                MergePlan::AutoStack(Merge::Rebase) => "pr-stack-auto-rebase",
                MergePlan::CancelStack => "pr-stack-cancel",
                MergePlan::Cancel => "pr-auto-cancel",
                MergePlan::Queue => "pr-queue",
                MergePlan::AutoQueue => "pr-auto-queue",
                MergePlan::Dequeue => "pr-dequeue",
            };
            methods = methods.child(self.action(id, Change::Merge(plan), cx));
        }
        let state = match pr.decision.as_deref() {
            Some("APPROVED") => "Approved",
            Some("CHANGES_REQUESTED") => "Changes requested",
            Some("REVIEW_REQUIRED") => "Review required",
            _ if pr.stage == Stage::Draft => "Draft",
            _ => "Open",
        };
        column()
            .child(div().text_color(ui::MUTED).child(match &pr.author {
                Some(author) => format!("{state} · by {author}"),
                None => state.into(),
            }))
            .child(
                div().debug_selector(|| "pr-review-text".into()).child(
                    Textarea::new(&self.comment)
                        .h(px(68.))
                        .aria_label("Review message"),
                ),
            )
            .child(verdicts)
            .child(lifecycle)
            .when_some(pr.access.merge.summary(), |view, state| {
                view.child(div().text_color(ui::MUTED).child(state))
            })
            .when(!pr.access.merge.plans.is_empty(), |view| {
                let base = pr
                    .access
                    .merge
                    .stack
                    .as_ref()
                    .map_or(&pr.base, |stack| &stack.base);
                view.child(heading(format!("Merge into {base}")))
                    .child(methods)
            })
            .when(!pr.description.trim().is_empty(), |view| {
                view.child(heading("Description"))
                    .child(pr.description.clone())
            })
    }

    pub(super) fn thread_actions(&self, thread: &Thread, i: usize, cx: &mut Context<Self>) -> Div {
        let status = if thread.resolved {
            "Resolved"
        } else if thread.outdated {
            "Outdated"
        } else {
            "Open"
        };
        let mut actions = row()
            .flex_wrap()
            .child(div().flex_1().text_color(ui::MUTED).child(status));
        if thread.can_reply {
            let target = thread.clone();
            actions = actions.child(
                button(("pr-reply", i), "Reply")
                    .small()
                    .acts_on((self.shown(), target.id.clone()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.loading {
                            return;
                        }
                        this.reply_to = Some(target.clone());
                        this.revision += 1;
                        this.error = None;
                        cx.notify();
                    })),
            );
        }
        if thread.can_toggle {
            let action = Change::Toggle(thread.clone());
            actions = actions.child(
                button(("pr-resolve", i), label(&action))
                    .small()
                    .acts_on((self.shown(), thread.id.clone()))
                    .on_click(cx.listener(move |this, _, _, cx| this.change(action.clone(), cx))),
            );
        }
        actions
    }

    pub(super) fn reply_form(&self, pr: &Pull, thread: &Thread, cx: &mut Context<Self>) -> Div {
        column()
            .child(heading(location(pr, thread)))
            .child(
                div().debug_selector(|| "pr-reply-text".into()).child(
                    Textarea::new(&self.reply)
                        .h(px(94.))
                        .aria_label("Reply to review thread"),
                ),
            )
            .child(
                row()
                    .child(
                        button("pr-reply-cancel", "Cancel")
                            .acts_on(self.shown())
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.reply_to = None;
                                this.reply
                                    .update(cx, |field, cx| field.set_value("", w, cx));
                                this.revision += 1;
                                this.error = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        button("pr-reply-review", "Review reply")
                            .main()
                            .acts_on(self.shown())
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(thread) = this.reply_to.clone() {
                                    let body = this.reply.read(cx).value().to_string();
                                    this.change(Change::Reply(thread, body), cx);
                                }
                            })),
                    ),
            )
    }
}
