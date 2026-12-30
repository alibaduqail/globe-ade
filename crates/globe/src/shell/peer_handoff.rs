use super::Shell;
use crate::ui::{self, button, pt};
use globe_core::{
    portable::ThreadCopy,
    readable::visible,
    runtime::{InteractionMode, Permissions, repositories::actions::HandoffSetup},
};
use globe_engine::engine::{
    cli::{BackgroundSetup, SetupReview, devices::Owner},
    space_id,
};
use gpui::{prelude::*, *};
use gpui_component::FocusTrapElement as _;
use serde_json::Value;
use std::{
    cell::Cell,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

#[cfg(test)]
mod tests;

const TIMEOUT: Duration = Duration::from_secs(300);
const EXPIRED: &str = "The handoff expired or the requesting chat changed.";
const NOTICE: &str = "Your agent wants to copy this text once. Check for private details. The original and all files stay here. The new thread uses manual approvals and stays idle until someone sends a message. This request expires after 5 minutes.";
const PATCH_NOTICE: &str = "The destination server will receive the conversation and an unsent draft containing your code changes. Check the messages and diff for private details. No files will change and no agent will start. The new thread uses manual approvals. This request expires after 5 minutes.";
const PATCH_LABEL: &str = "Unsent draft with code patch";
const READ_MORE: &str = "Scroll to the end to review all the text.";
const SETUP: &str = "Globe uses your account and saved project variables. Blocking commands run in order. A failure stops setup and keeps the worktree. Background jobs can start after blocking commands succeed. View or stop them in Run. This request expires after 5 minutes.";

const PICK: &str = "Choose a server to check its receiving grant. A new link also needs your approval. No conversation is sent until you review the exact copy.";

pub(super) enum Request {
    Setup(Box<SetupReview>),
    Destination {
        project: String,
        choices: Vec<String>,
    },
    Copy {
        project: String,
        source_thread: String,
        destination: String,
        title: String,
        copy: ThreadCopy,
        continuation_prompt: Option<String>,
        has_patch: bool,
    },
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Decision {
    Cancel,
    Pick(usize),
    Approve,
}

enum Kind {
    Destination,
    Copy(&'static str),
    Patch(SharedString),
    Setup(Box<SetupReview>),
}

pub(super) struct Review {
    id: String,
    owner: Owner,
    rows: Vec<(&'static str, SharedString)>,
    kind: Kind,
    scroll: ScrollHandle,
    read: Rc<Cell<bool>>,
    focus: FocusHandle,
    previous: Option<FocusHandle>,
    started: Instant,
    _timeout: Task<()>,
    reply: Box<dyn FnOnce(Result<Value, String>)>,
}

pub(super) struct ApprovedSetup {
    owner: Owner,
    request: BackgroundSetup,
    approved: Instant,
    dispatch: Option<String>,
}

impl Shell {
    pub(super) fn cancel_setup(&mut self, id: &str) {
        self.approved_setup
            .take_if(|s| s.dispatch.as_deref() == Some(id));
    }

    pub(super) fn queue_setup(
        &mut self,
        id: String,
        thread: String,
        request: BackgroundSetup,
        folder: (u64, u64),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = cx.background_executor().now();
        let Some(approved) = self.approved_setup.as_mut().filter(|s| {
            s.owner.thread == thread
                && s.request == request
                && s.dispatch.is_none()
                && now - s.approved < Duration::from_secs(15 * 60)
        }) else {
            self.engine.answer_desktop_tool(id, Err(EXPIRED.into()));
            return;
        };
        approved.dispatch = Some(id.clone());
        let Some((store, target)) = self
            .engine
            .thread(&thread)
            .and_then(|handle| handle.read(|t| Some((t.action_store()?, t.target()?))))
        else {
            self.cancel_setup(&id);
            self.engine.answer_desktop_tool(id, Err(EXPIRED.into()));
            return;
        };
        if target.tree.branch != request.branch
            || target.tree.start != request.start
            || space_id(&target.project) != approved.owner.project
        {
            self.cancel_setup(&id);
            self.engine.answer_desktop_tool(id, Err(EXPIRED.into()));
            return;
        }
        let project = target.project.clone();
        let mut checkout = target.clone();
        let job = cx.background_spawn(async move {
            let relative = checkout.root.strip_prefix(&store).map_err(|_| EXPIRED)?;
            checkout.root = store.canonicalize().map_err(|_| EXPIRED)?.join(relative);
            if checkout.root != request.root {
                return Err(EXPIRED.into());
            }
            let plan = HandoffSetup::read(&store, &project)?;
            if plan.stamp() != request.stamp
                || plan.background().count() != request.count
                || plan.pin_checkout(&checkout)? != folder
            {
                return Err(EXPIRED.into());
            }
            Ok::<_, String>(plan)
        });
        cx.spawn_in(window, async move |this, cx| {
            let plan = job.await;
            let _ = this.update_in(cx, |shell, window, cx| {
                let result = (|| {
                    let approved = shell
                        .approved_setup
                        .take_if(|s| s.dispatch.as_deref() == Some(&id))
                        .ok_or(EXPIRED)?;
                    let plan = plan?;
                    if cx.background_executor().now() - now >= Duration::from_secs(25)
                        || !shell.mcp_chat_in_front(&approved.owner.project, &thread, window, cx)
                        || !shell.engine.thread(&thread).is_some_and(|handle| {
                            handle.read(|t| {
                                t.open()
                                    && !t.settled()
                                    && t.preparing().is_some()
                                    && t.agent().is_none()
                                    && t.record().turn_count() == approved.owner.turn
                                    && t.target().as_ref() == Some(&target)
                                    && t.record().permissions == Permissions::Bypass
                                    && t.record().interaction == InteractionMode::Default
                            })
                        })
                    {
                        return Err(EXPIRED.to_owned());
                    }
                    let chat = shell.chat_in_front(window, cx).ok_or(EXPIRED)?;
                    chat.update(cx, |chat, cx| {
                        chat.queue_handoff_setup(&target, Arc::new(plan), cx)
                    })
                    .map(Value::from)
                })();
                shell.engine.answer_desktop_tool(id, result);
            });
        })
        .detach();
    }

    fn handoff_owner(
        &self,
        project: &str,
        thread: &str,
        window: &Window,
        cx: &App,
    ) -> Option<Owner> {
        if !self.mcp_chat_in_front(project, thread, window, cx)
            || self.reviewing_prompt_link()
            || self.importing.is_some()
            || self.new_project.is_some()
            || self.project_change.is_some()
            || self.secrets.has_request()
        {
            return None;
        }
        self.engine.thread(thread)?.read(|t| {
            let owner = Owner::current(t)?;
            (owner.project == project
                && !t.stopping()
                && t.record().permissions == Permissions::Bypass
                && t.record().interaction == InteractionMode::Default)
                .then_some(owner)
        })
    }

    pub(super) fn review_handoff(
        &mut self,
        id: String,
        thread: String,
        request: Request,
        window: &mut Window,
        cx: &mut Context<Self>,
        reply: impl FnOnce(Result<Value, String>) + 'static,
    ) {
        let project = match &request {
            Request::Destination { project, .. } | Request::Copy { project, .. } => project.clone(),
            Request::Setup(review) => space_id(&review.project),
        };
        let Some(owner) = self
            .handoff_owner(&project, &thread, window, cx)
            .filter(|_| self.forge_prompt.is_none())
        else {
            return reply(Err(
                "Bring the requesting chat to the front and finish any open review.".into(),
            ));
        };
        let (rows, kind) = match request {
            Request::Setup(review) => {
                let mut rows = vec![
                    (
                        "Project",
                        SharedString::from(review.project.display().to_string()),
                    ),
                    ("New worktree", review.details.clone().into()),
                ];
                let blocking = review
                    .actions
                    .len()
                    .saturating_sub(review.background.as_ref().map_or(0, |b| b.count));
                for (i, (name, command)) in review.actions.iter().enumerate() {
                    rows.push((
                        if i < blocking {
                            "Blocking"
                        } else {
                            "Background"
                        },
                        format!("{}. {name}", i + 1).into(),
                    ));
                    rows.push(("Command", command.clone().into()));
                }
                (rows, Kind::Setup(review))
            }
            Request::Destination { choices, .. } => {
                let rows = choices
                    .into_iter()
                    .map(|choice| ("Server", visible(&choice).into_owned().into()))
                    .collect();
                (rows, Kind::Destination)
            }
            Request::Copy {
                source_thread,
                destination,
                title,
                copy,
                continuation_prompt,
                has_patch,
                ..
            } => {
                let project = &self.spaces[self.active].project;
                let summary = self.focused_chat(window, cx).read(cx).summary();
                let source = format!(
                    "{} · {}\n{}\n{} · {}",
                    summary.model.provider.name(),
                    visible(&summary.title).replace(['\n', '\t'], " "),
                    visible(&thread),
                    visible(&project.name()).replace(['\n', '\t'], " "),
                    visible(&project.root.to_string_lossy()),
                );

                let child = source_thread != thread;
                let mut rows = if child {
                    vec![
                        ("Requesting chat and project", SharedString::from(source)),
                        (
                            "Source child thread",
                            visible(&source_thread).into_owned().into(),
                        ),
                    ]
                } else {
                    vec![("Source chat and project", SharedString::from(source))]
                };
                rows.extend([
                    (
                        "Destination server and project",
                        visible(&destination).into_owned().into(),
                    ),
                    ("New thread title", visible(&title).into_owned().into()),
                    (
                        "Conversation turns",
                        format!("{} included · {} omitted", copy.turns.len(), copy.omitted).into(),
                    ),
                ]);
                let prompt = if child { "Child prompt" } else { "You" };
                for turn in copy.turns {
                    for (role, text) in [(prompt, turn.user), ("Assistant", turn.assistant)] {
                        rows.push((role, visible(&text).into_owned().into()));
                    }
                }
                let kind = if has_patch {
                    let Some(draft) = continuation_prompt.filter(|draft| {
                        !draft.trim().is_empty() && visible(draft) == draft.as_str()
                    }) else {
                        return reply(Err(EXPIRED.into()));
                    };
                    Kind::Patch(draft.into())
                } else if let Some(draft) = continuation_prompt {
                    rows.push((
                        "Unsent draft on the destination desktop",
                        visible(&draft).into_owned().into(),
                    ));
                    Kind::Copy("Copy with draft")
                } else {
                    Kind::Copy("Copy once")
                };
                (rows, kind)
            }
        };
        let previous = window.focused(cx);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.forge_prompt = Some(id.clone());
        self.peer_handoff = Some(Review {
            id: id.clone(),
            owner,
            rows,
            kind,
            scroll: ScrollHandle::new(),
            read: Rc::default(),
            focus,
            previous,
            started: cx.background_executor().now(),
            _timeout: cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(TIMEOUT).await;
                let _ = this.update_in(cx, |s, w, cx| s.finish_handoff(&id, None, w, cx));
            }),
            reply: Box::new(reply),
        });
        cx.notify();
    }

    pub(super) fn clear_handoff(&mut self) {
        if let Some(review) = self.peer_handoff.take() {
            let _ = self.forge_prompt.take_if(|prompt| *prompt == review.id);
            (review.reply)(Err(EXPIRED.into()));
        }
    }

    pub(super) fn finish_handoff(
        &mut self,
        id: &str,
        choice: Option<Decision>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = cx.background_executor().now();
        let Some(review) = self.peer_handoff.take_if(|r| {
            r.id == id
                && match choice {
                    Some(Decision::Approve) => {
                        !matches!(r.kind, Kind::Destination)
                            && r.read.get()
                            && now - r.started >= Duration::from_millis(500)
                    }
                    Some(Decision::Pick(index)) => {
                        matches!(r.kind, Kind::Destination)
                            && index < r.rows.len()
                            && now - r.started >= Duration::from_millis(500)
                    }
                    _ => true,
                }
        }) else {
            return;
        };
        let owned = self
            .forge_prompt
            .take_if(|prompt| prompt.as_str() == id)
            .is_some();
        let focused = review.focus.is_focused(window) || review.focus.contains_focused(window, cx);
        let owner = &review.owner;
        let current = self
            .handoff_owner(&owner.project, &owner.thread, window, cx)
            .as_ref()
            == Some(owner);
        let answer = match choice {
            Some(Decision::Cancel) => Ok(Value::Bool(false)),
            Some(choice) if owned && focused && current && now - review.started < TIMEOUT => {
                match (choice, review.kind) {
                    (Decision::Pick(index), Kind::Destination) => Ok(Value::from(index)),
                    (Decision::Approve, Kind::Copy(_) | Kind::Patch(_)) => Ok(Value::Bool(true)),
                    (Decision::Approve, Kind::Setup(setup)) => {
                        self.approved_setup =
                            setup.background.clone().map(|request| ApprovedSetup {
                                owner: owner.clone(),
                                request,
                                approved: now,
                                dispatch: None,
                            });
                        serde_json::to_value(setup).map_err(|e| e.to_string())
                    }
                    _ => Err(EXPIRED.into()),
                }
            }
            _ => Err(EXPIRED.into()),
        };
        if focused && self.question.is_none() {
            if current && let Some(previous) = review.previous {
                window.focus(&previous, cx);
            } else {
                self.focus_page(window, cx);
            }
        }
        (review.reply)(answer);
        cx.notify();
    }

    pub(super) fn handoff_view(&self, root: Div, cx: &Context<Self>) -> Div {
        let Some(review) = self
            .peer_handoff
            .as_ref()
            .filter(|_| self.question.is_none())
        else {
            return root;
        };
        let (title, notice, approve_label) = match &review.kind {
            Kind::Destination => ("Choose a destination", PICK, None),
            Kind::Copy(label) => (
                "Copy this conversation to another server?",
                NOTICE,
                Some(*label),
            ),
            Kind::Patch(_) => (
                "Send this conversation and code patch?",
                PATCH_NOTICE,
                Some("Send code and chat"),
            ),
            Kind::Setup(_) => (
                "Move this chat and run worktree setup?",
                SETUP,
                Some("Run setup once"),
            ),
        };
        let picking = approve_label.is_none();
        let id = review.id.clone();
        let scroll = review.scroll.clone();
        let read = review.read.clone();
        let patch = match &review.kind {
            Kind::Patch(draft) => Some(
                ui::said("handoff-patch", Role::Label, PATCH_LABEL)
                    .aria_value(draft.clone())
                    .w_full()
                    .pb(px(12.))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(PATCH_LABEL))
                    .child(
                        div()
                            .debug_selector(|| "handoff-patch".into())
                            .bg(ui::SUNKEN)
                            .rounded(px(8.))
                            .p(px(10.))
                            .font_family(ui::code(cx))
                            .child(draft.clone()),
                    ),
            ),
            _ => None,
        };
        let body = div()
            .id("handoff-text")
            .debug_selector(|| "handoff-text".into())
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&scroll)
            .whitespace_normal()
            .child(div().pb(px(14.)).child(notice))
            .children(
                review
                    .rows
                    .iter()
                    .enumerate()
                    .map(|(index, (label, text))| {
                        div()
                            .id(("handoff-row", index))
                            .role(Role::Label)
                            .aria_label(*label)
                            .aria_value(text.clone())
                            .w_full()
                            .pb(px(12.))
                            .child(
                                div()
                                    .text_color(ui::MUTED)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(*label),
                            )
                            .child(
                                div()
                                    .when(*label == "Command", |value| {
                                        value.font_family(ui::code(cx))
                                    })
                                    .child(text.clone()),
                            )
                            .when(picking, |row| {
                                row.child(
                                    button(
                                        SharedString::from(format!("handoff-server-{index}")),
                                        "Choose server",
                                    )
                                    .name(format!("Choose {text}"))
                                    .acts_on((id.clone(), text.clone()))
                                    .on_click(cx.listener(
                                        move |s, (id, _): &(String, SharedString), w, cx| {
                                            s.finish_handoff(id, Some(Decision::Pick(index)), w, cx)
                                        },
                                    )),
                                )
                            })
                    }),
            )
            .children(patch)
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        if window.content_mask().bounds.contains(&bounds.origin)
                            && !read.replace(true)
                        {
                            window.request_animation_frame();
                        }
                    },
                )
                .w_full()
                .h(px(1.)),
            );
        let actions = div()
            .flex()
            .flex_wrap()
            .flex_shrink_0()
            .items_center()
            .justify_end()
            .gap(px(8.))
            .when(!picking && !review.read.get(), |row| {
                row.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(ui::MUTED)
                        .text_size(pt(13.))
                        .child(READ_MORE),
                )
            })
            .child(
                button("handoff-cancel", "Cancel")
                    .acts_on(id.clone())
                    .on_click(cx.listener(|s, id: &String, w, cx| {
                        s.finish_handoff(id, Some(Decision::Cancel), w, cx)
                    })),
            )
            .when_some(approve_label, |row, label| {
                row.child(
                    button("handoff-approve", label)
                        .main()
                        .when(!review.read.get(), |b| b.off(READ_MORE))
                        .acts_on(id.clone())
                        .on_click(cx.listener(|s, id: &String, w, cx| {
                            s.finish_handoff(id, Some(Decision::Approve), w, cx)
                        })),
                )
            });
        let card = ui::said("handoff", Role::AlertDialog, title)
            .aria_description(notice)
            .track_focus(&review.focus)
            .capture_key_down(cx.listener(move |s, event: &KeyDownEvent, w, cx| {
                let page = scroll.bounds().size.height * 0.9;
                let by = match event.keystroke.key.as_str() {
                    "escape" => {
                        s.finish_handoff(&id, Some(Decision::Cancel), w, cx);
                        px(0.)
                    }
                    "up" => -px(20.),
                    "down" => px(20.),
                    "pageup" => -page,
                    "pagedown" => page,
                    "home" => -scroll.max_offset().y,
                    "end" => scroll.max_offset().y,
                    "enter" | "space" if event.is_held => px(0.),
                    _ => return,
                };
                ui::page(&scroll, by);
                w.prevent_default();
                cx.stop_propagation();
                cx.notify();
            }))
            .w(px(620.))
            .max_w(relative(0.94))
            .max_h(relative(0.9))
            .flex()
            .flex_col()
            .gap(px(12.))
            .rounded(px(16.))
            .border_1()
            .border_color(ui::BORDER)
            .shadow_lg()
            .bg(ui::RAISED)
            .text_color(ui::TEXT)
            .text_size(pt(14.))
            .line_height(pt(20.))
            .p(px(20.))
            .child(
                div()
                    .flex_shrink_0()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(pt(18.))
                    .child(title),
            )
            .child(body)
            .child(actions)
            .focus_trap(format!("handoff-keys-{}", review.id), &review.focus);
        div().size_full().relative().child(root).child(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .bg(rgba(0x050509a8))
                .flex()
                .items_center()
                .justify_center()
                .child(ui::reading(card)),
        )
    }
}
