//! Search and read text in the selected thread's server checkout. The
//! directory, permission and selection have to remain valid through reply.
use super::{Server, editor::Version, inspect::Panel};
use crate::{
    press::{Press, Serial},
    ui::{self, button},
};
use globe_core::readable::visible;
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputEvent, InputState};
use std::sync::Arc;
use t3_client::{Checkout, Command, Error, FileRequest, Files, Read};

pub(super) struct Browser {
    checkout: Checkout,
    search: Entity<InputState>,
    page: Page,
    revision: usize,
}

enum Page {
    Loading(Read),
    Failed(Error),
    Ready(Arc<Files>),
    Editable(Version),
}

impl Server {
    pub(super) fn checkout(&self) -> Option<Checkout> {
        self.shell.as_ref()?.checkout(&self.detail.as_ref()?.id)
    }

    pub(super) fn files_current(&mut self) {
        self.check_editor();
        if let Panel::Files(browser) = &self.panel
            && (self.checkout().as_ref() != Some(&browser.checkout)
                || self.link.is_none()
                || !self.config.as_ref().is_some_and(|c| c.can_read_files))
        {
            self.panel = Panel::Conversation;
        }
    }

    pub(super) fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor.is_some() || !self.config.as_ref().is_some_and(|c| c.can_read_files) {
            return;
        }
        let Some(checkout) = self.checkout() else {
            return;
        };
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search files by name"));
        cx.subscribe_in(&search, window, |server, input, event, _, cx| {
            if matches!(event, InputEvent::PressEnter { .. })
                && matches!(&server.panel, Panel::Files(b) if &b.search == input)
            {
                server.search_files(cx);
            }
        })
        .detach();
        search.focus_handle(cx).focus(window, cx);
        self.detach_terminal();
        self.panel = Panel::Files(Browser {
            checkout,
            search,
            page: Page::Failed(Error::Closed),
            revision: 0,
        });
        self.search_files(cx);
    }

    fn search_files(&mut self, cx: &mut Context<Self>) {
        if let Panel::Files(browser) = &self.panel {
            self.read_files(
                Read::Search(browser.search.read(cx).value().to_string()),
                cx,
            );
        }
    }

    fn read_files(&mut self, operation: Read, cx: &mut Context<Self>) {
        if self.editor.is_some() {
            return;
        }
        let Panel::Files(browser) = &self.panel else {
            return;
        };
        let request = FileRequest {
            checkout: browser.checkout.clone(),
            operation: operation.clone(),
        };
        let result = self
            .link
            .as_ref()
            .ok_or(Error::Closed)
            .and_then(|link| link.client.send(Command::Files(request)));
        if let Panel::Files(browser) = &mut self.panel {
            browser.revision += 1;
            browser.page = match result {
                Ok(()) => Page::Loading(operation),
                Err(error) => Page::Failed(error),
            };
        }
        cx.notify();
    }

    pub(super) fn receive_files(
        &mut self,
        request: FileRequest,
        result: Result<Arc<Files>, Error>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editor.is_some() {
            self.received_latest(request, result, window, cx);
            return;
        }
        if let Panel::Files(browser) = &mut self.panel
            && browser.checkout == request.checkout
            && matches!(&browser.page,Page::Loading(op) if *op==request.operation)
        {
            browser.page = match result {
                Ok(files) => match Version::from_read(&files, &request.operation) {
                    Some(version) => Page::Editable(version),
                    None => Page::Ready(files),
                },
                Err(e) => Page::Failed(e),
            };
        }
    }

    fn edit_preview(
        &mut self,
        key: &(EntityId, Serial),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Panel::Files(browser) = &self.panel else {
            return;
        };
        let Page::Editable(version) = &browser.page else {
            return;
        };
        if *key == browser.key() {
            self.start_edit(browser.checkout.clone(), version.clone(), window, cx);
        }
    }

    pub(super) fn return_to_files(
        &mut self,
        version: Option<Version>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Panel::Files(browser) = &mut self.panel {
            if let Some(version) = version {
                browser.revision += 1;
                browser.page = Page::Editable(version);
                browser.search.focus_handle(cx).focus(window, cx);
                return;
            }
            self.panel = Panel::Conversation;
        }
        self.focus(window, cx);
    }
}

impl Browser {
    fn key(&self) -> (EntityId, Serial) {
        (self.search.entity_id(), Serial(self.revision))
    }

    #[cfg(test)]
    pub(super) fn ready(&self) -> Option<&Files> {
        match &self.page {
            Page::Ready(data) => Some(data),
            Page::Editable(version) => Some(&version.files),
            Page::Failed(error) => panic!("reading the fixture failed: {error}"),
            Page::Loading(_) => None,
        }
    }

