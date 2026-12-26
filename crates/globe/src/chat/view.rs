use super::{Chat, Page, scratch::OpenAccounts};
use crate::{
    history::Source,
    live::{Live, Update},
    press::Fixed,
    ui::{self, button},
};
use globe_engine::thread::Thread;
use gpui::{prelude::*, *};
use gpui_component::input::Textarea;

/// Where a file can be dropped, all of which leads to the composer.
const CHAT: &str = "chat";

impl Chat {
    fn welcome(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let heading = div()
            // In the middle if it fits, and otherwise its start shows first.
            .my_auto()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(px(10.))
            .child(
                div()
                    .text_color(ui::MUTED)
                    .text_size(ui::pt(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(self.thread.choice().provider.name()),
            )
            .child(
                div()
                    .text_size(ui::pt(28.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("What are we working on?"),
            );
        let detail = || div().text_size(px(13.)).text_color(rgb(0xaaa7b7));
        if let Some((space, computer)) = self.place(cx) {
            let text = format!("The agent works on {computer}, in {space}.");
            return heading.id("welcome-text").child(detail().child(text));
        }
        let scratch = self.in_scratch(cx);
        let text = heading.children(self.folder_notes(scratch)).map(|column| {
            if scratch {
                return column.child(self.open_project_button(cx));
            }
            column.child(
                div()
                    .truncate()
                    .text_ellipsis_start()
                    .text_size(ui::pt(12.))
                    .text_color(ui::MUTED)
                    .child(ui::path(&self.working_directory())),
            )
        });
        div()
            .id("welcome-text")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .child(text)
    }

    fn composer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let draft = self.draft(window, cx);
        let focus = draft.focus_handle(cx);
        let root = div()
            .debug_selector(|| "composer".into())
            .key_context("Conversation")
            .group_drag_over::<ExternalPaths>(CHAT, |s| s.border_color(ui::ACCENT))
            // All of the box is the place to write. The buttons in it keep their
            // presses, and the pane around it would take the focus.
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                focus.focus(window, cx);
                window.prevent_default();
            })
            .flex()
            .flex_col()
            .flex_shrink_0()
            .border_1()
            .border_color(ui::BORDER)
            .rounded(px(16.))
            .bg(ui::RAISED)
            .px(px(14.))
            .py(px(12.))
            .gap(px(9.))
            .children(self.queue_bar(cx))
            .children(self.pictures_bar(cx));
        let root = self.with_recall(root, cx);
        let chat = cx.entity().downgrade();
        Self::choice_keys(self.with_mentions(root, window, cx), cx)
            .child(
                Textarea::new(&draft)
                    .appearance(false)
                    .bordered(false)
                    .aria_label("Message agent")
                    .on_paste(move |item, window, cx| {
                        chat.update(cx, |chat, cx| chat.paste(item, window, cx))
                            .unwrap_or_default()
                    })
                    .w_full()
                    .text_size(ui::pt(15.)),
            )
            .child(self.composer_row(cx))
    }
}

impl Render for Chat {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.forget_card();
        self.draft(window, cx);
        match &self.page {
            Page::Review(view) => return div().size_full().child(view.clone()),
            Page::Setup(form) => return self.setup_view(form, cx),
            Page::Loading(focus) => {
                return div()
                    .track_focus(focus)
                    .size_full()
                    .flex()
                    .justify_center()
                    .items_center()
                    .text_color(ui::MUTED)
                    .gap(px(16.))
                    .child("Reading branches…")
                    .child(
                        button("git-cancel-setup", "Cancel")
                            .acts_on(Fixed)
                            .on_click(cx.listener(|this, _, w, cx| this.back_to_chat(w, cx))),
                    );
            }
            Page::Chat => {}
        }
        if let Some(tool) = self.tool_view() {
            let pane = div()
                .size_full()
                .flex()
                .flex_col()
                .child(self.tool_bar(cx))
                .child(tool);
            if !self.tools.docked {
                return pane;
            }
            let chat = self.conversation(window, cx, false);
            return crate::split::pair("chat-tool-split", chat, pane);
        }
        self.conversation(window, cx, true)
    }
}

impl Chat {
    /// Brings the end of the transcript into view. Only for what the user sends now: a queued
    /// message shows above the composer, so queueing it or sending it later leaves them reading.
    pub(super) fn show_end(&self, cx: &mut Context<Self>) {
        if let Some(shown) = &self.shown {
            shown.live.update(cx, Live::follow);
        }
    }

