use super::*;

pub(super) enum Editor {
    Comment(Entity<TextareaState>),
    Fields {
        title: Entity<InputState>,
        body: Entity<TextareaState>,
        labels: Entity<TextareaState>,
        assignees: Entity<TextareaState>,
    },
}

impl Editor {
    fn change(&self, editing: bool, cx: &App) -> Change {
        let names = |field: &Entity<TextareaState>| {
            field
                .read(cx)
                .value()
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        match self {
            Self::Comment(input) => Change::Comment(input.read(cx).value().to_string()),
            Self::Fields {
                title,
                body,
                labels,
                assignees,
            } => {
                let fields = Fields {
                    title: title.read(cx).value().trim().to_owned(),
                    body: body.read(cx).value().to_string(),
                    labels: names(labels),
                    assignees: names(assignees)
                        .into_iter()
                        .map(|v| v.trim_start_matches('@').to_owned())
                        .collect(),
                };
                if editing {
                    Change::Edit(fields)
                } else {
                    Change::Create(fields)
                }
            }
        }
    }

    fn focus(&self, w: &mut Window, cx: &mut App) {
        match self {
            Self::Comment(input) => input.focus_handle(cx).focus(w, cx),
            Self::Fields { title, .. } => title.focus_handle(cx).focus(w, cx),
        }
    }
}

impl Shell {
    pub(super) fn start_issue_edit(
        &mut self,
        comment: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.issue_current(cx) || self.issues.busy() {
            return;
        }
        let fields = self.issues.issue().map(Fields::from).unwrap_or_default();
        let edit = if comment {
            Editor::Comment(cx.new(|cx| {
                TextareaState::new(w, cx)
                    .auto_grow(5, 14)
                    .placeholder("Write a comment in Markdown")
            }))
        } else {
            let title = cx.new(|cx| {
                InputState::new(w, cx)
                    .placeholder("Issue title")
                    .default_value(fields.title)
            });
            let mut area = |label: &'static str, text: String, rows: usize| {
                cx.new(|cx| {
                    let mut input = TextareaState::new(w, cx)
                        .auto_grow(rows, rows + 7)
                        .placeholder(label);
                    input.set_value(text, w, cx);
                    input
                })
            };
            Editor::Fields {
                title,
                body: area("Describe the issue in Markdown", fields.body, 5),
                labels: area("One label per line", fields.labels.join("\n"), 1),
                assignees: area("One username per line", fields.assignees.join("\n"), 1),
            }
        };
        edit.focus(w, cx);
        self.issues.bump();
        self.issues.editor = Some(edit);
        self.issues.notice = None;
        self.issues.error = None;
        self.page_scroll.set_offset(Point::default());
        cx.notify();
    }

    pub(super) fn review_issue(&mut self, change: Change, cx: &mut Context<Self>) {
        let Some(client) = self.issues.client.clone() else {
            return;
        };
        let issue = self.issues.issue().cloned();
        self.issue_job(
            Job::Review,
            move |stop| client.review(issue.as_ref(), change, stop),
            |s, review, _| s.issues.review = Some(review),
            cx,
        );
    }

    fn send_issue(&mut self, revision: Serial, cx: &mut Context<Self>) {
        if self.issues.revision != revision.0 || self.issues.busy() || !self.issue_current(cx) {
            return;
        }
        let Some(review) = self.issues.review.take() else {
            return;
        };
        let verb = match review.change() {
            Change::Comment(_) => "Comment posted on".to_owned(),
            Change::Create(_) => "Created".into(),
            Change::Edit(_) => "Updated".into(),
            Change::SetState(State::Open) => "Reopened".into(),
            Change::SetState(State::Closed) => "Closed".into(),
            Change::Move(to) => format!("Set “{}” on", visible(&to.name)),
        };
        let Some(target) = self.issues.client.as_ref().map(|c| c.target().clone()) else {
            return;
        };
        self.issue_job(
            Job::Publish,
            move |_| review.publish(),
            move |s, number, cx| {
                s.issues.notice = Some(format!("{verb} {}.", target.label(number)));
                s.issues.editor = None;
                s.issues.listing = None;
                s.issues.detail = None;
                if s.issue_current(cx) {
                    s.read_issue(number, 1, cx);
                }
            },
            cx,
        );
    }

