//! The one line above a thread: its name, which opens a menu with everything
//! that is seldom needed, and the few things that are needed often.

use super::{Chat, Picker, tools::Tool};
use crate::{
    environment::Note,
    open,
    press::{Fixed, Press},
    shell::{settle_keys, terminal_keys},
    ui::{self, Button, button},
};
use globe_engine::thread::Action;
use gpui::{prelude::*, *};
use gpui_component::{
    input::Input,
    menu::{PopupMenu, PopupMenuItem},
};
use std::path::PathBuf;

const MARGIN: Pixels = px(8.);

const MORE: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><path d="M4.5 6.5L8 10l3.5-3.5" fill="none" stroke="black" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
const FILES: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><path d="M1.9 4.4c0-.8.6-1.4 1.4-1.4h2.6l1.6 1.8h5.2c.8 0 1.4.6 1.4 1.4v5.4c0 .8-.6 1.4-1.4 1.4H3.3c-.8 0-1.4-.6-1.4-1.4z" fill="none" stroke="black" stroke-width="1.4" stroke-linejoin="round"/></svg>"##;
const TERMINAL: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><path d="M4 2.6h8c1.2 0 2.2 1 2.2 2.2v6.4c0 1.2-1 2.2-2.2 2.2H4c-1.2 0-2.2-1-2.2-2.2V4.8c0-1.2 1-2.2 2.2-2.2zM4.8 6l2 2-2 2M8.6 10.2h2.8" fill="none" stroke="black" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;

type Act = fn(&mut Chat, &mut Window, &mut Context<Chat>);

fn mark(icon: &'static [u8], size: f32) -> Svg {
    svg()
        .data(icon)
        .size(px(size))
        .flex_shrink_0()
        .text_color(ui::MUTED)
}

/// What the name opens. A line that would do nothing now is dimmed or left out.
struct Line {
    id: &'static str,
    title: &'static str,
    keys: String,
    enabled: bool,
    act: Act,
}

impl Chat {
    /// Each part of the menu, from top to bottom.
    fn lines(&self, cx: &App) -> [Vec<Line>; 3] {
        let line = |id, title, act: Act| Line {
            id,
            title,
            keys: String::new(),
            enabled: true,
            act,
        };
        let idle = self.thread.preparing().is_none();
        let archived = self.thread.archived();
        let (is_open, pinned, can_settle) = self
            .thread
            .read(|thread| (thread.open(), thread.record().pinned, thread.can_settle()));
        let mut name = Vec::new();
        if is_open && idle {
            let title = if pinned { "Unpin" } else { "Pin" };
            name.push(line("pin", title, |chat, _, cx| chat.toggle_pin(cx)));
        }
        if idle {
            name.push(line("rename", "Rename…", |chat, w, cx| {
                chat.start_rename(w, cx)
            }));
        }
        let mut tools = Vec::new();
        if !archived {
            tools.push(line("run", "Run commands", |chat, w, cx| {
                chat.open_tool(Tool::Run, w, cx)
            }));
            if self.supports_github() {
                tools.push(line("github", "GitHub", |chat, w, cx| {
                    chat.open_tool(Tool::GitHub, w, cx)
                }));
            }
        }
        let title = if cfg!(target_os = "linux") {
            "Show folder"
        } else {
            open::SHOW
        };
        tools.push(line("show-worktree", title, |chat, _, cx| {
            chat.hand_over(open::Task::Show, cx)
        }));
        if let Some(editor) = open::editor(cx) {
            tools.push(line("edit-folder", editor.title, |chat, _, cx| {
                if let Some(editor) = open::editor(cx) {
                    chat.hand_over(|folder| open::Task::Edit(editor, folder, None), cx);
                }
            }));
        }
        let mut end = Vec::new();
        if can_settle {
            let title = if self.thread.settled() {
                "Reopen"
            } else {
                "Settle"
            };
            end.push(Line {
                keys: settle_keys(cx),
                ..line("settle", title, |chat, _, cx| chat.toggle_settled(cx))
            });
        }
        // The bar itself has Restore.
        if !archived {
            end.push(Line {
                enabled: !self.thread.read(|thread| thread.at_work()),
                ..line("archive", "Archive", |chat, w, cx| {
                    chat.toggle_archive(w, cx)
                })
            });
        }
        [name, tools, end]
    }

