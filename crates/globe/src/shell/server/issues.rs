mod edit;

use super::{Server, management::View};
use crate::{
    press::{Fixed, Press},
    ui::{self, button},
};
use globe_core::{
    git::issues::{
        State,
        browse::{Items, Page, Query, Request, Summary},
    },
    readable::visible,
};
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputEvent, InputState};
use std::sync::Arc;
use t3_client::{Command, Connection, Error, Project};
use uuid::Uuid;

pub(super) struct Browser {
    title: String,
    workspace_root: String,
    search: Entity<InputState>,
    list: Load,
    detail: Option<Load>,
    editable: bool,
    edit: Option<edit::Editor>,
    notice: Option<String>,
    warning: Option<String>,
}

struct Load {
    id: Uuid,
    query: Query,
    result: Option<Result<Arc<Page>, Error>>,
}

impl Load {
    fn start(client: &Connection, query: Query) -> Self {
        let id = Uuid::new_v4();
        let result = client.send(Command::Issues {
            request_id: id,
            query: query.clone(),
        });
        Self {
            id,
            query,
            result: result.err().map(Err),
        }
    }
}

impl Server {
    pub(super) fn issue_project(&self) -> Option<&Project> {
        if self.link.is_none() || self.reconnecting || !self.config.as_ref()?.can_read_issues {
            return None;
        }
        self.shell.as_ref()?.issue_project()
    }

    fn issues_hidden(&self) -> bool {
        self.background || self.choosing_server || self.confirming_disconnect
    }

    pub(super) fn check_issue_access(&mut self) {
        let View::Issues(browser) = &self.management else {
            return;
        };
        if self.issue_project().is_none_or(|p| {
            p.id != browser.list.query.project_id || p.workspace_root != browser.workspace_root
        }) {
            self.uncertain |= self.issue_publishing();
            self.management = View::Closed;
            return;
        }
        let editable = self.config.as_ref().is_some_and(|c| c.can_edit_issues);
        let visible = !self.issues_hidden();
        if let View::Issues(browser) = &mut self.management {
            browser.editable = editable;
            if !editable || !visible {
                self.uncertain |= browser.publishing();
                browser.edit = None;
                browser.warning = None;
            }
        }
    }

    pub(super) fn open_issues(&mut self, id: &str, w: &mut Window, cx: &mut Context<Self>) {
        if self.issues_hidden() || self.editor.is_some() || self.management.active() {
            return;
        }
        let Some(project) = self.issue_project().filter(|p| p.id == id) else {
            return;
        };
        let title = project.title.clone();
        let workspace_root = project.workspace_root.clone();
        let Some(link) = &self.link else { return };
        let list = Load::start(
            &link.client,
            Query {
                project_id: id.to_owned(),
                page: 1,
                request: Request::List {
                    state: Some(State::Open),
                    query: String::new(),
                },
            },
        );
        let search = cx.new(|cx| InputState::new(w, cx).placeholder("Search issues"));
        cx.subscribe(&search, |s, field, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. })
                && let View::Issues(browser) = &s.management
                && browser.edit.is_none()
                && browser.detail.is_none()
                && browser.search.entity_id() == field.entity_id()
            {
                s.search_issues(browser.state(), cx);
            }
        })
        .detach();
        self.detach_terminal();
        self.clear_diff_find();
        search.focus_handle(cx).focus(w, cx);
        self.management = View::Issues(Box::new(Browser {
            title,
            workspace_root,
            search,
            list,
            detail: None,
            editable: self.config.as_ref().is_some_and(|c| c.can_edit_issues),
            edit: None,
            notice: None,
            warning: None,
        }));
        cx.notify();
    }

    fn search_issues(&mut self, state: Option<State>, cx: &mut Context<Self>) {
        if let View::Issues(browser) = &self.management
            && browser.detail.is_none()
        {
            let query = browser.search.read(cx).value().trim().to_owned();
            self.read_issues(Request::List { state, query }, 1, cx);
        }
    }

    fn read_issues(&mut self, request: Request, page: u32, cx: &mut Context<Self>) {
        self.check_issue_access();
        if self.issues_hidden() {
            return;
        }
        let (View::Issues(browser), Some(link)) = (&mut self.management, &self.link) else {
            return;
        };
        if browser.edit.is_some() {
            return;
        }
        browser.notice = None;
        browser.warning = None;
        let project_id = browser.list.query.project_id.clone();
        let load = Load::start(
            &link.client,
            Query {
                project_id,
                page,
                request,
            },
        );
        match load.query.request {
            Request::List { .. } => {
                browser.list = load;
                browser.detail = None;
            }
            Request::Read { .. } => browser.detail = Some(load),
        }
        cx.notify();
    }

    fn back_to_issues(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let View::Issues(browser) = &mut self.management else {
            return;
        };
        if browser.edit.is_some() {
            return;
        }
        browser.detail = None;
        browser.warning = None;
        browser.notice = None;
        browser.search.focus_handle(cx).focus(window, cx);
        if browser.list.result.is_none() {
            let query = browser.list.query.clone();
            self.read_issues(query.request, query.page, cx);
        }
        cx.notify();
    }

    pub(super) fn receive_issues(&mut self, id: Uuid, result: Result<Arc<Page>, Error>) {
        self.check_issue_access();
        if let View::Issues(browser) = &mut self.management {
            let load = browser.detail.as_mut().unwrap_or(&mut browser.list);
            if load.id == id && load.result.is_none() {
                load.result = Some(result);
            }
        }
    }
}

