use super::{Chat, PanelAction, Tab, Tool};
use crate::{
    glyph::{self, Glyph},
    press::Fixed,
    ui::{self, button},
};
use gpui::{prelude::*, *};

impl Tool {
    fn label(self) -> (&'static str, &'static str, Glyph) {
        match self {
            Self::Launcher => ("new", "New tab", glyph::PLUS),
            Self::Terminal => ("terminal", "Terminal", glyph::TERMINAL),
            Self::Run => ("run", "Run", glyph::TOOL),
            Self::Files => ("files", "Files", glyph::FILES),
            Self::Diff => ("diff", "Diff", glyph::EDITS),
            Self::Links => ("links", "Linked items", glyph::LINK),
            Self::GitHub => ("github", "Pull request", glyph::BRANCH),
        }
    }
}

impl Chat {
    pub(in crate::chat) fn tool_bar(&self, cx: &Context<Self>) -> Div {
        let tabs = &self.tools.tabs;
        let launcher = self.tools.active == Some(Tool::Launcher);
        let mut strip = div()
            .id("panel-tabs")
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(3.))
            .overflow_x_scroll()
            .when_some(self.tools.strip.as_ref(), |row, scroll| {
                row.track_scroll(scroll)
            });
        let selection = tabs.selection();
        for (index, tab) in tabs.open().iter().enumerate() {
            let active = !launcher && Some(tab) == tabs.current();
            let selected = !launcher && selection.contains(&index);
            let (key, title, icon) = tab.tool().label();
            let (id, label, tip) = match tab {
                Tab::Tool(_) => (key.to_owned(), title.to_owned(), title.to_owned()),
                Tab::File(path) => (
                    format!("file-{index}"),
                    path.file_name()
                        .unwrap_or(path.as_os_str())
                        .to_string_lossy()
                        .into_owned(),
                    path.display().to_string(),
                ),
            };
            let color = if active { ui::STRONG } else { ui::MUTED };
            let close = if selected && selection.start() != selection.end() {
                "Close selected tabs".to_owned()
            } else if tab.tool() == Tool::Terminal {
                "Close tab and keep terminals running".to_owned()
            } else {
                format!("Close {label}")
            };
            let middle = tab.clone();
            strip = strip.child(
                div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .rounded(px(7.))
                    .when(selected, |item| item.bg(ui::RAISED))
                    .when(selected && !active, |item| item.bg(ui::HOVER))
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |chat, _, w, cx| {
                            cx.stop_propagation();
                            chat.close_tab(&middle, w, cx);
                        }),
                    )
                    .child(
                        button(format!("panel-tab-{id}"), label.clone())
                            .quiet()
                            .small()
                            .selected(active)
                            .gap(px(5.))
                            .max_w(px(151.))
                            .name(tip.clone())
                            .tip(tip)
                            .text_color(color)
                            .child(icon.draw(px(14.), color))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_ellipsis_middle()
                                    .child(label),
                            )
                            .acts_on(tab.clone())
                            .on_click(cx.listener(|this, tab: &Tab, w, cx| {
                                if w.modifiers().shift && this.tools.active != Some(Tool::Launcher)
                                {
                                    this.tools.tabs.extend_to(tab);
                                    cx.notify();
                                } else {
                                    this.select_tab(tab.clone(), w, cx);
                                }
                            })),
                    )
                    .child(
                        button(format!("panel-close-{id}"), close)
                            .small()
                            .quiet()
                            .icon(glyph::CLOSE)
                            .text_color(ui::MUTED)
                            .acts_on(tab.clone())
                            .on_click(cx.listener(|this, tab, w, cx| this.close_tab(tab, w, cx))),
                    ),
            );
        }
        let (mode, icon) = if self.beside() {
            ("Maximize right panel", glyph::AWAY)
        } else {
            ("Restore right panel", glyph::SPLIT)
        };
        // Full-width tools cover the thread menu. Keep its one-click tools
        // available until a tab for that tool takes over.
        let shortcuts = [Tool::Terminal, Tool::Run, Tool::Files, Tool::GitHub]
            .into_iter()
            .filter(|tool| {
                !launcher
                    && !self.beside()
                    && !tabs.open().contains(&Tab::Tool(*tool))
                    && (*tool != Tool::GitHub || self.supports_github())
            })
            .map(|tool| {
                let (id, label, icon) = tool.label();
                self.tool_icon(id, label, label.into(), icon, tool, cx)
                    .small()
            });
        div()
            .debug_selector(|| "tool-bar".into())
            .flex()
            .items_center()
            .flex_shrink_0()
            .px(px(8.))
            .h(ui::HEADER)
            .gap(px(3.))
            .border_b_1()
            .border_color(ui::BORDER)
            .child(
                button("panel-new", "New tab")
                    .quiet()
                    .icon(glyph::PLUS)
                    .selected(launcher)
                    .acts_on(Fixed)
                    .on_click(
                        cx.listener(|this, _, w, cx| this.panel_action(&PanelAction::New, w, cx)),
                    ),
            )
            .child(strip)
            .children(shortcuts)
            .when_some(tabs.last_closed(), |bar, last| {
                bar.child(
                    button("panel-reopen", "Reopen closed tab")
                        .quiet()
                        .small()
                        .icon(glyph::REPLY)
                        .acts_on(last.clone())
                        .on_click(cx.listener(|this, _, w, cx| {
                            this.panel_action(&PanelAction::ReopenClosed, w, cx)
                        })),
                )
            })
            .when(!self.narrow, |bar| {
                bar.child(
                    button("tool-split", mode)
                        .quiet()
                        .icon(icon)
                        .acts_on(mode)
                        .on_click(cx.listener(|this, _, w, cx| {
                            this.panel_action(&PanelAction::ToggleMaximized, w, cx)
                        })),
                )
            })
            .child(
                button(
                    "tool-back",
                    if self.beside() {
                        "Hide right panel"
                    } else {
                        "Back to chat"
                    },
                )
                .quiet()
                .icon(if self.beside() {
                    glyph::SIDEBAR
                } else {
                    glyph::BACK
                })
                .acts_on(Fixed)
                .on_click(
                    cx.listener(|this, _, w, cx| this.panel_action(&PanelAction::Toggle, w, cx)),
                ),
            )
    }
}

