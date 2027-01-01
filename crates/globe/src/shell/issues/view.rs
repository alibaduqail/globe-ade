use super::*;
use globe_core::git::issues::Target;

pub(super) fn column() -> Div {
    div().w_full().min_w_0().flex().flex_col().gap(px(9.))
}

pub(super) fn row() -> Div {
    div().flex().flex_wrap().items_center().gap(px(7.))
}

pub(super) fn hint(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(13.))
        .text_color(ui::MUTED)
        .line_height(px(19.))
        .child(text.into())
}

fn date(text: &str) -> String {
    text.parse::<jiff::Timestamp>()
        .map(|stamp| stamp.strftime("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

fn status(issue: &Issue) -> Div {
    let (title, ink) = if issue.state == State::Open {
        ("Open", ui::GOOD)
    } else {
        ("Closed", ui::MUTED)
    };
    let title = issue
        .status
        .as_deref()
        .map_or_else(|| title.to_owned(), |name| visible(name).into_owned());
    div()
        .flex()
        .items_center()
        .gap(px(5.))
        .text_size(px(12.))
        .text_color(ink)
        .child(div().size(px(7.)).rounded_full().bg(ink))
        .child(div().min_w_0().truncate().child(title))
}

fn metadata(target: &Target, issue: &Issue) -> String {
    let mut parts = vec![target.label(issue.number)];
    if let Some(author) = &issue.author {
        parts.push(format!("by @{}", visible(author)));
    }
    parts.push(format!("updated {}", date(&issue.updated_at)));
    if issue.comment_count > 0 {
        let count = issue.comment_count;
        parts.push(if count == 1 {
            "1 comment".into()
        } else {
            format!("{count} comments")
        });
    }
    parts.join(" · ")
}

fn excerpt(text: &str, max: usize) -> Div {
    let end = text.floor_char_boundary(max.min(text.len()));
    column()
        .gap(px(4.))
        .line_height(px(21.))
        .child(visible(&text[..end]).into_owned())
        .when(end < text.len(), |d| {
            d.child(hint("Open the issue in your browser to read the rest."))
        })
}

impl Shell {
    pub(in crate::shell) fn issues_view(&self, cx: &mut Context<Self>) -> Div {
        let state = &self.issues;
        let mut view = column()
            .gap(px(14.))
            .debug_selector(|| "issues-panel".into());
        if let Some((job, _)) = &state.pending {
            view = view.child(hint(job.title()));
        }
        if state.subject.is_some() && !self.issue_current(cx) {
            return view
                .child(hint("The selected thread or checkout changed."))
                .child(self.reload_issues(cx));
        }
        if let Some(error) = &state.error {
            view = view.child(
                hint(error.clone())
                    .text_color(ui::DANGER)
                    .debug_selector(|| "issues-error".into()),
            );
        }
        if let Some(message) = &state.notice {
            view = view.child(hint(message.clone()).text_color(ui::GOOD));
        }
        if let Some(form) = &state.connect {
            return view.child(self.tracker_form(form, cx));
        }
        let Some(client) = &state.client else {
            return view.when(!state.busy(), |v| {
                v.child(
                    row()
                        .child(self.reload_issues(cx))
                        .when(state.subject.is_some(), |d| {
                            d.child(self.tracker_button(cx))
                        }),
                )
            });
        };
        let target = client.target();
        let listing = state.detail.is_none() && state.editor.is_none() && state.review.is_none();
        // A server has no domain of its own, and its address begins the repository.
        let title = match target.host {
            Host::Service(service) if service.self_managed() => {
                format!("{} / {}", service.name(), target.repository)
            }
            _ => format!("{} / {}", target.host.domain(), target.repository),
        };
        view = view.child(
            row()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(140.))
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .when(listing, |d| {
                    d.child(self.tracker_button(cx))
                        .child(
                            button("issue-refresh", "Refresh")
                                .small()
                                .quiet()
                                .when(state.busy(), |b| b.off("Waiting for the tracker…"))
                                .acts_on(Serial(state.revision))
                                .on_click(cx.listener(|s, _, _, cx| s.search_issues(cx))),
                        )
                        .child(
                            button("issue-new", format!("New {}", target.host.noun()))
                                .small()
                                .main()
                                .when(state.busy(), |b| b.off("Waiting for the tracker…"))
                                .acts_on(Serial(state.revision))
                                .on_click(
                                    cx.listener(|s, _, w, cx| s.start_issue_edit(false, w, cx)),
                                ),
                        )
                }),
        );
        if let Some(review) = &state.review {
            return view.child(self.issue_review(client, review, cx));
        }
        if let Some(editor) = &state.editor {
            return view.child(self.issue_editor(client, editor, cx));
        }
        if let Some((page, detail)) = &state.detail {
            return view.child(self.issue_detail(target, *page, detail, cx));
        }
        view = view.child(self.issue_filters(client, cx));
        if let Some(list) = &state.listing {
            view = view.child(self.issue_list(target, list, cx));
        }
        view
    }

    fn reload_issues(&self, cx: &Context<Self>) -> ui::Button {
        button("issues-retry", "Reload issues")
            .small()
            .when(self.issues.busy(), |b| b.off("Please wait…"))
            .acts_on(Fixed)
            .on_click(cx.listener(|s, _, w, cx| s.open_issues(w, cx)))
    }

    fn issue_list(&self, target: &Target, list: &Listing, cx: &Context<Self>) -> Div {
        let busy = self.issues.busy();
        let rev = Serial(self.issues.revision);
        let mut column = column()
            .gap(px(3.))
            .border_t_1()
            .border_color(ui::BORDER)
            .pt(px(9.));
        if list.results.issues.is_empty() {
            column = column.child(
                hint(if list.results.more {
                    "No matches on this page. Try the next page."
                } else {
                    "No matching issues. Try a different filter or open an issue by number."
                })
                .py(px(12.)),
            );
        }
        for issue in &list.results.issues {
            let number = issue.number;
            let title = visible(&issue.title).into_owned();
            let extra = if issue.labels.is_empty() {
                String::new()
            } else {
                format!(" · {}", visible(&issue.labels.join(", ")))
            };
            let byline = format!("{}{extra}", metadata(target, issue));
            column = column.child(
                button(
                    format!("issue-open-{number}"),
                    format!("Open {} · {title}", target.label(number)),
                )
                .quiet()
                .h(px(62.))
                .w_full()
                .justify_start()
                .gap(px(13.))
                .child(
                    status(issue)
                        .w(px(if issue.status.is_some() { 96. } else { 54. }))
                        .flex_shrink_0(),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(5.))
                        .child(div().truncate().child(title))
                        .child(hint(byline).truncate()),
                )
                .when(busy, |b| b.off("Waiting for the tracker…"))
                .acts_on((rev, issue.url.clone()))
                .on_click(cx.listener(move |s, _, _, cx| {
                    s.issues.notice = None;
                    s.read_issue(number, 1, cx);
                })),
            );
        }
        if list.page > 1 || list.results.more {
            let page = list.page;
            column = column.child(
                row()
                    .pt(px(8.))
                    .child(hint(format!("Page {page}")))
                    .child(div().flex_1())
                    .children(
                        [
                            ("issue-prev", "Previous", page - 1, page > 1),
                            ("issue-next", "Next", page + 1, list.results.more),
                        ]
                        .into_iter()
                        .map(|(id, label, page, enabled)| {
                            button(id, label)
                                .small()
                                .when(!enabled || busy, |b| b.off("No page available."))
                                .acts_on((rev, id))
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    if let Some(list) = &s.issues.listing {
                                        s.list_issues(list.filter.clone(), page, cx);
                                    }
                                }))
                        }),
                    ),
            );
        }
        column
    }

    fn issue_detail(&self, target: &Target, page: u32, detail: &Detail, cx: &Context<Self>) -> Div {
        let issue = &detail.issue;
        let number = issue.number;
        let busy = self.issues.busy();
        let rev = Serial(self.issues.revision);
        let next = if issue.state == State::Open {
            State::Closed
        } else {
            State::Open
        };
        let action = |id: &'static str, label: &'static str| {
            button(id, label)
                .small()
                .when(busy, |b| b.off("Waiting for the tracker…"))
        };
        let mut content = column()
            .gap(px(13.))
            .child(
                row()
                    .child(
                        action("issues-back", "All results")
                            .quiet()
                            .acts_on(rev)
                            .on_click(cx.listener(|s, _, w, cx| s.back_to_issues(w, cx))),
                    )
                    .child(div().flex_1())
                    .child(
                        action("issue-detail-refresh", "Refresh")
                            .quiet()
                            .acts_on(rev)
                            .on_click(cx.listener(move |s, _, _, cx| s.read_issue(number, 1, cx))),
                    )
                    .child(
                        button("issue-copy-url", "Copy issue URL")
                            .small()
                            .quiet()
                            .icon(glyph::COPY)
                            .acts_on(issue.url.clone())
                            .on_click(|url, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(url.clone()))
                            }),
                    )
                    .child(
                        button("issue-web", "Open in browser")
                            .small()
                            .quiet()
                            .icon(glyph::AWAY)
                            .tip(issue.url.clone())
                            .acts_on(issue.url.clone())
                            .on_click(|url, _, cx| cx.open_url(url)),
                    ),
            )
            .child(
                column()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(20.))
                            .line_height(px(26.))
                            .text_color(ui::STRONG)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(visible(&issue.title).into_owned()),
                    )
                    .child(
                        row()
                            .child(status(issue))
                            .child(hint(metadata(target, issue))),
                    )
                    .when(!issue.labels.is_empty(), |d| {
                        d.child(row().children(issue.labels.iter().map(|name| {
                            hint(visible(name).into_owned())
                                .px(px(7.))
                                .bg(ui::RAISED)
                                .rounded(px(6.))
                        })))
                    })
                    .when(!issue.assignees.is_empty(), |d| {
                        d.child(hint(format!(
                            "Assigned to @{}",
                            visible(&issue.assignees.join(", @"))
                        )))
                    }),
            )
            .child(
                row()
                    .child(
                        action("issue-comment", "Comment")
                            .main()
                            .acts_on(rev)
                            .on_click(cx.listener(|s, _, w, cx| s.start_issue_edit(true, w, cx))),
                    )
                    .child(
                        action("issue-edit", "Edit")
                            .acts_on(rev)
                            .on_click(cx.listener(|s, _, w, cx| s.start_issue_edit(false, w, cx))),
                    )
                    .children(detail.moves.iter().enumerate().map(|(index, to)| {
                        button(
                            format!("issue-move-{index}"),
                            format!("{}…", visible(&to.name)),
                        )
                        .small()
                        .quiet()
                        .when(busy, |b| b.off("Waiting for the tracker…"))
                        .acts_on((rev, to.name.clone()))
                        .on_click(cx.listener({
                            let to = to.clone();
                            move |s, _, _, cx| s.review_issue(Change::Move(to.clone()), cx)
                        }))
                    }))
                    .children((!matches!(target.host, Host::Service(_))).then(|| {
                        action(
                            "issue-state",
                            if next == State::Open {
                                "Reopen…"
                            } else {
                                "Close issue…"
                            },
                        )
                        .acts_on(rev)
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.review_issue(Change::SetState(next), cx)
                        }))
                    })),
            );
        if let Some(thread) = self.issue_thread(cx)
            && let Ok(item) = self.issue_link(&issue.url)
        {
            let (linked, allowed, name) = thread.read(|t| {
                (
                    t.links().iter().any(|v| v.same(&item)),
                    t.open()
                        && t.record().delegation().is_none()
                        && t.record().board_agent().is_none(),
                    t.record().heading().into_owned(),
                )
            });
            let (id, label) = if linked {
                ("issue-unlink", "Unlink from thread")
            } else {
                ("issue-link", "Link to this thread")
            };
            content = content.child(
                row()
                    .child(
                        action(id, label)
                            .when(!allowed, |b| b.off("Choose an open parent thread."))
                            .acts_on((rev, issue.url.clone()))
                            .on_click(cx.listener(move |s, (_, url): &(Serial, String), _, cx| {
                                s.link_issue(url, !linked, cx)
                            })),
                    )
                    .child(
                        hint(visible(&name).into_owned())
                            .flex_1()
                            .min_w_0()
                            .truncate(),
                    ),
            );
        }
        content = content
            .child(
                column()
                    .pt(px(14.))
                    .border_t_1()
                    .border_color(ui::BORDER)
                    .child(if issue.body.trim().is_empty() {
                        hint("No description.")
                    } else {
                        excerpt(&issue.body, 65_536)
                    }),
            )
            .when_some(detail.related.as_ref(), |d, links| {
                if links.pulls.is_empty() && !links.truncated {
                    return d;
                }
                let group = column()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Linked pull requests"),
                    )
                    .children(links.pulls.iter().enumerate().map(|(index, pull)| {
                        let title = visible(&pull.title).into_owned();
                        let relation = if pull.closes {
                            " · closes this issue"
                        } else {
                            ""
                        };
                        button(format!("issue-related-{index}"), title.clone())
                            .small()
                            .quiet()
                            .w_full()
                            .justify_start()
                            .child(div().flex_1().min_w_0().truncate().child(title))
                            .child(hint(format!("{}{relation}", pull.state)))
                            .tip(pull.url.clone())
                            .acts_on(pull.url.clone())
                            .on_click(|url, _, cx| cx.open_url(url))
                    }))
                    .when(links.truncated, |d| {
                        d.child(hint(
                            "Open the issue in your browser to see all references.",
                        ))
                    });
                d.child(group)
            })
            .child(
                row()
                    .pt(px(10.))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Comments"))
                    .child(hint(match issue.comment_count {
                        // Linear and Jira do not say how many there are.
                        0 if detail.more || page > 1 => String::new(),
                        0 => detail.comments.len().to_string(),
                        count => count.to_string(),
                    })),
            );
        if detail.comments_unavailable {
            content = content.child(
                hint("Comments could not be loaded. Refresh the issue to try again.")
                    .text_color(ui::WARNING),
            );
        }
        if detail.more || page > 1 {
            content = content.child(
                row().children(
                    [
                        ("issue-newer", "Newer", page - 1, page > 1),
                        ("issue-older", "Older", page + 1, detail.more),
                    ]
                    .into_iter()
                    .map(|(id, label, page, enabled)| {
                        action(id, label)
                            .when(!enabled, |b| b.off("No more comments."))
                            .acts_on((rev, id))
                            .on_click(
                                cx.listener(move |s, _, _, cx| s.read_issue(number, page, cx)),
                            )
                    }),
                ),
            );
        }
        content.children(detail.comments.iter().map(|comment| {
            column()
                .bg(ui::RAISED)
                .rounded(px(9.))
                .p(px(12.))
                .child(hint(format!(
                    "{} · {}",
                    visible(comment.author.as_deref().unwrap_or("Unknown author")),
                    date(&comment.created_at)
                )))
                .child(excerpt(&comment.body, 16_384))
        }))
    }
}
