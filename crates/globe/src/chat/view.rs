use super::{Chat, Page, scratch::OpenAccounts};
use crate::{
    history::Source,
    live::{Live, Update},
    press::Fixed,
    text_size,
    ui::{self, Tip, button},
};
use globe_engine::thread::Thread;
use gpui::{prelude::*, *};
use gpui_component::input::Textarea;

/// Where a file can be dropped, all of which leads to the composer.
const CHAT: &str = "chat";

impl Chat {
    fn welcome(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let heading = div()
            // Right above the composer if it fits, and otherwise its start shows first.
            .mt_auto()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(px(10.))
            .pb(px(8.))
            .child(
                div()
                    .text_size(ui::pt(28.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("What are we working on?"),
            );
        let scratch = self.in_scratch(cx);
        let folder = SharedString::from(ui::path(&self.working_directory()));
        let notes = self.folder_notes(scratch).into_iter();
        let text = heading.children(notes.map(|note| note.tooltip(Tip::view(folder.clone()))));
        div()
            .id("welcome-text")
            .flex_grow(1.)
            .flex_shrink(1.)
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .child(text.when(scratch, |column| column.child(self.open_project_button(cx))))
    }

    /// The room under the composer of an empty thread, which puts it and the heading in
    /// the middle. It doesn't follow what is typed, so the text stays where it is while the
    /// composer grows upwards.
    fn below(window: &Window, cx: &App) -> Div {
        let shown = window.viewport_size().height - ui::HEADER;
        let group = ui::pt(250.).to_pixels(window.rem_size()) * text_size::scale(cx);
        div()
            .debug_selector(|| "below-composer".into())
            .h(((shown - group) * 0.45).max(px(0.)))
            // Everything else needs its place first.
            .flex_shrink(1000.)
    }

    fn composer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let draft = self.draft(window, cx);
        let focus = draft.focus_handle(cx);
        let root = div()
            .debug_selector(|| "composer".into())
            .key_context("Conversation")
            // PressEnter submits the draft. Consume the keystroke too, or
            // GPUI inserts a newline. An open request has its own choice keys.
            .when(
                self.thread.request_id().is_none()
                    || !self.run_models.is_empty()
                    || self.goal_draft(cx),
                |composer| {
                    composer.on_action(|key: &gpui_component::input::Enter, _, cx| {
                        if key.shift || key.secondary {
                            cx.propagate();
                        } else {
                            cx.stop_propagation();
                        }
                    })
                },
            )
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
        let root = self.with_goals(root, window, cx);
        let root = self.with_recall(root, cx);
        let root = self.with_comparison_keys(root, cx);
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
            .children(self.runs_summary(cx))
            .child(self.composer_row(cx))
    }
}

impl Render for Chat {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.forget_card();
        self.draft(window, cx);
        let page = self.page(window, cx);
        page.relative()
            .when(
                self.tools.active.is_some() && matches!(self.page, Page::Chat),
                |page| page.key_context("RightPanelOpen"),
            )
            .on_action(cx.listener(Self::panel_action))
            .child(self.measure(cx))
    }
}

impl Chat {
    fn page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        match &self.page {
            Page::TurnMap(map) => return map.view(self.narrow, cx),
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
        if let Some(tool) = self.tool_view(cx) {
            let pane = div()
                .size_full()
                .flex()
                .flex_col()
                .child(self.tool_bar(cx))
                .child(tool);
            if !self.beside() {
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
        let board = self.on_board();
        let empty = self.unsent();
        let live = self.live(window, cx);
        if !empty
            && self.thread.opened_here()
            && (self.needs_sync || live.read(cx).visibility_changed(cx))
        {
            let (model, session, sources) = self.thread.read(|thread| {
                let record = thread.record();
                let model = thread.active_choice().clone();
                (model, record.session.clone(), record.sources.clone())
            });
            let next = Source {
                model,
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
        let inset = if window.viewport_size().width < px(900.) {
            px(14.)
        } else {
            px(30.)
        };
        // The transcript runs to the edge of the pane, where its map is.
        let mut body = div()
            .flex()
            .flex_col()
            .when(empty, |body| body.flex_1().min_h_0())
            .w_full()
            // The edges of the composer are those of a reply.
            .max_w(ui::pt(crate::live::COLUMN + 60.))
            .px(inset)
            .pb(inset)
            .gap(px(10.));
        let outgoing = self.outgoing_view();
        let sending = outgoing.is_some();
        if empty {
            // Where the transcript is about to show it.
            body = body.child(match outgoing {
                Some(outgoing) => {
                    let outgoing = outgoing.flex_1().min_h_0().overflow_hidden();
                    outgoing.pt(px(26.)).into_any_element()
                }
                None if board => div().flex_1().into_any_element(),
                None => self.welcome(cx).into_any_element(),
            });
        } else {
            body = body.children(outgoing);
        }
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
        if !board && self.thread.settled() && !self.thread.busy() {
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
        if !empty && !sending && window.viewport_size().height >= px(580.) {
            body = body.children(self.turn_summary(cx));
        }
        if !empty && self.thread.opened_here() {
            body = body.children(self.visuals_bar(cx));
        }
        body = body
            .children(self.background_bar(cx))
            .children(self.bring_bar(window, cx))
            .children(self.instructions_bar(cx))
            .children(self.begun_bar(cx));
        body = if board {
            body.child(self.board_row(cx))
        } else {
            body.children(self.handoff_bar(cx))
                .children(self.again_bar(cx))
                .children(self.turn_map_button(cx))
                .child(self.composer(window, cx))
        };
        let (place, marks) = (self.checkout_line(cx), self.usage_marks(cx));
        if place.is_some() || marks.is_some() {
            // As wide as a branch needs to be told apart, or a line of its own.
            let place = place.unwrap_or_else(div);
            let place = place.min_w_0().flex_grow(1.).flex_shrink(1.);
            let place = place.flex_basis(ui::pt(260.));
            body = body.child(
                div()
                    .flex()
                    .flex_wrap()
                    .flex_shrink_0()
                    .items_center()
                    .gap_x(px(12.))
                    .gap_y(px(4.))
                    .child(place)
                    .children(marks),
            );
        }
        if empty && !sending && !board {
            body = body.child(Self::below(window, cx));
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .relative()
            .group(CHAT)
            .when(!board, |view| {
                view.on_key_down(cx.listener(Self::type_from_anywhere))
                    .on_drag_move(super::attach::feel)
                    .on_drop(cx.listener(|this, dropped: &ExternalPaths, window, cx| {
                        this.attach(dropped.paths(), window, cx);
                    }))
            })
            .child(self.header(show_tools, window, cx))
            .children(self.side_chat_bar(cx))
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .child(ui::reading(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .items_center()
                            .gap(px(10.))
                            .flex_1()
                            .min_h_0()
                            .when(!empty, |el| {
                                el.child(div().w_full().flex_1().min_h_0().child(live))
                            })
                            .child(body),
                    ))
                    .when(show_tools && self.details_visible(), |row| {
                        row.child(self.details_card(cx))
                    }),
            )
    }
}
