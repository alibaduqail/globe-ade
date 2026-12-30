//! The one line above a thread: its name, which opens a menu with everything
//! that is seldom needed, and the few things that are needed often.

use super::{Chat, Picker, organization, tools::Tool};
use crate::{
    environment::Note,
    glyph::{self, Glyph},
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
/// The page that the GitHub button opens for a thread with a branch.
const PULL_REQUEST: &str = "pull request";

type Act = fn(&mut Chat, &mut Window, &mut Context<Chat>);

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
        let summary = self.summary();
        let mut name = Vec::new();
        if summary.open() && crate::shell::popouts_enabled(cx) {
            let title = if self.detached {
                "Return to main window"
            } else {
                "Pop out into window"
            };
            name.push(line("popout-thread", title, |_, _, cx| {
                cx.emit(super::MoveWindow)
            }));
        }
        if summary.open() && idle {
            let title = if summary.pinned { "Unpin" } else { "Pin" };
            name.push(line("pin", title, |chat, _, cx| chat.toggle_pin(cx)));
        }
        if idle {
            name.push(line("rename", "Rename…", |chat, w, cx| {
                chat.start_rename(w, cx)
            }));
        }
        let mut tools = vec![line("run", "Run commands", |chat, w, cx| {
            chat.open_tool(Tool::Run, w, cx)
        })];
        if self.supports_github() {
            tools.push(line("github", "GitHub", |chat, w, cx| {
                chat.open_tool(Tool::GitHub, w, cx)
            }));
        }
        tools.push(line("thread-issues", "Issues…", |_, w, cx| {
            w.dispatch_action(Box::new(crate::shell::OpenIssues), cx);
        }));
        tools.push(line("thread-links", "Linked items", |chat, w, cx| {
            chat.open_tool(Tool::Links, w, cx)
        }));
        tools.push(line("show-worktree", open::SHOW, |chat, _, cx| {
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
        for choice in organization::choices(self, &summary, cx) {
            end.push(line(choice.id, choice.title, choice.act));
        }
        if summary.can_settle {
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
            .gap(if self.narrow { px(2.) } else { px(4.) })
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
        bar.on_mouse_down(MouseButton::Left, |e, w, _| {
            if e.click_count == 2 {
                w.zoom_window()
            }
        })
        .when(tools, |bar| bar.children(self.breadcrumb(cx)))
        .child(
            div()
                .debug_selector(|| "thread-title".into())
                .flex()
                .flex_1()
                .min_w_0()
                .child(self.name_button(window, cx)),
        )
        .children(self.commands_button(cx))
        .children(self.changes_button(cx))
        .when(tools && self.github_can_help(), |bar| {
            bar.child(
                button("github-shortcut", "GitHub")
                    .acts_on(match self.supports_github() {
                        true => PULL_REQUEST,
                        false => "account",
                    })
                    .on_click(cx.listener(|this, page: &&str, window, cx| {
                        if *page == PULL_REQUEST {
                            this.open_tool(Tool::GitHub, window, cx);
                        } else {
                            window.dispatch_action(Box::new(crate::shell::GitHubSettings), cx);
                        }
                    })),
            )
        })
        .when(tools, |bar| {
            bar.child(self.tool_icon(
                "files",
                "Files",
                "Files".into(),
                glyph::FILES,
                Tool::Files,
                cx,
            ))
            .child(self.tool_icon(
                "terminal",
                "Terminal",
                format!("Terminal  {}", terminal_keys(cx)),
                glyph::TERMINAL,
                Tool::Terminal,
                cx,
            ))
            .child(self.tool_icon(
                "links",
                "Linked items",
                "Linked pull requests and issues".into(),
                glyph::LINK,
                Tool::Links,
                cx,
            ))
            .child(self.details_button(cx))
            .child(
                button("panel-toggle", "Show right panel")
                    .icon(glyph::SIDEBAR)
                    .quiet()
                    .text_color(ui::MUTED)
                    .acts_on(Fixed)
                    .on_click(cx.listener(|this, _, w, cx| {
                        this.panel_action(&super::PanelAction::Toggle, w, cx)
                    })),
            )
        })
    }

    fn name_button(&self, window: &mut Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let title = self.with_summary(|summary| {
            let mut title = summary.title.into_owned();
            if let Some(group) = &summary.group {
                title.push_str(" · #");
                title.push_str(&globe_core::readable::visible(&group.name));
            }
            title
        });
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
            .gap(px(3.))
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
                    .when(self.behind, |name| name.text_color(ui::MUTED))
                    .child(title),
            )
            .child(glyph::OPEN.draw(px(16.), ui::MUTED))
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
            Note::NoSetup => ("Setup hasn’t run".into(), ui::WARNING),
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
        let shown = self
            .thread
            .read(|thread| thread.reviewable() && !thread.busy());
        shown.then(|| {
            button("git-changes", "Changes")
                .small()
                .mr(px(4.))
                .acts_on(Fixed)
                .on_click(cx.listener(|this, _, w, cx| this.open_review(w, cx)))
        })
    }

    pub(super) fn tool_icon(
        &self,
        id: &'static str,
        title: &'static str,
        tip: String,
        icon: Glyph,
        tool: Tool,
        cx: &Context<Self>,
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
