use super::{AddToChat, Origin, Screen, SelectTerminalOutput, TerminalEnd};
use crate::shell::reading::Find;
use gpui::{App, ClipboardItem, Window};
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use std::rc::Rc;

#[derive(PartialEq)]
pub(super) struct Selected {
    pub text: String,
    pub start: usize,
    pub end: usize,
}

impl Selected {
    fn context(&self, title: &str) -> AddToChat {
        let lines = if self.start == self.end {
            format!("line {}", self.start)
        } else {
            format!("lines {}-{}", self.start, self.end)
        };
        let text = self.text.trim_matches('\n');
        let ticks = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
        let fence = "`".repeat(3.max(ticks + 1));
        AddToChat(format!("{title} {lines}\n{fence}text\n{text}\n{fence}\n"))
    }
}

impl Screen {
    fn add_to_chat(&self, selected: &Selected, cx: &mut App) {
        if self.terminal.read(cx).selected_output().as_ref() != Some(selected) {
            return;
        }
        match &self.origin {
            Origin::Tab(pane) => {
                let _ = pane.update(cx, |pane, cx| {
                    let tab = pane.active();
                    if tab.screen() == Some(&self.terminal) {
                        cx.emit(selected.context(&format!("Terminal {}", tab.number.0)));
                    }
                });
            }
            Origin::Remote(view) => {
                let _ = view.update(cx, |view, cx| {
                    if view.can_add_to_chat {
                        cx.emit(selected.context("Server terminal"));
                    }
                });
            }
            Origin::Script => return,
        }
        self.terminal
            .update(cx, |term, cx| term.clear_selection(cx));
    }

    pub(super) fn menu(&self, mut menu: PopupMenu, window: &mut Window, cx: &App) -> PopupMenu {
        let selection = self.terminal.read(cx).selected_output().map(Rc::new);
        let can_add = match &self.origin {
            Origin::Tab(_) => true,
            Origin::Remote(view) => view.upgrade().is_some_and(|v| v.read(cx).can_add_to_chat),
            Origin::Script => false,
        };
        if can_add {
            let target = self.clone();
            let selection = selection.clone();
            menu = menu.item(
                PopupMenuItem::new("Add to chat")
                    .disabled(selection.is_none())
                    .on_click(move |_, _, cx| {
                        if let Some(selected) = &selection {
                            target.add_to_chat(selected, cx);
                        }
                    }),
            );
        }
        let target = self.terminal.clone();
        menu = menu
            .item(
                PopupMenuItem::new("Copy")
                    .disabled(selection.is_none())
                    .on_click(move |_, _, cx| {
                        if let Some(selected) = &selection {
                            cx.write_to_clipboard(ClipboardItem::new_string(selected.text.clone()));
                        }
                    }),
            )
            .item(
                PopupMenuItem::new("Paste")
                    .disabled(!self.terminal.read(cx).is_alive())
                    .on_click(move |_, window, cx| {
                        target.update(cx, |term, cx| {
                            term.focus(window, cx);
                            term.paste_clipboard(cx);
                        });
                    }),
            )
            .menu("Select all", Box::new(SelectTerminalOutput));
        if let Some(link) = self.link_at(window.mouse_position(), cx) {
            let address = link.address.clone();
            menu = menu
                .separator()
                .item(
                    PopupMenuItem::new("Open link")
                        .on_click(move |_, window, cx| link.open(window, cx)),
                )
                .item(PopupMenuItem::new("Copy link").on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(address.clone()));
                }));
        }
        menu.separator()
            .menu("Find…", Box::new(Find))
            .menu("Jump to latest", Box::new(TerminalEnd))
    }
}