impl Browser {
    fn state(&self) -> Option<State> {
        match self.list.query.request {
            Request::List { state, .. } => state,
            Request::Read { .. } => None,
        }
    }

    fn filters(&self, cx: &Context<Server>) -> Div {
        let state = self.state();
        let mut bar = div()
            .flex()
            .gap(px(6.))
            .items_center()
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&self.search)
                        .aria_label("Search project issues")
                        .w_full(),
                ),
            )
            .child(
                button("remote-issue-search", "Search")
                    .small()
                    .acts_on((self.search.entity_id(), self.search.read(cx).value()))
                    .on_click(cx.listener(move |s, _, _, cx| s.search_issues(state, cx))),
            );
        for (label, filter) in [
            ("Open", Some(State::Open)),
            ("Closed", Some(State::Closed)),
            ("All", None),
        ] {
            bar = bar.child(
                button(SharedString::from(format!("remote-issues-{label}")), label)
                    .small()
                    .quiet()
                    .selected(state == filter)
                    .acts_on((self.search.entity_id(), label))
                    .on_click(cx.listener(move |s, _, _, cx| s.search_issues(filter, cx))),
            );
        }
        bar
    }

    pub(super) fn view(&self, cx: &Context<Server>) -> Div {
        if let Some(edit) = &self.edit {
            return edit.view(self, cx);
        }
        let load = self.detail.as_ref().unwrap_or(&self.list);
        let detail = self.detail.is_some();
        let mut bar = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .when(detail, |bar| {
                bar.child(
                    button("remote-issues-back", "Back to list")
                        .small()
                        .acts_on(load.id.to_string())
                        .on_click(cx.listener(|s, _, w, cx| s.back_to_issues(w, cx))),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(17.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("{} · Issues", visible(&self.title))),
            )
            .when(!self.editable, |bar| {
                bar.child(div().text_color(ui::MUTED).child("Read only"))
            });
        let page = load.query.page;
        let more = matches!(&load.result, Some(Ok(data)) if data.more);
        for (id, label, target) in [
            (
                "remote-issues-prev",
                if detail { "Newer" } else { "Previous" },
                (page > 1).then_some(page - 1),
            ),
            (
                "remote-issues-next",
                if detail { "Older" } else { "Next" },
                more.then_some(page + 1),
            ),
            (
                "remote-issues-refresh",
                "Refresh",
                load.result.is_some().then_some(page),
            ),
        ] {
            if let Some(target) = target {
                let request = load.query.request.clone();
                bar = bar.child(
                    button(id, label)
                        .small()
                        .acts_on(load.id.to_string())
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.read_issues(request.clone(), target, cx)
                        })),
                );
            }
        }
        let root = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .p(px(16.))
            .gap(px(12.))
            .text_size(px(13.))
            .child(
                bar.child(
                    button("remote-issues-close", "Done")
                        .small()
                        .acts_on(Fixed)
                        .on_click(cx.listener(|s, _, w, cx| s.close_management(w, cx))),
                ),
            )
            .when(!detail, |root| root.child(self.filters(cx)))
            .when_some(self.notice.clone(), |root, notice| root.child(notice))
            .when_some(self.warning.clone(), |root, warning| {
                root.child(div().text_color(ui::WARNING).child(warning))
            });
        let data = match &load.result {
            None => return root.child(div().text_color(ui::MUTED).child("Loading issues…")),
            Some(Err(error)) => return root.child(div().text_color(ui::WARNING).child(match error {
                Error::Rejected => "Couldn’t load issues. Check the repository and tracker sign-in on the host. Share again if the origin changed.".to_owned(),
                Error::InvalidCommand => "Use up to 200 characters without line breaks for search.".to_owned(),
                _ => error.to_string(),
            })),
            Some(Ok(data)) => data,
        };
        let root = root.when(self.editable, |root| {
            root.child(self.edit_actions(load, &data.items, cx))
        });
        let mut content = div()
            .id(SharedString::from(format!("remote-issue-page-{}", load.id)))
            .overflow_y_scroll()
            .flex_1()
            .min_h_0()
            .w_full();
        match &data.items {
            Items::List(rows) => {
                if rows.is_empty() {
                    return root.child("No matching issues.");
                }
                for (index, issue) in rows.iter().enumerate() {
                    let number = issue.number;
                    let title = format!("#{number}  {}", visible(&issue.title));
                    content = content.child(
                        div()
                            .id(("remote-issue", index))
                            .debug_selector(move || format!("remote-issue-{index}"))
                            .role(Role::Button)
                            .aria_label(title.clone())
                            .cursor_pointer()
                            .hover(|s| s.bg(ui::HOVER))
                            .p(px(10.))
                            .border_b_1()
                            .border_color(ui::BORDER)
                            .child(div().truncate().text_color(ui::STRONG).child(title))
                            .child(metadata(issue))
                            .acts_on((load.id.to_string(), number.to_string()))
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.read_issues(Request::Read { number }, 1, cx)
                            })),
                    );
                }
            }
            Items::Read {
                issue,
                body,
                comments,
                comments_unavailable,
            } => {
                content = content
                    .child(
                        div()
                            .text_size(px(17.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("#{}  {}", issue.number, visible(&issue.title))),
                    )
                    .child(metadata(issue))
                    .child(
                        div()
                            .debug_selector(|| "remote-issue-description".into())
                            .py(px(14.))
                            .whitespace_normal()
                            .child(if body.is_empty() {
                                "No description.".to_owned()
                            } else {
                                visible(body).into_owned()
                            }),
                    );
                if *comments_unavailable {
                    content = content.child(
                        div()
                            .text_color(ui::WARNING)
                            .child("Comments are unavailable."),
                    );
                }
                for (index, row) in comments.iter().enumerate() {
                    content = content.child(
                        div()
                            .debug_selector(move || format!("remote-issue-comment-{index}"))
                            .border_t_1()
                            .border_color(ui::BORDER)
                            .py(px(10.))
                            .child(div().truncate().text_color(ui::MUTED).child(format!(
                                "{} · {}",
                                visible(row.author.as_deref().unwrap_or("Unknown author")),
                                visible(&row.created_at)
                            )))
                            .child(
                                div()
                                    .whitespace_normal()
                                    .child(visible(&row.body).into_owned()),
                            ),
                    );
                }
            }
        }
        root.child(content)
    }
}

fn metadata(issue: &Summary) -> Div {
    let author = visible(issue.author.as_deref().unwrap_or("Unknown author"));
    let count = issue.comment_count;
    let comments = if count == 1 { "comment" } else { "comments" };
    div()
        .truncate()
        .mt(px(4.))
        .text_color(ui::MUTED)
        .text_size(px(12.))
        .child(format!(
            "{} · {author} · {count} {comments}",
            issue.state.name()
        ))
}
