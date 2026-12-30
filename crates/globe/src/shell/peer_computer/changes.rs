//! The host alone reads Git. Its path labels are inert text. Only the opaque
//! ID from the file list goes back over the authenticated channel.

use super::{
    PeerComputer,
    actions::Review,
    link::{Command, Seen},
};
use crate::{
    shell::server::inspect::{Changes, Patch},
    split_diff::Mode,
    ui::{self, button, pt},
};
use globe_core::readable::visible;
use globe_protocol::{Area, ChangeId, ChangeList, MessageId, Response};
use gpui::{prelude::*, *};
use std::{collections::HashSet, sync::Arc};

impl crate::press::Subject for MessageId {}
impl crate::press::Subject for ChangeId {}

pub(super) enum Reply {
    Files(Arc<ChangeList>),
    Patch {
        patch: Arc<Patch>,
        cut: bool,
        binary: bool,
    },
    Failed(&'static str),
}

impl Reply {
    /// Parse a bounded diff on the connection task, away from the window.
    pub fn from_host(result: Result<Response, globe_protocol::Error>) -> Self {
        match result {
            Ok(Response::ChangeList(list)) => {
                let mut ids = HashSet::new();
                if list.files.iter().any(|f| !ids.insert(&f.id)) {
                    return Self::Failed(
                        "This file list contains duplicate IDs. Refresh the changes.",
                    );
                }
                Self::Files(Arc::new(list))
            }
            Ok(Response::ChangeDiff(diff)) => Self::Patch {
                patch: Arc::new(Patch::new(diff.diff, Vec::new())),
                cut: diff.cut,
                binary: diff.binary,
            },
            _ => Self::Failed("Couldn’t read these changes. Reopen Changes to refresh the list."),
        }
    }
}

enum Page {
    Loading,
    Failed(&'static str),
    List(Arc<ChangeList>),
    Diff {
        source: Arc<Patch>,
        changes: Changes,
        cut: bool,
        binary: bool,
    },
}

pub(super) struct Browser {
    token: MessageId,
    parent: Option<(Arc<ChangeList>, String)>,
    page: Page,
}

impl Browser {
    pub fn show(&mut self, token: MessageId, reply: Reply) {
        if self.token != token || !matches!(self.page, Page::Loading) {
            return;
        }
        self.page = match reply {
            Reply::Files(list) if self.parent.is_none() => Page::List(list),
            Reply::Patch { patch, cut, binary } if self.parent.is_some() => Page::Diff {
                changes: Changes::new(patch.clone()),
                source: patch,
                cut,
                binary,
            },
            Reply::Failed(reason) => Page::Failed(reason),
            _ => Page::Failed("Unexpected reply from the other computer."),
        };
    }

    pub fn back(&mut self) -> bool {
        let Some((list, _)) = self.parent.take() else {
            return false;
        };
        self.token = globe_client::new_id();
        self.page = Page::List(list);
        true
    }

    pub fn view(&self, cx: &mut Context<PeerComputer>) -> Div {
        let caption = self
            .parent
            .as_ref()
            .map_or("Remote changes", |(_, name)| name.as_str());
        let panel = div()
            .flex()
            .flex_col()
            .w_full()
            .min_h_0()
            .flex_1()
            .p(px(10.))
            .gap(px(8.))
            .child(
                div()
                    .truncate()
                    .flex_shrink_0()
                    .child(visible(caption).into_owned()),
            );
        match &self.page {
            Page::Loading => panel.child("Reading changes…"),
            Page::Failed(why) => panel.child(*why),
            Page::List(list) if list.files.is_empty() => panel.child("No file changes."),
            Page::List(list) => {
                let count = list.files.len();
                let token = self.token.clone();
                let list = list.clone();
                panel
                    .when(list.total > count as u64, |p| {
                        p.child(format!("Showing {count} of {} files.", list.total))
                    })
                    .child(
                        uniform_list(
                            "peer-file-list",
                            count,
                            cx.processor(move |_, range: std::ops::Range<usize>, _, cx| {
                                range
                                    .filter_map(|index| {
                                        let file = list.files.get(index)?;
                                        let area = match file.area {
                                            Area::Staged => "Staged",
                                            Area::Working => "Working",
                                            Area::Committed => "Committed",
                                            Area::Unknown => "Changed",
                                        };
                                        let path = visible(&file.path).into_owned();
                                        Some(
                                            button(("peer-file", index), format!("Show {path}"))
                                                .quiet()
                                                .justify_start()
                                                .w_full()
                                                .h(pt(34.))
                                                .child(div().truncate().flex_1().child(path))
                                                .child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .text_color(ui::MUTED)
                                                        .child(area),
                                                )
                                                .acts_on((token.clone(), file.id.clone()))
                                                .on_click(cx.listener(PeerComputer::read_file)),
                                        )
                                    })
                                    .collect::<Vec<_>>()
                            }),
                        )
                        .min_h_0()
                        .flex_1()
                        .w_full(),
                    )
            }
            Page::Diff { binary: true, .. } => panel.child("Binary file. No text preview."),
            Page::Diff { changes, cut, .. } => panel
                .child(
                    div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap(px(8.))
                        .when(*cut, |p| p.child("The host shortened this diff."))
                        .child(
                            button("peer-copy-patch", "Copy diff")
                                .small()
                                .acts_on(self.token.clone())
                                .on_click(cx.listener(PeerComputer::copy_patch)),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .child(changes.lines(Mode::Unified, cx)),
                ),
        }
    }
}

impl PeerComputer {
    fn copy_patch(&mut self, token: &MessageId, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(Review::Changes(browser)) = self.thread.as_ref().and_then(|t| t.review.as_ref())
            && &browser.token == token
            && let Page::Diff { source, .. } = &browser.page
        {
            cx.write_to_clipboard(ClipboardItem::new_string(source.copy()));
        }
    }

    pub(super) fn show_changes(
        &mut self,
        seen: &Seen,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(t) = &self.thread else { return };
        if &t.seen != seen
            || t.review.is_some()
            || !t.changes
            || t.controls.is_none()
            || t.pending.is_some()
        {
            return;
        }
        self.read_changes(None, window, cx);
    }

    fn read_file(
        &mut self,
        (token, id): &(MessageId, ChangeId),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Review::Changes(browser)) = self.thread.as_ref().and_then(|t| t.review.as_ref())
        else {
            return;
        };
        let Page::List(files) = &browser.page else {
            return;
        };
        if &browser.token != token {
            return;
        }
        let Some(file) = files.files.iter().find(|f| &f.id == id) else {
            return;
        };
        self.read_changes(
            Some((files.clone(), file.id.clone(), file.path.clone())),
            window,
            cx,
        );
    }

    fn read_changes(
        &mut self,
        file: Option<(Arc<ChangeList>, ChangeId, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(t) = &mut self.thread else { return };
        let token = globe_client::new_id();
        let change = file.as_ref().map(|(_, id, _)| id.clone());
        let parent = file.map(|(list, _, path)| (list, path));
        let request = Command::Read {
            seen: t.seen,
            token: token.clone(),
            change,
        };
        t.review = Some(Review::Changes(Box::new(Browser {
            token,
            parent,
            page: Page::Loading,
        })));
        self.command(request, cx);
        window.focus(&self.focus, cx);
        cx.notify();
    }
}
