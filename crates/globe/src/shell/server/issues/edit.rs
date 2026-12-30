use super::{Browser, Load, Server, View};
use crate::ui::{self, button};
use globe_core::{
    git::issues::{
        State,
        browse::{Items, Request as Read},
        remote::{Edit, Reply, Request},
    },
    readable::visible,
};
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputState, Textarea, TextareaState};
use std::sync::Arc;
use t3_client::{Command, Error};
use uuid::Uuid;

pub(super) struct Editor {
    draft: Draft,
    stage: Stage,
    _navigation: Subscription,
}

enum Draft {
    Create(Entity<InputState>, Entity<TextareaState>),
    Retitle(u64, Entity<InputState>),
    Comment(u64, Entity<TextareaState>),
    SetState(u64, State),
}

enum Stage {
    Draft,
    Checking(Uuid, Edit),
    Review {
        id: Uuid,
        review_id: String,
        repository: String,
        viewer: String,
        current_title: Option<String>,
        change: Edit,
    },
    Publishing(Uuid),
}

impl Draft {
    fn change(&self, cx: &App) -> Edit {
        let title = |field: &Entity<InputState>| field.read(cx).value().trim().to_owned();
        match self {
            Self::Create(input, body) => Edit::Create {
                title: title(input),
                body: body.read(cx).value().to_string(),
            },
            Self::Retitle(number, input) => Edit::Retitle {
                number: *number,
                title: title(input),
            },
            Self::Comment(number, body) => Edit::Comment {
                number: *number,
                body: body.read(cx).value().to_string(),
            },
            Self::SetState(number, state) => Edit::SetState {
                number: *number,
                state: *state,
            },
        }
    }

    fn focus(&self, w: &mut Window, cx: &mut App) {
        match self {
            Self::Create(title, _) | Self::Retitle(_, title) => title.focus_handle(cx).focus(w, cx),
            Self::Comment(_, body) => body.focus_handle(cx).focus(w, cx),
            Self::SetState(..) => {}
        }
    }
}

impl Server {
    pub(in crate::shell::server) fn issue_publishing(&self) -> bool {
        matches!(&self.management, View::Issues(browser) if browser.publishing())
    }

    fn issue_editor(&mut self) -> Option<&mut Browser> {
        self.check_issue_access();
        if self.issues_hidden() {
            return None;
        }
        match &mut self.management {
            View::Issues(browser) if browser.editable => Some(browser),
            _ => None,
        }
    }

