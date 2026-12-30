use super::Server;
use crate::{
    press::Fixed,
    ui::{self, button},
};
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputEvent, InputState};
use std::sync::Arc;
use t3_client::{Command, Error, RefPage, RefQuery};

pub(super) struct Browser {
    search: Entity<InputState>,
    request: RefQuery,
    previous: Vec<usize>,
    result: Option<Result<Arc<RefPage>, Error>>,
}

enum Page {
    First,
    Previous,
    Next,
}

impl Server {
    pub(super) fn toggle_branches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = &mut self.repository else {
            return;
        };
        if repo.branches.take().is_some() {
            cx.notify();
            return;
        }
        if !repo.ready() {
            return;
        }
        let request = RefQuery {
            checkout: repo.checkout.clone(),
            query: String::new(),
            cursor: 0,
        };
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Find a branch"));
        cx.subscribe(&search, |s, field, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { shift: false, .. })
                && s.repository
                    .as_ref()
                    .and_then(|r| r.branches.as_ref())
                    .is_some_and(|b| b.search.entity_id() == field.entity_id())
            {
                s.read_branches(Page::First, cx);
            }
        })
        .detach();
        search.focus_handle(cx).focus(window, cx);
        repo.branches = Some(Browser {
            search,
            request,
            previous: vec![],
            result: None,
        });
        self.read_branches(Page::First, cx);
    }

    fn read_branches(&mut self, page: Page, cx: &mut Context<Self>) {
        if !self.git_available() || self.choosing_server || self.background {
            return;
        }
        let Some(browser) = self.repository.as_ref().and_then(|r| r.branches.as_ref()) else {
            return;
        };
        if !self.current_git(&browser.request.checkout) {
            return;
        }
        let mut request = browser.request.clone();
        request.cursor = match page {
            Page::First => {
                request.query = browser.search.read(cx).value().trim().to_owned();
                0
            }
            Page::Previous => {
                let Some(cursor) = browser.previous.last() else {
                    return;
                };
                *cursor
            }
            Page::Next => {
                let Some(Ok(data)) = &browser.result else {
                    return;
                };
                let Some(cursor) = data.next_cursor else {
                    return;
                };
                cursor
            }
        };
        if self.send(Command::ListRefs(request.clone()))
            && let Some(browser) = self.repository.as_mut().and_then(|r| r.branches.as_mut())
        {
            match page {
                Page::First => browser.previous.clear(),
                Page::Previous => {
                    browser.previous.pop();
                }
                Page::Next => browser.previous.push(browser.request.cursor),
            }
            browser.request = request;
            browser.result = None;
        }
        cx.notify();
    }

    pub(in crate::shell::server) fn refs_received(
        &mut self,
        request: RefQuery,
        result: Result<Arc<RefPage>, Error>,
    ) {
        if let Some(browser) = self.repository.as_mut().and_then(|r| r.branches.as_mut())
            && browser.request == request
            && browser.result.is_none()
        {
            browser.result = Some(result);
        }
    }
}

#[cfg(test)]
impl super::Repository {
    pub(in crate::shell::server) fn has_branch(&self, branch: &str) -> bool {
        self.branches
            .as_ref()
            .and_then(|b| b.result.as_ref())
            .is_some_and(|result| {
                result
                    .as_ref()
                    .is_ok_and(|page| page.refs.iter().any(|r| r.current && r.name == branch))
            })
    }
}

impl Browser {
    pub(super) fn view(&self, cx: &Context<Server>) -> Div {
        let mut root = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .debug_selector(|| "remote-refs-query".into())
                            .child(
                                Input::new(&self.search)
                                    .aria_label("Find a branch")
                                    .w_full(),
                            ),
                    )
                    .child(
                        button("remote-refs-search", "Search")
                            .acts_on(Fixed)
                            .on_click(cx.listener(|s, _, _, cx| s.read_branches(Page::First, cx))),
                    ),
            );
        let data = match &self.result {
            None => return root.child("Reading branches…"),
            Some(Err(error)) => {
                return root.child(div().text_color(ui::DANGER).child(error.to_string()));
            }
            Some(Ok(data)) => data.clone(),
        };
        if !data.is_repo {
            return root.child("This server folder has no Git repository.");
        }
        let mut controls = div().flex().items_center().gap(px(8.)).child(
            div()
                .flex_1()
                .text_color(ui::MUTED)
                .child(format!("{} branches", data.total_count)),
        );
        if !self.previous.is_empty() {
            controls = controls.child(
                button("remote-refs-prev", "Previous")
                    .small()
                    .acts_on(self.search.entity_id())
                    .on_click(cx.listener(|s, _, _, cx| s.read_branches(Page::Previous, cx))),
            );
        }
        if data.next_cursor.is_some() {
            controls = controls.child(
                button("remote-refs-next", "Next")
                    .small()
                    .acts_on(self.search.entity_id())
                    .on_click(cx.listener(|s, _, _, cx| s.read_branches(Page::Next, cx))),
            );
        }
        root = root.child(controls);
        if data.refs.is_empty() {
            return root.child("No matching branches.");
        }
        root.child(
            uniform_list(
                ("remote-refs", self.request.cursor),
                data.refs.len(),
                move |range, _, _| {
                    range
                        .filter_map(|i| {
                            let item = data.refs.get(i)?;
                            Some(
                                div()
                                    .debug_selector(move || format!("remote-ref-{i}"))
                                    .flex()
                                    .h(px(36.))
                                    .items_center()
                                    .gap(px(8.))
                                    .border_b_1()
                                    .border_color(ui::BORDER)
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .child(item.name.clone()),
                                    )
                                    .when(item.current, |row| {
                                        row.child(div().text_color(ui::ACCENT).child("Current"))
                                    })
                                    .when(item.is_default, |row| {
                                        row.child(div().text_color(ui::MUTED).child("Primary"))
                                    })
                                    .when(item.is_remote, |row| {
                                        row.child(div().text_color(ui::MUTED).child("Remote"))
                                    }),
                            )
                        })
                        .collect()
                },
            )
            .flex_1()
            .min_h_0()
            .w_full(),
        )
    }
}
