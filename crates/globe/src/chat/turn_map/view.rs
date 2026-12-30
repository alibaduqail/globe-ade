use super::{Body, Chat, Page, Screen, TurnMap, Visit};
use crate::{
    press::Press,
    readable::{SIGN, Side},
    review::patch::Row,
    ui::{self, Tip, button},
};
use gpui::{prelude::*, *};
use gpui_component::{
    input::{Enter, Input, MoveDown, MoveUp},
    scroll::ScrollableElement,
};
use std::{ops::Range, path::PathBuf};

impl Chat {
    pub(in crate::chat) fn turn_map_button(&self, cx: &Context<Self>) -> Option<Div> {
        let reply = self.shown.as_ref()?.map_reply.as_ref()?;
        if self.bringing() || !self.can_open_tool(cx) {
            return None;
        }
        let turn = reply.read(cx).turn + 1;
        Some(
            div()
                .flex()
                .items_center()
                .min_w_0()
                .gap(px(8.))
                .child(
                    button("show-turn-map", "Show changes on map")
                        .small()
                        .max_w_full()
                        .min_h(ui::pt(25.))
                        .h_auto()
                        .whitespace_normal()
                        .text_center()
                        .name(format!("Show changes on map for reply {turn}"))
                        .acts_on(reply.entity_id())
                        .on_click(cx.listener(Self::show_turn_map)),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(ui::pt(12.))
                        .text_color(ui::MUTED)
                        .child(format!("Reply {turn}")),
                ),
        )
    }
}