    fn conversation(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        show_tools: bool,
    ) -> Div {
        let empty = self.unsent();
        if self.needs_sync && !empty && self.thread.opened_here() {
            let live = self.live(window, cx);
            let (model, session, sources) = self.thread.read(|thread| {
                let record = thread.record();
                let model = thread.active_choice().clone();
                (model, record.session.clone(), record.sources.clone())
            });
            let next = Source {
                // Another computer doesn't say which model wrote a reply.
                model: match self.computer {
                    Some(_) => crate::models::Model {
                        provider: model.provider,
                        ..Default::default()
                    },
                    None => model,
                },
                ..Source::default()
            };
            let folder = self.working_directory();
            let update = Update {
                session: &session,
                sources: &sources,
                next: Some(&next),
                folder: &folder,
                pictures: self.thread.read(Thread::pictures_folder),
                arrived: self.unshown.take(),
            };
            live.update(cx, |live, cx| live.sync(update, cx));
            self.needs_sync = false;
        }
        if self.computer.is_some() {
            let more = self
                .thread
                .read(|thread| thread.earlier() && thread.current());
            self.live(window, cx)
                .update(cx, |live, cx| live.expect_earlier(more, cx));
        }
        let inset = if window.viewport_size().width < px(900.) {
            px(14.)
        } else {
            px(30.)
        };
        // The transcript runs to the edge of the pane, where its map is.
        let live = self.live(window, cx);
        let mut body = div()
            .flex()
            .flex_col()
            .when(empty, |body| body.flex_1().min_h_0())
            .w_full()
            .max_w(ui::pt(900.))
            .px(inset)
            .pb(inset)
            .gap(px(10.));
        let outgoing = self.outgoing_view();
        if empty {
            // Where the transcript is about to show it.
            body = body.child(match outgoing {
                Some(outgoing) => {
                    let outgoing = outgoing.flex_1().min_h_0().overflow_hidden();
                    outgoing.pt(px(26.)).into_any_element()
                }
                None => self
                    .reading(cx)
                    .map(IntoElement::into_any_element)
                    .unwrap_or_else(|| self.welcome(cx).into_any_element()),
            });
        } else {
            body = body.children(outgoing);
        }
        body = body.children(self.computer_line(cx));
        if let Some(error) = self.thread.error() {
            body = body.child(
                div()
                    .id("error")
                    .debug_selector(|| "thread-error".into())
                    .max_h(ui::pt(65.))
                    .overflow_y_scroll()
                    .text_size(ui::pt(13.))
                    .text_color(ui::DANGER)
                    .child(error),
            );
        }
        if self.thread.read(Thread::needs_accounts) {
            body = body.child(
                div().flex().child(
                    button("open-accounts", "Open Accounts")
                        .acts_on(Fixed)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(OpenAccounts))),
                ),
            );
        }
        if self.thread.read(Thread::folder_gone) {
            body = body.child(self.recreate_button(cx));
        }
        let unsaved = |thread: &Thread| thread.save_error().map(str::to_owned);
        if let Some(why) = self.thread.read(unsaved) {
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .text_size(ui::pt(13.))
                    .text_color(ui::DANGER)
                    .child(div().min_w_0().flex_1().child(why))
                    .child(
                        button("retry", "Retry")
                            .acts_on(Fixed)
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    ),
            );
        }
        if let Some(request) = self.request_panel(window, cx) {
            body = body.child(self.watch_card(request, window, cx));
        }
        body = body.children(self.allowed_bar(window, cx));
        if self.thread.settled() && !self.thread.busy() {
            body = body.child(
                div()
                    .debug_selector(|| "settled-note".into())
                    .text_center()
                    .text_color(ui::MUTED)
                    .text_size(ui::pt(13.))
                    .child(match empty {
                        true => "Settled · It reopens when you edit or send this text.",
                        false => "Settled · Your next message reopens this thread.",
                    }),
            );
        }
        body = body
            .children(self.background_bar(cx))
            .children(self.bring_bar(window, cx))
            .children(self.instructions_bar(cx))
            .children(self.begun_bar(cx))
            .children(self.handoff_bar(cx))
            .children(self.again_bar(cx))
            .child(self.composer(window, cx));
        let (place, marks) = (self.checkout_line(cx), self.usage_marks(cx));
        if place.is_some() || marks.is_some() {
            let place = place.unwrap_or_else(div).flex_1().min_w_0();
            body = body.child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(12.))
                    .child(place)
                    .children(marks),
            );
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .relative()
            .when(self.has_folder(), |chat| {
                chat.group(CHAT)
                    .on_drag_move(super::attach::feel)
                    .on_drop(cx.listener(|this, dropped: &ExternalPaths, window, cx| {
                        this.attach(dropped.paths(), window, cx);
                    }))
            })
            .child(self.header(show_tools, window, cx))
            .child(ui::reading(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.))
                    .flex_1()
                    .min_h_0()
                    .when(!empty, |el| {
                        el.child(div().w_full().flex_1().min_h_0().child(live))
                    })
                    .child(body),
            ))
    }
}
