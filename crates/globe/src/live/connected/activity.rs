//! Merge only public, ordered turn items. Activity details are inert text,
//! even if the server sends a path or a Markdown link.
use super::ConnectedTranscript;
use crate::{chat::activity::ToolCalls, readable, ui};
use globe_core::readable::{line, visible};
use gpui::{prelude::*, *};
use std::{collections::HashSet, sync::Arc};
use t3_client::{Activity, ActivityKind, Message, MessagePhase, Thread};

#[derive(Clone)]
pub(super) enum Entry {
    Message(Arc<Message>),
    Work(Arc<Activity>),
    Error(Arc<Activity>),
    Group {
        first: Arc<Activity>,
        count: usize,
        failed: usize,
        running: usize,
    },
}

impl Entry {
    pub(super) fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Message(a), Self::Message(b)) => Arc::ptr_eq(a, b),
            (Self::Work(a), Self::Work(b)) | (Self::Error(a), Self::Error(b)) => Arc::ptr_eq(a, b),
            (
                Self::Group {
                    first: a,
                    count,
                    failed,
                    running,
                },
                Self::Group {
                    first: b,
                    count: n,
                    failed: f,
                    running: r,
                },
            ) => Arc::ptr_eq(a, b) && (count, failed, running) == (n, f, r),
            _ => false,
        }
    }

    pub(super) fn message(&self) -> Option<&Arc<Message>> {
        match self {
            Self::Message(m) => Some(m),
            _ => None,
        }
    }
}

// Work back from each prompt/steer boundary. A host can mark a reply final
// even when more work follows it before the next prompt.
fn replies(messages: &[Arc<Message>], active: Option<&str>) -> Vec<bool> {
    let mut keep = vec![true; messages.len()];
    let mut after_prompt = false;
    let mut newer_reply = false;
    let mut run = None;
    for (i, message) in messages.iter().enumerate().rev() {
        if message.role == "user" {
            after_prompt = true;
            // Only an explicit final answer survives an interrupted response.
            newer_reply = message.item.steer;
            continue;
        }
        if message.role != "assistant" {
            continue;
        }
        if message.item.phase == MessagePhase::Async {
            keep[i] = false;
            continue;
        }
        let id = message.run_id.as_deref();
        if run.is_some() && id.is_some() && id != run {
            newer_reply = false;
        }
        run = id;
        let ended = after_prompt || active.is_none() || (id.is_some() && active != id);
        let content = !message.text.trim().is_empty() || !message.attachments.is_empty();
        keep[i] = content
            && message.complete()
            && match message.item.phase {
                MessagePhase::Final => ended || newer_reply,
                MessagePhase::Unspecified => ended && !newer_reply,
                MessagePhase::Async | MessagePhase::Interim | MessagePhase::Unfinished => false,
            };
        newer_reply |= content;
    }
    keep
}

pub(super) fn timeline(
    thread: &Thread,
    active: Option<&str>,
    calls: ToolCalls,
    groups: &HashSet<(String, String)>,
) -> Vec<Entry> {
    let keep = (calls == ToolCalls::Zen).then(|| replies(&thread.messages, active));
    let mut rows = Vec::with_capacity(thread.messages.len() + thread.activity.len());
    let mut work = &thread.activity[..];
    for (index, message) in thread.messages.iter().enumerate() {
        if keep.as_ref().is_some_and(|keep| !keep[index]) {
            continue;
        }
        let before = work
            .iter()
            .take_while(|item| match (item.ordinal, message.item.ordinal) {
                (Some(a), Some(b)) => a < b,
                _ => message.role != "user" && item.run_id == message.run_id,
            })
            .count();
        add_work(&mut rows, &work[..before], calls, groups);
        work = &work[before..];
        rows.push(Entry::Message(message.clone()));
    }
    add_work(&mut rows, work, calls, groups);
    rows
}

fn add_work(
    rows: &mut Vec<Entry>,
    items: &[Arc<Activity>],
    calls: ToolCalls,
    groups: &HashSet<(String, String)>,
) {
    for group in items.chunk_by(|a, b| {
        a.is_tool() && b.is_tool() && a.thread_id == b.thread_id && a.run_id == b.run_id
    }) {
        if !group[0].is_tool() {
            let item = group[0].clone();
            rows.push(if item.failed() {
                Entry::Error(item)
            } else {
                Entry::Work(item)
            });
            continue;
        }
        if calls.hidden() {
            rows.extend(
                group
                    .iter()
                    .filter(|item| item.failed())
                    .cloned()
                    .map(Entry::Error),
            );
            continue;
        }
        let before = rows.len();
        let mut failed = 0;
        let mut running = 0;
        for item in group {
            if calls == ToolCalls::HideSuccessful && item.status == "completed" && !item.failed() {
                continue;
            }
            failed += usize::from(item.failed());
            running += usize::from(matches!(
                item.status.as_str(),
                "running" | "pending" | "waiting"
            ));
            rows.push(Entry::Work(item.clone()));
        }
        let count = rows.len() - before;
        if count > 1
            && let Entry::Work(first) = &rows[before]
        {
            let first = first.clone();
            if !groups.contains(&first.key()) {
                rows.truncate(before);
            }
            rows.insert(
                before,
                Entry::Group {
                    first,
                    count,
                    failed,
                    running,
                },
            );
        }
    }
}