    fn start_issue_edit(
        &mut self,
        id: Uuid,
        action: Action,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(browser) = self.issue_editor() else {
            return;
        };
        let load = browser.detail.as_ref().unwrap_or(&browser.list);
        if browser.edit.is_some() || load.id != id {
            return;
        }
        let Some(Ok(page)) = &load.result else { return };
        let title = |value: String, w: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| {
                InputState::new(w, cx)
                    .placeholder("Issue title")
                    .default_value(value)
            })
        };
        let body = |label: &'static str, w: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| {
                TextareaState::new(w, cx)
                    .auto_grow(5, 12)
                    .placeholder(label)
            })
        };
        let draft = match (action, &page.items) {
            (Action::New, Items::List(_)) => Draft::Create(
                title(String::new(), w, cx),
                body("Description (optional)", w, cx),
            ),
            (Action::Retitle, Items::Read { issue, .. }) => {
                Draft::Retitle(issue.number, title(issue.title.clone(), w, cx))
            }
            (Action::Comment, Items::Read { issue, .. }) => {
                Draft::Comment(issue.number, body("Write a comment in Markdown", w, cx))
            }
            (Action::State, Items::Read { issue, .. }) => Draft::SetState(
                issue.number,
                match issue.state {
                    State::Open => State::Closed,
                    State::Closed => State::Open,
                },
            ),
            _ => return,
        };
        draft.focus(w, cx);
        browser.notice = None;
        browser.warning = None;
        browser.edit = Some(Editor {
            draft,
            stage: Stage::Draft,
            // The server picker and Local can hide this view without closing it.
            _navigation: cx.observe_self(|server, _| {
                if server.issues_hidden() {
                    server.check_issue_access();
                }
            }),
        });
        if matches!(action, Action::State) {
            self.review_issue(cx);
        }
        cx.notify();
    }

    fn review_issue(&mut self, cx: &mut Context<Self>) {
        let Some(browser) = self.issue_editor() else {
            return;
        };
        let Some(Editor {
            draft,
            stage: Stage::Draft,
            ..
        }) = &browser.edit
        else {
            return;
        };
        let change = draft.change(cx);
        if !change.valid() {
            let message = match change {
                Edit::Create { .. } => {
                    "Enter a one-line title of up to 1,024 characters. The description can be up to 8,192 bytes."
                }
                Edit::Retitle { .. } => "Enter a one-line title of up to 1,024 characters.",
                Edit::Comment { .. } => "Enter a comment of up to 8,192 bytes.",
                Edit::SetState { .. } => "Refresh the issue before changing its state.",
            };
            browser.warning = Some(message.into());
            cx.notify();
            return;
        }
        let request = Request::Review {
            project_id: browser.list.query.project_id.clone(),
            change,
        };
        self.send_issue_change(request, cx);
    }

    fn publish_issue(&mut self, reviewed: Uuid, cx: &mut Context<Self>) {
        let Some(browser) = self.issue_editor() else {
            return;
        };
        let Some(Editor {
            stage: Stage::Review { id, review_id, .. },
            ..
        }) = &browser.edit
        else {
            return;
        };
        if reviewed != *id {
            return;
        }
        let request = Request::Publish {
            project_id: browser.list.query.project_id.clone(),
            review_id: review_id.clone(),
        };
        self.send_issue_change(request, cx);
    }

    fn send_issue_change(&mut self, request: Request, cx: &mut Context<Self>) {
        let (Some(link), View::Issues(browser)) = (&self.link, &mut self.management) else {
            return;
        };
        let Some(edit) = &mut browser.edit else {
            return;
        };
        let request_id = Uuid::new_v4();
        let next = match &request {
            Request::Review { change, .. } => Stage::Checking(request_id, change.clone()),
            Request::Publish { .. } => Stage::Publishing(request_id),
        };
        match link.client.send(Command::IssueChange {
            request_id,
            request,
        }) {
            Ok(()) => {
                browser.warning = None;
                edit.stage = next;
            }
            Err(error) => browser.review_failed(error.to_string()),
        }
        cx.notify();
    }

    pub(in crate::shell::server) fn receive_issue_change(
        &mut self,
        request_id: Uuid,
        result: Result<Arc<Reply>, Error>,
        cx: &mut Context<Self>,
    ) {
        let Some(browser) = self.issue_editor() else {
            return;
        };
        let Some(edit) = &mut browser.edit else {
            return;
        };
        match &edit.stage {
            Stage::Checking(id, expected) if *id == request_id => {
                if let Ok(Reply::Review {
                    review_id,
                    repository,
                    viewer,
                    current_title,
                    change,
                }) = result.map(Arc::unwrap_or_clone)
                    && &change == expected
                    && !review_id.trim().is_empty()
                    && !repository.trim().is_empty()
                    && !viewer.trim().is_empty()
                    && match change {
                        Edit::Create { .. } => current_title.is_none(),
                        _ => current_title.as_ref().is_some_and(|s| !s.trim().is_empty()),
                    }
                {
                    edit.stage = Stage::Review {
                        id: request_id,
                        review_id,
                        repository,
                        viewer,
                        current_title,
                        change,
                    };
                } else {
                    browser.review_failed(
                        "Couldn’t verify this change. Check the issue and the tracker account on the host.".into()
                    );
                }
            }
            Stage::Publishing(id) if *id == request_id => {
                browser.edit = None;
                match result.as_deref() {
                    Ok(Reply::Published { number }) if browser.matches_issue(*number) => {
                        // The changed issue may have entered or left the current search.
                        browser.list.result = None;
                        self.read_issues(Read::Read { number: *number }, 1, cx);
                        if let View::Issues(browser) = &mut self.management {
                            browser.notice = Some(format!("Published changes to issue #{number}."));
                        }
                    }
                    Err(
                        Error::PermissionDenied
                        | Error::StaleSelection
                        | Error::Busy
                        | Error::InvalidCommand
                        | Error::Unsupported,
                    ) => {
                        browser.warning = Some(
                            "The server couldn’t apply this change. Check access and refresh the issue before reviewing again.".into()
                        );
                    }
                    _ => {
                        browser.warning = Some(
                            "The outcome is unknown. Check the issue on the tracker before sending again.".into()
                        );
                        self.uncertain = true;
                    }
                }
            }
            _ => {}
        }
    }
}