    /// Gives the thread's folder to another program.
    pub(super) fn hand_over(
        &mut self,
        task: impl FnOnce(PathBuf) -> open::Task,
        cx: &mut Context<Self>,
    ) {
        if let Err(error) = open::start(task(self.working_directory()), cx) {
            let _ = self.thread.desk(Action::Report(error));
            cx.notify();
        }
    }

    fn open_thread_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let parts = self.lines(cx);
        let chat = cx.entity().downgrade();
        let draft = self.draft(window, cx).focus_handle(cx);
        let menu = PopupMenu::build(window, cx, |menu, _, _| {
            // Closing the menu gives the focus back.
            let mut menu = menu
                .action_context(draft)
                .accessibility_label("Thread")
                .min_w(px(210.));
            for (i, part) in parts.into_iter().filter(|p| !p.is_empty()).enumerate() {
                if i > 0 {
                    menu = menu.separator();
                }
                for line in part {
                    let Line {
                        id,
                        title,
                        keys,
                        enabled,
                        act,
                    } = line;
                    let chat = chat.clone();
                    menu = menu.item(
                        PopupMenuItem::element(move |_, _| row(id, title, &keys))
                            .accessibility_label(title)
                            .disabled(!enabled)
                            .on_click(move |_, w, cx| {
                                // The menu can't be read while it hears this press, and
                                // it takes the focus for as long as it is open.
                                let chat = chat.clone();
                                w.defer(cx, move |w, cx| {
                                    let _ = chat.update(cx, |chat, cx| {
                                        chat.close_picker(cx);
                                        act(chat, w, cx);
                                    });
                                });
                            }),
                    );
                }
            }
            menu
        });
        cx.subscribe(&menu, |this, menu, _: &DismissEvent, cx| {
            if matches!(&this.picker, Some(Picker::Thread(open)) if *open == menu) {
                this.close_picker(cx);
            }
        })
        .detach();
        self.picker = Some(Picker::Thread(menu));
        self.focus(window, cx);
        cx.notify();
    }

    pub(super) fn header(
        &self,
        tools: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let bar = div()
            .id("thread-bar")
            .debug_selector(|| "thread-bar".into())
            .h(ui::HEADER)
            .flex_shrink_0()
            .border_b_1()
            .border_color(ui::BORDER)
            .flex()
            .items_center()
            .gap(px(4.))
            .pl(px(12.))
            .pr(px(10.))
            .text_size(px(13.));
        if let Some(input) = &self.rename {
            return bar
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, w, cx| {
                    if event.keystroke.key == "escape" {
                        cx.stop_propagation();
                        this.finish_rename(false, w, cx);
                    }
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(input).aria_label("Thread name")),
                )
                .child(
                    button("rename-cancel", "Cancel")
                        .acts_on(Fixed)
                        .on_click(cx.listener(|this, _, w, cx| this.finish_rename(false, w, cx))),
                )
                .child(
                    button("rename-save", "Save")
                        .main()
                        .acts_on(Fixed)
                        .on_click(cx.listener(|this, _, w, cx| this.finish_rename(true, w, cx))),
                );
        }
        let archived = self.thread.archived();
        bar.on_mouse_down(MouseButton::Left, |e, w, _| {
            if e.click_count == 2 {
                w.zoom_window()
            }
        })
        .child(
            div()
                .debug_selector(|| "thread-title".into())
                .flex()
                .flex_1()
                .min_w_0()
                .child(self.name_button(window, cx)),
        )
        .when(archived, |bar| {
            bar.child(
                button("archive", "Restore")
                    .small()
                    .acts_on(Fixed)
                    .on_click(cx.listener(|this, _, w, cx| this.toggle_archive(w, cx))),
            )
        })
        .children(self.commands_button(cx))
        .children(self.changes_button(cx))
        .when(tools && !archived, |bar| {
            bar.child(self.tool_icon("files", "Files", "Files".into(), FILES, Tool::Files, cx))
                .child(self.tool_icon(
                    "terminal",
                    "Terminal",
                    format!("Terminal  {}", terminal_keys(cx)),
                    TERMINAL,
                    Tool::Terminal,
                    cx,
                ))
        })
    }

    fn name_button(&self, window: &mut Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let title = self
            .thread
            .read(|thread| thread.record().heading().into_owned());
        let menu = match &self.picker {
            Some(Picker::Thread(menu)) => Some(menu.clone()),
            _ => None,
        };
        div()
            .id("thread-name")
            .debug_selector(|| "thread-name".into())
            .role(Role::Button)
            .aria_label(format!("{title}, thread menu"))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .relative()
            .flex()
            .min_w_0()
            .items_center()
            .gap(px(5.))
            .h(px(28.))
            .px(px(8.))
            .rounded(px(7.))
            .cursor_pointer()
            .when(menu.is_some(), |name| name.bg(rgba(0xffffff14)))
            .hover(|name| name.bg(rgba(0xffffff0f)))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(mark(MORE, 13.))
            .children(menu.map(|menu| below(&menu, window)))
            .acts_on(Fixed)
            .on_click(cx.listener(|this, _, w, cx| this.open_thread_menu(w, cx)))
    }

    /// Says that a command of Run is running or has failed, and leads to it.
    fn commands_button(&self, cx: &mut Context<Self>) -> Option<Button> {
        if self.tools.active == Some(Tool::Run) {
            return None;
        }
        let (text, color) = match self.tools.note.clone()? {
            Note::Running(text) => (text, ui::GOOD),
            Note::Failed(text) => (text, ui::DANGER),
        };
        Some(
            button("commands-note", text)
                .small()
                .quiet()
                .text_color(color)
                .tip("Open Run")
                .acts_on(Fixed)
                .on_click(cx.listener(|this, _, w, cx| this.open_tool(Tool::Run, w, cx))),
        )
    }

    fn changes_button(&self, cx: &mut Context<Self>) -> Option<Button> {
        let shown = self.thread.read(|thread| {
            thread.record().worktree().is_some() && !thread.busy() && !thread.archived()
        });
        shown.then(|| {
            button("git-changes", "Changes")
                .small()
                .mr(px(4.))
                .acts_on(Fixed)
                .on_click(cx.listener(|this, _, w, cx| this.open_review(w, cx)))
        })
    }

    fn tool_icon(
        &self,
        id: &'static str,
        title: &'static str,
        tip: String,
        icon: &'static [u8],
        tool: Tool,
        cx: &mut Context<Self>,
    ) -> Button {
        button(id, title)
            .icon(icon)
            .tip(tip)
            .quiet()
            .text_color(ui::MUTED)
            .acts_on(Fixed)
            .on_click(cx.listener(move |this, _, w, cx| this.open_tool(tool, w, cx)))
    }

    /// Whether the menu has this line now, and it isn't dimmed.
    #[cfg(test)]
    pub(crate) fn offers(&self, id: &str, cx: &App) -> bool {
        let lines = self.lines(cx);
        lines
            .iter()
            .flatten()
            .any(|line| line.id == id && line.enabled)
    }
}

fn row(id: &'static str, title: &'static str, keys: &str) -> Div {
    div()
        .debug_selector(move || id.into())
        .flex()
        .flex_1()
        .items_center()
        .justify_between()
        .gap(px(18.))
        .py(px(3.))
        .text_size(px(13.))
        .child(title)
        .child(div().text_color(ui::MUTED).child(keys.to_owned()))
}

/// Opens `menu` under the element this is added to, which must be `relative`.
fn below(menu: &Entity<PopupMenu>, window: &Window) -> Div {
    let room = window.viewport_size();
    // The layer keeps the press that closes the menu from also reaching what is under it.
    let layer = anchored()
        .position(Point::default())
        .child(div().w(room.width).h(room.height).occlude());
    let menu = anchored()
        .offset(point(px(0.), px(6.)))
        .snap_to_window_with_margin(MARGIN)
        .child(
            div()
                .debug_selector(|| "name-menu".into())
                .child(menu.clone()),
        );
    div()
        .absolute()
        .bottom_0()
        .left_0()
        .child(deferred(div().child(layer).child(menu)).with_priority(1))
}