    pub(super) fn issue_editor(&self, client: &Client, editor: &Editor, cx: &Context<Self>) -> Div {
        let state = &self.issues;
        let busy = state.busy();
        let pulls = client.service() == Some(Service::Bitbucket);
        let title = match (editor, state.issue()) {
            (Editor::Comment(_), Some(i)) => {
                format!(
                    "Comment on {} · {}",
                    client.target().label(i.number),
                    visible(&i.title)
                )
            }
            (_, Some(i)) => format!("Edit {}", client.target().label(i.number)),
            _ => format!("New {}", client.target().host.noun()),
        };
        let field = |name: &'static str, area: &Entity<TextareaState>| {
            column()
                .gap(px(4.))
                .child(hint(name))
                .child(Textarea::new(area).aria_label(name).w_full().disabled(busy))
        };
        let mut form = column().gap(px(14.)).child(
            div()
                .text_size(px(17.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        );
        match editor {
            Editor::Comment(input) => form = form.child(field("Comment", input)),
            Editor::Fields {
                title,
                body,
                labels,
                assignees,
            } => {
                form = form
                    .child(
                        column().gap(px(4.)).child(hint("Title")).child(
                            Input::new(title)
                                .aria_label("Issue title")
                                .w_full()
                                .disabled(busy),
                        ),
                    )
                    .child(field("Description", body))
                    .when(!pulls, |d| d.child(field("Labels", labels)))
                    .when(pulls && state.issue().is_none(), |d| {
                        d.child(hint(
                            "This proposes the branch of this thread’s checkout. Push it first.",
                        ))
                    })
                    .when(
                        state.issue().is_some()
                            && matches!(client.target().host, Host::Codeberg | Host::Gitea),
                        |d| {
                            d.child(hint(
                                "Save label edits separately from other changes on this tracker.",
                            ))
                        },
                    )
                    .when(!pulls, |d| d.child(field("Assignees", assignees)));
            }
        }
        form.child(
            row()
                .child(
                    button("issue-cancel", "Cancel")
                        .small()
                        .when(busy, |b| b.off("Please wait…"))
                        .acts_on(Serial(state.revision))
                        .on_click(cx.listener(|s, _, w, cx| {
                            s.issues.editor = None;
                            s.issues.error = None;
                            s.issues.bump();
                            w.focus(&s.focus, cx);
                            cx.notify();
                        })),
                )
                .child(
                    button("issue-review", "Review…")
                        .small()
                        .main()
                        .when(busy, |b| b.off("Please wait…"))
                        .acts_on(Serial(state.revision))
                        .on_click(cx.listener(|s, rev: &Serial, _, cx| {
                            if s.issues.revision == rev.0
                                && let Some(editor) = &s.issues.editor
                            {
                                let change = editor.change(s.issues.detail.is_some(), cx);
                                s.review_issue(change, cx);
                            }
                        })),
                ),
        )
    }

    pub(super) fn issue_review(&self, client: &Client, review: &Review, cx: &Context<Self>) -> Div {
        let state = &self.issues;
        let noun = client.target().host.noun();
        let verb = match review.change() {
            Change::Comment(_) => "Post comment".to_owned(),
            Change::Create(_) => format!("Create {noun}"),
            Change::Edit(_) => "Save changes".into(),
            Change::SetState(State::Open) => format!("Reopen {noun}"),
            Change::SetState(State::Closed) => format!("Close {noun}"),
            Change::Move(to) => format!("Set “{}”", visible(&to.name)),
        };
        let mut card = column().gap(px(14.)).child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(17.))
                .child(format!("{verb} as @{}", review.viewer())),
        );
        if let Some(issue) = state.issue() {
            card = card.child(div().child(format!(
                "{} · {}",
                client.target().label(issue.number),
                visible(&issue.title)
            )));
            if let (Change::Move(_), Some(status)) = (review.change(), &issue.status) {
                card = card.child(hint(format!("It is “{}” now.", visible(status))));
            }
        }
        if let Some(note) = review.note() {
            card = card.child(hint(visible(note).into_owned()));
        }
        let field = |name: &'static str, value: &str| {
            column().gap(px(5.)).child(hint(name)).child(
                div()
                    .p(px(12.))
                    .rounded(px(8.))
                    .bg(ui::RAISED)
                    .child(if value.is_empty() {
                        "(empty)".to_owned()
                    } else {
                        visible(value).into_owned()
                    }),
            )
        };
        match review.change() {
            Change::Comment(body) => card = card.child(field("Comment", body)),
            Change::SetState(_) | Change::Move(_) => {}
            Change::Create(fields) | Change::Edit(fields) => {
                let old = state.issue();
                if old.is_none_or(|i| i.title != fields.title) {
                    card = card.child(field("Title", &fields.title));
                }
                if old.is_none_or(|i| i.body != fields.body) {
                    card = card.child(field("Description", &fields.body));
                }
                if old.map_or(!fields.labels.is_empty(), |i| i.labels != fields.labels) {
                    card = card.child(field("Labels after saving", &fields.labels.join("\n")));
                }
                if old.map_or(!fields.assignees.is_empty(), |i| {
                    i.assignees != fields.assignees
                }) {
                    card = card.child(field(
                        "Assignees after saving",
                        &fields.assignees.join("\n"),
                    ));
                }
            }
        }
        card.child(
            row()
                .child(
                    button(
                        "issue-back-edit",
                        if state.editor.is_some() {
                            "Back to draft"
                        } else {
                            "Cancel"
                        },
                    )
                    .small()
                    .acts_on(Serial(state.revision))
                    .on_click(cx.listener(|s, _, w, cx| {
                        s.issues.review = None;
                        s.issues.bump();
                        if let Some(edit) = &s.issues.editor {
                            edit.focus(w, cx);
                        }
                        cx.notify();
                    })),
                )
                .child(
                    button("issue-submit", verb)
                        .small()
                        .main()
                        .when(
                            matches!(review.change(), Change::SetState(State::Closed))
                                || matches!(review.change(), Change::Move(to) if to.state == State::Closed),
                            |b| b.danger(),
                        )
                        .acts_on(Serial(state.revision))
                        .on_click(cx.listener(|s, rev: &Serial, _, cx| s.send_issue(*rev, cx))),
                ),
        )
    }
}
