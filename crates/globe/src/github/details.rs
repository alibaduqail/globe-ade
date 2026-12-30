use super::{GitHub, Publication, column, heading, row};
use crate::ui::{self, button};
use globe_core::git::github::{Mutation, Pull};
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputState, Textarea, TextareaState};

pub(super) struct Update {
    pub label: &'static str,
    pub detail: String,
    pub change: Mutation,
}

pub(super) enum Editor {
    Text {
        title: Entity<InputState>,
        body: Entity<TextareaState>,
    },
    Label(Entity<InputState>),
    Reviewers(Entity<InputState>),
}

impl Editor {
    fn proposal(&self, pull: &Pull, cx: &App) -> Result<Update, &'static str> {
        match self {
            Self::Text { title, body } => {
                let title = title.read(cx).value().trim().to_owned();
                let body = body.read(cx).value().to_string();
                if title.is_empty() {
                    return Err("Enter a title first.");
                }
                let title = (title != pull.title).then_some(title);
                let body = (body != pull.description).then_some(body);
                let mut changes = Vec::new();
                if let Some(value) = &title {
                    changes.push(format!("New title\n{value}"));
                }
                if let Some(value) = &body {
                    changes.push(if value.trim().is_empty() {
                        "Remove the description".into()
                    } else {
                        format!("New description\n{value}")
                    });
                }
                if changes.is_empty() {
                    return Err("Change the title or description first.");
                }
                Ok(Update {
                    label: "Save changes",
                    detail: changes.join("\n\n"),
                    change: Mutation::Edit { title, body },
                })
            }
            Self::Label(field) => {
                let label = field.read(cx).value().trim().to_owned();
                if label.is_empty() || label.len() > 256 || label.chars().any(char::is_control) {
                    return Err("Enter one label name.");
                }
                if pull
                    .metadata
                    .labels
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(&label))
                {
                    return Err("This label is already applied.");
                }
                Ok(Update {
                    label: "Add label",
                    detail: label.clone(),
                    change: Mutation::Labels(vec![label]),
                })
            }
            Self::Reviewers(field) => {
                let mut names = Vec::new();
                for name in field
                    .read(cx)
                    .value()
                    .split(',')
                    .map(|s| s.trim().trim_start_matches('@'))
                {
                    if name.is_empty()
                        || name.len() > 256
                        || name.split('/').count() > 2
                        || name.split('/').any(|part| {
                            part.is_empty()
                                || !part
                                    .bytes()
                                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                        })
                    {
                        return Err("Use GitHub logins or org/team names separated by commas.");
                    }
                    if !names.contains(&name.to_owned()) {
                        names.push(name.to_owned());
                    }
                }
                if names.len() > 25 {
                    return Err("Choose up to 25 reviewers.");
                }
                Ok(Update {
                    label: "Request review",
                    detail: names.join(", "),
                    change: Mutation::Reviewers(names),
                })
            }
        }
    }

    fn form(&self) -> Div {
        match self {
            Self::Text { title, body } => column()
                .child(heading("Edit pull request"))
                .child(
                    div()
                        .debug_selector(|| "pr-edit-title".into())
                        .child(Input::new(title).aria_label("Pull request title")),
                )
                .child(
                    Textarea::new(body)
                        .aria_label("Pull request description")
                        .h(px(106.)),
                ),
            Self::Label(field) | Self::Reviewers(field) => {
                let title = if matches!(self, Self::Label(_)) {
                    "Add label"
                } else {
                    "Request reviews"
                };
                column().child(heading(title)).child(
                    div()
                        .debug_selector(|| "pr-edit-names".into())
                        .child(Input::new(field).aria_label(title)),
                )
            }
        }
    }
}

impl GitHub {
    pub(super) fn propose_update(&mut self, update: Update, cx: &mut Context<Self>) {
        if self.loading || self.publishing || self.review.is_some() {
            return;
        }
        self.propose(Publication::Update(Box::new(update)), cx);
    }
    fn review_editor(&mut self, cx: &mut Context<Self>) {
        let Some(pr) = self.snapshot.as_ref().and_then(|s| s.pr.as_ref()) else {
            return;
        };
        let Some(editor) = self.editor.as_ref() else {
            return;
        };
        match editor.proposal(pr, cx) {
            Ok(update) => self.propose_update(update, cx),
            Err(error) => {
                self.error = Some(error.into());
                cx.notify();
            }
        }
    }
    fn begin_editor(&mut self, editor: Editor, cx: &mut Context<Self>) {
        if self.loading || self.publishing || self.review.is_some() {
            return;
        }
        self.editor = Some(editor);
        self.error = None;
        self.revision += 1;
        cx.notify();
    }