impl TurnMap {
    pub(in crate::chat) fn view(&self, narrow: bool, cx: &Context<Chat>) -> Div {
        let visit = self.visit();
        let reply = self.reply.read(cx).turn + 1;
        let detail = matches!(self.screen, Screen::File { .. });
        let mut header = div()
            .flex()
            .flex_wrap()
            .items_center()
            .flex_shrink_0()
            .gap(px(8.))
            .px(px(12.))
            .py(px(8.))
            .border_b_1()
            .border_color(ui::BORDER)
            .child(
                button("turn-map-back", if detail { "‹ Map" } else { "‹ Chat" })
                    .small()
                    .acts_on(visit)
                    .on_click(cx.listener(|chat, visit, window, cx| {
                        if let Page::TurnMap(map) = &chat.page
                            && map.visit() == *visit
                        {
                            if matches!(map.screen, Screen::File { .. }) {
                                chat.escape_turn_map(window, cx);
                            } else {
                                chat.close_turn_map(window, cx);
                            }
                        }
                    })),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_size(ui::pt(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("Reply {reply}")),
            );
        let content = match &self.screen {
            Screen::Loading => message("turn-map-loading", "Comparing the saved files…"),
            Screen::Unavailable(why) => message(
                "turn-map-unavailable",
                &format!("Can’t show these changes. {why}"),
            )
            .text_color(ui::WARNING),
            Screen::Map => self.overview(narrow, cx),
            Screen::File {
                path,
                label,
                body,
                error,
            } => {
                header = header.child(
                    button("turn-map-current", "Open current file")
                        .small()
                        .name(format!("Open current file · {label}"))
                        .when(self.pending.is_some(), |button| {
                            button.off("Wait for the file to load")
                        })
                        .acts_on((visit, path.clone()))
                        .on_click(cx.listener(Chat::open_current_file)),
                );
                self.detail(label, body, error.as_deref(), cx)
            }
        };
        div()
            .debug_selector(|| "turn-map".into())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Chat::map_key))
            .size_full()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .text_color(ui::TEXT)
            .child(header)
            .child(ui::reading(content))
    }

    fn overview(&self, narrow: bool, cx: &Context<Chat>) -> Div {
        let total = self.files.len();
        let count = match (self.rows.len(), total, self.omitted) {
            (shown, total, omitted) if shown < total => {
                format!("{shown} of {total} shown · {omitted} omitted by map filters")
            }
            (0, 0, 0) => "No files changed".into(),
            (_, 1, 0) => "1 changed file".into(),
            (_, n, 0) => format!("{n} changed files"),
            (_, n, omitted) => format!("{n} shown · {omitted} omitted by map filters"),
        };
        let scope = "Changes between your message and this reply include other edits in this copy. Links show current files.";
        let info = ui::said("turn-map-scope", Role::Label, &format!("{count}. {scope}"))
            .debug_selector(|| "turn-map-scope".into())
            .flex_shrink_0()
            .max_h(relative(0.27))
            .overflow_y_scroll()
            .px(px(14.))
            .py(px(7.))
            .text_size(ui::pt(12.))
            .text_color(ui::MUTED)
            .child(div().text_color(ui::STRONG).child(count))
            .child(scope);
        let overview = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(info);
        if total == 0 {
            let note = if self.omitted == 0 {
                "The two saved snapshots match."
            } else {
                "No changed files pass the map filters."
            };
            return overview.child(message("turn-map-empty", note));
        }
        let graph = self.graph.clone();
        let globe = div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .on_scroll(move |event, _, cx| {
                let now = cx.background_executor().now();
                graph.update(cx, |graph, cx| graph.scroll(event, now, cx));
                cx.stop_propagation();
            })
            .child(self.graph.clone());
        overview.child(
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .overflow_hidden()
                .when(narrow, |div| div.flex_col())
                .child(globe)
                .child(
                    self.file_list(cx)
                        .when(narrow, |list| list.h(relative(0.42)).border_t_1())
                        .when(!narrow, |list| {
                            list.w(relative(0.38)).max_w(ui::pt(380.)).border_l_1()
                        }),
                ),
        )
    }

    fn file_list(&self, cx: &Context<Chat>) -> Div {
        let visit = self.visit();
        let filter = div()
            .debug_selector(|| "turn-map-filter".into())
            .capture_action(cx.listener(|chat, _: &MoveDown, _, cx| {
                if let Page::TurnMap(map) = &mut chat.page {
                    map.step(1, cx);
                }
            }))
            .capture_action(cx.listener(|chat, _: &MoveUp, _, cx| {
                if let Page::TurnMap(map) = &mut chat.page {
                    map.step(-1, cx);
                }
            }))
            .capture_action(cx.listener(|chat, _: &Enter, window, cx| {
                cx.stop_propagation();
                chat.map_selection(window, cx);
            }))
            .child(Input::new(&self.filter).aria_label("Filter changed files"));
        let panel = div()
            .debug_selector(|| "turn-map-files".into())
            .flex()
            .flex_col()
            .flex_shrink_0()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .gap(px(5.))
            .p(px(8.))
            .border_color(ui::BORDER)
            .child(filter);
        if self.rows.is_empty() {
            return panel.child(message("turn-map-no-matches", "No matching files."));
        }
        let rows = uniform_list(
            "turn-map-rows",
            self.rows.len(),
            cx.processor(move |chat, range: Range<usize>, _, cx| {
                let Page::TurnMap(map) = &chat.page else {
                    return Vec::new();
                };
                if map.visit() != visit {
                    return Vec::new();
                }
                range
                    .filter_map(|row| map.file_row(row, cx))
                    .collect::<Vec<_>>()
            }),
        );
        panel.child(
            div()
                .id("turn-map-list")
                .role(Role::ListBox)
                .aria_label("Changed files")
                .relative()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .overflow_hidden()
                .child(rows.track_scroll(&self.scroll).size_full())
                .vertical_scrollbar(&self.scroll),
        )
    }

    fn file_row(&self, row: usize, cx: &Context<Chat>) -> Option<Stateful<Div>> {
        let file = self.files.get(*self.rows.get(row)?)?;
        let selected = self.cursor == row;
        let label = format!("{} · {}", file.kind(), file.label);
        let color = match file.change.kind {
            'A' | '?' => ui::ADDED,
            'D' => ui::REMOVED,
            _ => ui::MUTED,
        };
        Some(
            div()
                .id(("turn-map-file", row))
                .debug_selector(move || format!("turn-map-file-{row}"))
                .role(Role::ListBoxOption)
                .aria_label(label.clone())
                .aria_selected(selected)
                .w_full()
                .h(ui::pt(32.))
                .px(px(7.))
                .rounded(px(6.))
                .flex()
                .items_center()
                .gap(px(8.))
                .cursor_pointer()
                .when(selected, |row| row.bg(ui::SELECTED))
                .hover(|row| row.bg(ui::HOVER))
                .tooltip(Tip::view(label))
                .child(
                    div()
                        .text_size(ui::pt(12.))
                        .text_color(color)
                        .flex_shrink_0()
                        .child(file.kind()),
                )
                .child(
                    div()
                        .text_size(ui::pt(13.))
                        .min_w_0()
                        .truncate()
                        .text_ellipsis_start()
                        .child(file.label.clone()),
                )
                .acts_on((self.visit(), file.path.clone()))
                .on_click(
                    cx.listener(|chat, (visit, path): &(Visit, PathBuf), window, cx| {
                        chat.choose_map_file(*visit, path, window, cx);
                    }),
                ),
        )
    }

    fn detail(&self, label: &SharedString, body: &Body, error: Option<&str>, cx: &App) -> Div {
        let title = if matches!(body, Body::Neighbor) {
            "Current file"
        } else {
            "Saved diff · Read only"
        };
        let panel = div()
            .debug_selector(|| "turn-map-detail".into())
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("turn-map-name")
                    .role(Role::Label)
                    .aria_label(format!("{title} · {label}"))
                    .px(px(14.))
                    .py(px(7.))
                    .text_size(ui::pt(13.))
                    .tooltip(Tip::view(label.clone()))
                    .child(div().text_color(ui::MUTED).child(title))
                    .child(div().truncate().text_ellipsis_middle().child(label.clone())),
            )
            .children(error.map(|why| {
                div()
                    .id("turn-map-open-error")
                    .debug_selector(|| "turn-map-open-error".into())
                    .max_h(relative(0.28))
                    .overflow_y_scroll()
                    .px(px(14.))
                    .py(px(5.))
                    .text_color(ui::DANGER)
                    .text_size(ui::pt(13.))
                    .child(why.to_owned())
            }));
        match body {
            Body::Neighbor => panel.child(message(
                "turn-map-neighbor",
                "This file is on the current map. There’s no saved diff for it in this list.",
            )),
            Body::Reading => panel.child(message("turn-map-reading", "Reading the saved diff…")),
            Body::Note(why) => panel.child(message("turn-map-note", why)),
            Body::Patch(patch) => {
                let rows = patch.rows.clone();
                let code = ui::code(cx);
                let lines = list(self.lines.clone(), move |index, _, _| {
                    patch_line(index, &rows[index], code.clone()).into_any_element()
                });
                panel.child(
                    div()
                        .debug_selector(|| "turn-map-diff".into())
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .min_w_0()
                        .overflow_hidden()
                        .bg(ui::SUNKEN)
                        .child(lines.size_full().py(px(8.)))
                        .vertical_scrollbar(&self.lines),
                )
            }
        }
    }
}