    pub(super) fn view(&self, can_write: bool, cx: &Context<Server>) -> Div {
        let bar = div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&self.search)
                        .w_full()
                        .aria_label("Search server files"),
                ),
            )
            .child(
                button("remote-file-search", "Search")
                    .small()
                    .acts_on((
                        self.checkout.thread_id.clone(),
                        self.search.read(cx).value(),
                    ))
                    .on_click(cx.listener(|s, _, _, cx| s.search_files(cx))),
            );
        let body = div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(16.))
            .text_size(px(13.))
            .child(bar);
        let result = match &self.page {
            Page::Loading(_) => {
                return body.child(div().text_color(ui::MUTED).child("Reading server files…"));
            }
            Page::Failed(error) => {
                return body.child(div().text_color(ui::WARNING).child(match error {
                    Error::Rejected => {
                        "This file or folder isn’t available as text on the server.".to_owned()
                    }
                    _ => error.to_string(),
                }));
            }
            Page::Ready(files) => files.clone(),
            Page::Editable(version) => version.files.clone(),
        };
        match &*result {
            Files::List { paths, truncated } => {
                if paths.is_empty() {
                    return body.child("No matching files.");
                }
                let weak = cx.weak_entity();
                let list = result.clone();
                let thread = self.checkout.thread_id.clone();
                body.when(*truncated, |body| {
                    body.child(
                        div()
                            .text_color(ui::MUTED)
                            .child("Showing the first 200 matches. Refine your search for more."),
                    )
                })
                .child(
                    uniform_list("remote-file-list", paths.len(), move |range, _, _| {
                        let Files::List { paths, .. } = &*list else {
                            return Vec::new();
                        };
                        range
                            .map(|i| {
                                let weak = weak.clone();
                                let text = visible(&paths[i]).into_owned();
                                div()
                                    .id(("remote-file", i))
                                    .debug_selector(move || format!("remote-file-{i}"))
                                    .w_full()
                                    .h(px(30.))
                                    .px(px(8.))
                                    .flex()
                                    .items_center()
                                    .role(Role::Button)
                                    .aria_label(text.clone())
                                    .rounded(px(5.))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(ui::HOVER))
                                    .child(div().truncate().child(text))
                                    .acts_on((thread.clone(), paths[i].clone()))
                                    .on_click(move |(_, path), _, cx| {
                                        let _ = weak.update(cx, |s, cx| {
                                            s.read_files(Read::Open(path.clone()), cx)
                                        });
                                    })
                            })
                            .collect()
                    })
                    .w_full()
                    .flex_1()
                    .min_h_0(),
                )
            }
            Files::Text(file) => {
                let lines = file.line_count();
                let key = self.key();
                let copy = result.clone();
                let header = div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        button("remote-file-back", "Back")
                            .small()
                            .quiet()
                            .acts_on(key)
                            .on_click(cx.listener(|s, _, w, cx| {
                                if let Panel::Files(browser) = &s.panel {
                                    browser.search.focus_handle(cx).focus(w, cx);
                                }
                                s.search_files(cx);
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(visible(&file.path).into_owned()),
                    )
                    .when(
                        can_write && matches!(self.page, Page::Editable(_)),
                        |header| {
                            header.child(
                                button("remote-file-edit", "Edit here")
                                    .small()
                                    .main()
                                    .acts_on(key)
                                    .on_click(
                                        cx.listener(|s, key, w, cx| s.edit_preview(key, w, cx)),
                                    ),
                            )
                        },
                    )
                    .child(
                        button(
                            "remote-file-copy",
                            if file.truncated {
                                "Copy preview"
                            } else {
                                "Copy text"
                            },
                        )
                        .small()
                        .quiet()
                        .acts_on(key)
                        .on_click(move |_, _, cx| {
                            if let Files::Text(file) = &*copy {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    file.contents().to_owned(),
                                ));
                            }
                        }),
                    );
                let body = body.child(header).when(file.truncated, |body| {
                    body.child(
                        div()
                            .text_color(ui::WARNING)
                            .child(format!("Partial preview · {} bytes in file", file.bytes)),
                    )
                });
                if lines == 0 {
                    return body.child("Empty file");
                }
                body.child(
                    uniform_list("remote-file-contents", lines, move |range, _, cx| {
                        let Files::Text(file) = &*result else {
                            return Vec::new();
                        };
                        range
                            .filter_map(|i| {
                                let line = file.line(i)?;
                                let text =
                                    visible(&line[..line.floor_char_boundary(4096)]).into_owned();
                                Some(
                                    div()
                                        .h(px(20.))
                                        .w_full()
                                        .flex()
                                        .items_center()
                                        .gap(px(12.))
                                        .font_family(ui::code(cx))
                                        .text_size(px(12.))
                                        .child(
                                            div()
                                                .w(px(56.))
                                                .flex_shrink_0()
                                                .text_color(ui::FAINT)
                                                .text_right()
                                                .child((i + 1).to_string()),
                                        )
                                        .child(div().flex_1().min_w_0().truncate().child(text)),
                                )
                            })
                            .collect()
                    })
                    .w_full()
                    .flex_1()
                    .min_h_0(),
                )
            }
        }
    }
}