#[derive(Clone, Copy)]
enum Action {
    New,
    Retitle,
    Comment,
    State,
}

impl Browser {
    fn review_failed(&mut self, warning: String) {
        self.warning = Some(warning);
        if let Some(edit) = &mut self.edit {
            if matches!(edit.draft, Draft::SetState(..)) {
                self.edit = None;
            } else {
                edit.stage = Stage::Draft;
            }
        }
    }

    fn matches_issue(&self, number: u64) -> bool {
        (1..=i32::MAX as u64).contains(&number)
            && self.detail.as_ref().is_none_or(|load| {
                matches!(load.query.request, Read::Read { number: expected } if expected == number)
            })
    }

    pub(super) fn publishing(&self) -> bool {
        matches!(
            &self.edit,
            Some(Editor {
                stage: Stage::Publishing(_),
                ..
            })
        )
    }

    pub(super) fn edit_actions(&self, load: &Load, items: &Items, cx: &Context<Server>) -> Div {
        let id = load.id;
        let action = |key: &'static str, label: &'static str, action| {
            button(key, label)
                .small()
                .acts_on((id.to_string(), label))
                .on_click(cx.listener(move |s, _, w, cx| s.start_issue_edit(id, action, w, cx)))
        };
        let row = div().flex().gap(px(8.)).flex_wrap();
        match items {
            Items::List(_) => {
                row.child(action("remote-issue-new", "New issue…", Action::New).main())
            }
            Items::Read { issue, .. } => row
                .child(action("remote-issue-comment", "Comment…", Action::Comment))
                .child(action(
                    "remote-issue-retitle",
                    "Edit title…",
                    Action::Retitle,
                ))
                .child(action(
                    "remote-issue-state",
                    match issue.state {
                        State::Open => "Close issue…",
                        State::Closed => "Reopen issue…",
                    },
                    Action::State,
                )),
        }
    }
}