impl ConnectedTranscript {
    pub(super) fn activity_row(
        &self,
        index: usize,
        entry: &Entry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let body = div()
            .max_w(ui::pt(super::super::COLUMN))
            .w_full()
            .text_size(ui::pt(13.))
            .text_color(ui::MUTED)
            .flex()
            .flex_col()
            .gap(px(5.));
        let body = match entry {
            Entry::Message(_) => return Empty.into_any_element(),
            Entry::Error(item) => {
                let text = if item.is_tool() {
                    format!("Tool failed · {}", line(&item.label))
                } else if item.detail.is_empty() {
                    item.label.clone()
                } else {
                    item.detail.clone()
                };
                body.debug_selector(|| "connected-error".into())
                    .text_color(ui::DANGER)
                    .child(visible(&text).into_owned())
            }
            Entry::Group {
                first,
                count,
                failed,
                running,
            } => {
                let mut label = format!("{count} steps");
                if *running != 0 {
                    label.push_str(&format!(" · {running} running"));
                }
                if *failed != 0 {
                    label.push_str(&format!(" · {failed} failed"));
                }
                let open = self.groups.contains(&first.key());
                let action = if open { "Collapse" } else { "Expand" };
                let button = ui::button(("connected-group", index), format!("{action} {label}"))
                    .small()
                    .quiet()
                    .selected(open)
                    .acts_on(first.key())
                    .on_click(cx.listener(|this, id: &(String, String), _, cx| {
                        if !this.groups.remove(id) {
                            this.groups.insert(id.clone());
                        }
                        cx.emit(());
                    }));
                body.child(
                    div().flex().child(
                        div()
                            .debug_selector(|| "connected-steps".into())
                            .child(button),
                    ),
                )
            }
            Entry::Work(item) => {
                let open = self.expanded.contains(&item.key());
                let verb = match (open, item.kind) {
                    (true, _) => "Collapse",
                    (_, ActivityKind::FileChange) if !item.detail.is_empty() => "Open diff",
                    _ => "Inspect",
                };
                let label = line(&item.label);
                let status = line(&item.status);
                let button = ui::button(("connected-disclosure", index), verb)
                    .name(format!("{verb} {label} · {status}"))
                    .small()
                    .quiet()
                    .selected(open)
                    .acts_on(item.key())
                    .on_click(cx.listener(move |this, id: &(String, String), _, cx| {
                        if !this.expanded.remove(id) {
                            this.expanded.insert(id.clone());
                        }
                        this.list.remeasure_items(index..index + 1);
                        cx.notify();
                    }));
                body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .debug_selector(|| "connected-call".into())
                                .child(button),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(label))
                        .child(
                            div()
                                .when(item.failed(), |s| s.text_color(ui::DANGER))
                                .child(status),
                        ),
                )
                .when(open, |body| {
                    let item = item.clone();
                    let scroll = readable::scroll_handle(
                        format!("connected-output-{}", item.id).into(),
                        window,
                        cx,
                    );
                    if item.status == "running" && !readable::more_below(&scroll) {
                        scroll.scroll_to_bottom();
                    }
                    let text = if item.kind == ActivityKind::Tool {
                        super::super::printed(item.details())
                    } else {
                        visible(item.details())
                    };
                    let output = div()
                        .debug_selector(|| "connected-output".into())
                        .font_family(ui::code(cx))
                        .max_h(px(240.))
                        .id(("connected-output", index))
                        .overflow_y_scroll()
                        .track_scroll(&scroll)
                        .rounded(px(7.))
                        .p(px(10.))
                        .bg(ui::RAISED)
                        .child(text.into_owned());
                    body.child(output).child(
                        div().flex().child(
                            ui::button(("connected-copy-output", index), "Copy details")
                                .small()
                                .quiet()
                                .acts_on(item.key())
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        item.details().to_owned(),
                                    ));
                                }),
                        ),
                    )
                })
            }
        };
        div()
            .w_full()
            .flex()
            .justify_center()
            .px(px(28.))
            .py(px(3.))
            .child(body)
            .into_any_element()
    }
}