fn patch_line(index: usize, row: &Row, code: SharedString) -> Stateful<Div> {
    let line = div()
        .id(("turn-map-line", index))
        .role(Role::Label)
        .debug_selector(move || format!("turn-map-line-{index}"))
        .w_full()
        .min_h(ui::pt(20.))
        .line_height(ui::pt(20.))
        .font_family(code)
        .text_size(ui::pt(12.))
        .flex()
        .px(px(8.));
    match row {
        Row::Gap(name) => line
            .aria_label(name.clone())
            .bg(ui::HOVER)
            .text_color(ui::MUTED)
            .child(format!("⋯ {name}")),
        Row::Note(note) => line
            .aria_label(note.clone())
            .text_color(ui::MUTED)
            .child(note.clone()),
        Row::Line(value) => {
            let side = value.side;
            let styles = value
                .code
                .iter()
                .map(|(range, ink)| {
                    let style = if side == Side::Same {
                        ink.style()
                    } else {
                        ink.on_a_change()
                    };
                    (range.clone(), style)
                })
                .collect();
            let text = side.text(value.text.clone(), &value.words, &value.odd, styles, &[]);
            line.bg(side.ground())
                .aria_label(format!("{} {}", side.sign(), value.text))
                .child(
                    div()
                        .flex_shrink_0()
                        .w(ui::pt(42.))
                        .text_right()
                        .text_color(ui::FAINT)
                        .children(value.new.or(value.old).map(|n| n.to_string())),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .w(ui::pt(SIGN))
                        .text_center()
                        .text_color(side.ink())
                        .when(value.new.is_some() || value.old.is_some(), |sign| {
                            sign.child(side.sign())
                        }),
                )
                .child(div().flex_1().min_w_0().child(text))
        }
    }
}

fn message(id: &'static str, text: &str) -> Div {
    div().flex_1().min_h_0().min_w_0().child(
        ui::said(id, Role::Label, text)
            .debug_selector(move || id.into())
            .size_full()
            .overflow_y_scroll()
            .p(px(14.))
            .text_size(ui::pt(13.))
            .child(text.to_owned()),
    )
}