    pub(super) fn details(&self, pr: &Pull, cx: &mut Context<Self>) -> Div {
        if let Some(editor) = &self.editor {
            return editor.form().child(
                row()
                    .child(
                        button("pr-update-cancel", "Cancel")
                            .acts_on(self.shown())
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.editor = None;
                                view.error = None;
                                view.revision += 1;
                                cx.notify();
                            })),
                    )
                    .child(
                        button("pr-update-review", "Review change")
                            .main()
                            .acts_on(self.shown())
                            .on_click(cx.listener(|view, _, _, cx| view.review_editor(cx))),
                    ),
            );
        }
        let metadata = &pr.metadata;
        let mut actions = row().flex_wrap();
        if pr.access.can_stack {
            actions = actions.child(
                button("pr-stack-join", "Join stack")
                    .small()
                    .acts_on(self.shown())
                    .on_click(cx.listener(|view, _, _, cx| view.review_stack(cx))),
            );
        }
        if metadata.edit {
            actions = actions.child(
                button("pr-edit-details", "Edit")
                    .small()
                    .acts_on(self.shown())
                    .on_click(cx.listener(|view, _, w, cx| {
                        let Some(pr) = view.snapshot.as_ref().and_then(|s| s.pr.as_ref()) else {
                            return;
                        };
                        let title =
                            cx.new(|cx| InputState::new(w, cx).default_value(pr.title.clone()));
                        let body = cx.new(|cx| {
                            let mut field = TextareaState::new(w, cx).placeholder("Description");
                            field.set_value(pr.description.clone(), w, cx);
                            field
                        });
                        view.begin_editor(Editor::Text { title, body }, cx);
                    })),
            );
        }
        if metadata.label {
            actions = actions.child(
                button("pr-add-label", "Add label")
                    .small()
                    .acts_on(self.shown())
                    .on_click(cx.listener(|view, _, w, cx| {
                        let field = cx.new(|cx| InputState::new(w, cx).placeholder("Label name"));
                        view.begin_editor(Editor::Label(field), cx);
                    })),
            );
        }
        if metadata.edit && pr.open() {
            actions = actions.child(
                button("pr-request-review", "Request review")
                    .small()
                    .acts_on(self.shown())
                    .on_click(cx.listener(|view, _, w, cx| {
                        let field =
                            cx.new(|cx| InputState::new(w, cx).placeholder("Login, org/team"));
                        view.begin_editor(Editor::Reviewers(field), cx);
                    })),
            );
        }
        let mut labels = row()
            .flex_wrap()
            .child(div().text_color(ui::MUTED).child("Labels"));
        if metadata.labels.is_empty() {
            labels = labels.child("None");
        }
        for (i, name) in metadata.labels.iter().enumerate() {
            if metadata.label {
                let label = name.clone();
                labels = labels.child(
                    button(("pr-label", i), format!("{name}  ×"))
                        .small()
                        .tip(format!("Remove label {name}"))
                        .acts_on(self.shown())
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.propose_update(
                                Update {
                                    label: "Remove label",
                                    detail: label.clone(),
                                    change: Mutation::RemoveLabel(label.clone()),
                                },
                                cx,
                            );
                        })),
                );
            } else {
                labels = labels.child(name.clone());
            }
        }
        let reviewers = if metadata.reviewers.is_empty() {
            "None".into()
        } else {
            metadata.reviewers.join(", ")
        };
        column()
            .child(actions)
            .child(labels)
            .child(
                row()
                    .child(div().text_color(ui::MUTED).child("Reviewers"))
                    .child(div().min_w_0().flex_1().child(reviewers)),
            )
            .child(heading("Description"))
            .child(if pr.description.trim().is_empty() {
                "No description.".into()
            } else {
                pr.description.clone()
            })
    }
}

#[cfg(test)]
mod tests {
    use crate::github::{
        Publication,
        tests::{click, panel},
    };
    use globe_core::git::github::Mutation;
    use gpui::TestAppContext;

    #[gpui::test]
    fn edits_are_reviewed_for_one_pull_and_going_back_keeps_the_draft(cx: &mut TestAppContext) {
        let (view, w) = panel(cx, true);
        click(w, "pr-details");
        click(w, "pr-edit-details");
        click(w, "pr-edit-title");
        w.simulate_input("updated");
        click(w, "pr-update-review");
        view.read_with(w,|view,_|{
            let Some(Publication::Update(update))=view.review.as_ref() else{panic!("missing reviewed update")};
            assert!(matches!(&update.change,Mutation::Edit{title:Some(value),body:None} if value.contains("updated")));
            assert!(!view.publishing);
        });
        click(w, "pr-edit");
        click(w, "pr-update-review");
        click(w, "pr-edit");
        click(w, "pr-update-cancel");
        click(w, "pr-request-review");
        click(w, "pr-edit-names");
        w.simulate_input("alice, example/design");
        click(w, "pr-update-review");
        view.read_with(w,|view,_|{
            let Some(Publication::Update(update))=view.review.as_ref() else{panic!("missing proposal")};
            assert!(matches!(&update.change,Mutation::Reviewers(names) if names==&["alice","example/design"]));
        });
    }
}