#[derive(Clone, Copy)]
enum Choice {
    Open(Tool),
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    Browser,
    Devices,
    SideChat,
}

impl Chat {
    pub(super) fn launcher(&self, cx: &Context<Self>) -> Stateful<Div> {
        use Choice::*;
        let mut choices = vec![
            ("t", Open(Tool::Terminal)),
            ("f", Open(Tool::Files)),
            ("d", Open(Tool::Diff)),
            ("p", Open(Tool::GitHub)),
            ("l", Open(Tool::Links)),
            ("r", Open(Tool::Run)),
        ];
        if !self.detached {
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            choices.insert(0, ("b", Browser));
            choices.push(("m", Devices));
            choices.push(("s", SideChat));
        }
        let mut enabled = Vec::new();
        let mut list = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w_full()
            .max_w(px(334.))
            .my_auto()
            .p(px(12.))
            .gap(px(3.))
            .child(
                div()
                    .px(px(10.))
                    .pb(px(7.))
                    .text_size(ui::pt(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Open a tool"),
            );
        for (key, choice) in choices {
            let (id, label, icon) = match choice {
                Open(tool) => tool.label(),
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                Browser => ("browser", "Browser", glyph::GRAPH),
                Devices => ("devices", "Devices", glyph::PHONE),
                SideChat => ("side-chat", "Side chat", glyph::REPLY),
            };
            let unavailable = match choice {
                Open(Tool::Diff) if !self.reviewable() || self.thread.busy() => {
                    Some("Changes need an available Git checkout")
                }
                Open(Tool::GitHub) if !self.supports_github() => {
                    Some("Open a Git worktree to manage a pull request")
                }
                SideChat if !self.can_start_side_chat() => {
                    Some("The thread must be ready before starting a side chat")
                }
                _ => None,
            };
            if unavailable.is_none() {
                enabled.push((key, choice));
            }
            list = list.child(
                button(format!("panel-add-{id}"), label)
                    .quiet()
                    .w_full()
                    .h(ui::pt(36.))
                    .justify_start()
                    .gap(px(10.))
                    .when_some(unavailable, |row, why| row.off(why))
                    .child(icon.draw(px(16.), ui::MUTED))
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .child(
                        div()
                            .rounded(px(4.))
                            .bg(ui::HOVER)
                            .px(px(5.))
                            .text_size(ui::pt(11.))
                            .text_color(ui::MUTED)
                            .child(key.to_uppercase()),
                    )
                    .acts_on(id)
                    .on_click(cx.listener(move |this, _, w, cx| this.launch(choice, w, cx))),
            );
        }
        div()
            .id("panel-launcher")
            .debug_selector(|| "panel-launcher".into())
            .when_some(self.tools.launcher.as_ref(), |view, focus| {
                view.track_focus(focus)
            })
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .overflow_y_scroll()
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, w, cx| {
                let key = &event.keystroke;
                if key.modifiers.modified() || event.is_held {
                    return;
                }
                if let Some((_, choice)) = enabled.iter().find(|(k, _)| *k == key.key.as_str()) {
                    cx.stop_propagation();
                    this.launch(*choice, w, cx);
                } else if key.key == "escape" {
                    cx.stop_propagation();
                    this.dismiss_launcher(w, cx);
                }
            }))
            .child(list)
    }

    fn launch(&mut self, choice: Choice, window: &mut Window, cx: &mut Context<Self>) {
        if self.tools.active != Some(Tool::Launcher) || !self.can_open_tool(cx) {
            return;
        }
        match choice {
            Choice::Open(tool) => self.open_tool(tool, window, cx),
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            Choice::Browser => {
                self.dismiss_launcher(window, cx);
                window.dispatch_action(Box::new(crate::shell::OpenBrowser), cx);
            }
            Choice::Devices => {
                self.dismiss_launcher(window, cx);
                window.dispatch_action(Box::new(crate::shell::OpenDevices), cx);
            }
            Choice::SideChat => {
                self.hide_tool(window, cx);
                self.new_side_chat(cx);
            }
        }
    }
}