impl Editor {
    pub(super) fn view(&self, browser: &Browser, cx: &Context<Server>) -> Div {
        let project = visible(&browser.title);
        let root = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .p(px(16.))
            .gap(px(14.))
            .text_size(px(13.))
            .child(
                div()
                    .truncate()
                    .text_size(px(17.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("{project} · Issues")),
            )
            .when_some(browser.warning.clone(), |root, warning| {
                root.child(div().text_color(ui::WARNING).child(warning))
            });
        let row = div().flex().items_center().gap(px(8.));
        let cancel = button("remote-issue-cancel", "Cancel")
            .small()
            .acts_on(browser.search.entity_id())
            .on_click(cx.listener(|s, _, w, cx| {
                if let View::Issues(browser) = &mut s.management
                    && !browser.publishing()
                {
                    browser.edit = None;
                    browser.warning = None;
                    if browser.detail.is_none() {
                        browser.search.focus_handle(cx).focus(w, cx);
                    }
                    cx.notify();
                }
            }));
        match &self.stage {
            Stage::Draft => {
                let title_input = |field: &Entity<InputState>| {
                    Input::new(field).aria_label("Issue title").w_full()
                };
                let body_input = |field: &Entity<TextareaState>, label: &'static str| {
                    div()
                        .debug_selector(|| "remote-issue-body".into())
                        .child(Textarea::new(field).aria_label(label).w_full())
                };
                let form = div().flex().flex_col().gap(px(10.)).w_full().min_w_0();
                let (subject, form) = match &self.draft {
                    Draft::Create(title, body) => (
                        title.entity_id(),
                        form.child("New issue")
                            .child(title_input(title))
                            .child(body_input(body, "Description")),
                    ),
                    Draft::Retitle(number, title) => (
                        title.entity_id(),
                        form.child(format!("Edit title of #{number}"))
                            .child(title_input(title)),
                    ),
                    Draft::Comment(number, body) => (
                        body.entity_id(),
                        form.child(format!("Comment on #{number}"))
                            .child(body_input(body, "Comment")),
                    ),
                    Draft::SetState(..) => return root.child(cancel),
                };
                root.child(
                    div()
                        .id("remote-issue-draft")
                        .overflow_y_scroll()
                        .min_h_0()
                        .child(form),
                )
                .child(
                    row.child(cancel).child(
                        button("remote-issue-review", "Review…")
                            .small()
                            .main()
                            .acts_on(subject)
                            .on_click(cx.listener(|s, _, _, cx| s.review_issue(cx))),
                    ),
                )
            }
            Stage::Checking(..) => root
                .child("Checking the repository and account…")
                .child(row.child(cancel)),
            Stage::Publishing(_) => root.child("Sending the reviewed change…"),
            Stage::Review {
                id,
                repository,
                viewer,
                current_title,
                change,
                ..
            } => {
                let id = *id;
                let (verb, heading) = match change {
                    Edit::Create { .. } => ("Create issue", "Create an issue".to_owned()),
                    Edit::Retitle { number, .. } => {
                        ("Save title", format!("Change the title of #{number}"))
                    }
                    Edit::Comment { number, .. } => (
                        "Post comment",
                        format!("Post a public comment on #{number}"),
                    ),
                    Edit::SetState {
                        number,
                        state: State::Closed,
                    } => ("Close issue", format!("Close issue #{number}")),
                    Edit::SetState {
                        number,
                        state: State::Open,
                    } => ("Reopen issue", format!("Reopen issue #{number}")),
                };
                let mut review = div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .w_full()
                    .min_w_0()
                    .child(
                        ui::said("remote-issue-review-heading", Role::Heading, &heading)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(heading),
                    )
                    .child(field("Repository", repository))
                    .child(field("Account", viewer))
                    .when_some(current_title.as_deref(), |review, title| {
                        review.child(field("Current title", title))
                    });
                review = match change {
                    Edit::Create { title, body } => review
                        .child(field("Title", title))
                        .child(field("Description", body)),
                    Edit::Retitle { title, .. } => review.child(field("New title", title)),
                    Edit::Comment { body, .. } => review.child(field("Comment", body)),
                    Edit::SetState { .. } => review,
                };
                let mut actions = row.child(cancel);
                if !matches!(change, Edit::SetState { .. }) {
                    let back = button("remote-issue-back-edit", "Back to draft")
                        .small()
                        .quiet()
                        .acts_on(id.to_string())
                        .on_click(cx.listener(move |s, _, w, cx| {
                            if let Some(browser) = s.issue_editor()
                                && let Some(edit) = &mut browser.edit
                                && matches!(edit.stage, Stage::Review {id: current, ..} if current == id)
                            {
                                edit.stage = Stage::Draft;
                                edit.draft.focus(w, cx);
                                cx.notify();
                            }
                        }));
                    actions = actions.child(back);
                }
                let closing = matches!(
                    change,
                    Edit::SetState {
                        state: State::Closed,
                        ..
                    }
                );
                let publish = button("remote-issue-publish", verb)
                    .small()
                    .main()
                    .when(closing, |b| b.danger())
                    .acts_on(id.to_string())
                    .on_click(cx.listener(move |s, _, _, cx| s.publish_issue(id, cx)));
                root.child(
                    div()
                        .id(SharedString::from(format!("remote-issue-review-{id}")))
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .child(review),
                )
                .child(actions.child(div().flex_1()).child(publish))
            }
        }
    }
}

fn labelled(label: &'static str, content: impl IntoElement) -> Stateful<Div> {
    ui::said(label, Role::Group, label)
        .w_full()
        .min_w_0()
        .child(div().text_color(ui::MUTED).mb(px(4.)).child(label))
        .child(content)
}

fn field(label: &'static str, value: &str) -> Stateful<Div> {
    let text: SharedString = if value.is_empty() {
        "(empty)".into()
    } else {
        visible(value).into_owned().into()
    };
    labelled(
        label,
        div()
            .id("value")
            .role(Role::Label)
            .aria_value(text.clone())
            .p(px(8.))
            .rounded(px(6.))
            .bg(ui::RAISED)
            .whitespace_normal()
            .child(text),
    )
}
