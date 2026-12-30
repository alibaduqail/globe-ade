use super::{
    Chat, CloseWindow, NewThread, OpenCommands, OpenSettings, Page, PopOutThread, Shell,
    ToggleTerminal, answer_keys::ChatWindow,
};
use crate::{
    chat::Tool,
    document::{Document, Edit},
    press::Fixed,
    text_size::{LargerText, SmallerText, UsualTextSize},
    theme::Theme,
    ui::{self, button},
};
use gpui::{prelude::*, *};
use std::collections::HashMap;

pub(super) struct Popouts {
    pub(super) enabled: bool,
    // A reserved entry also prevents two rapid requests creating two windows.
    windows: HashMap<EntityId, Option<AnyWindowHandle>>,
}

impl Popouts {
    pub(super) fn new(enabled: bool) -> Self {
        Self {
            enabled,
            windows: HashMap::new(),
        }
    }
}

struct Preference(bool);
impl Global for Preference {}

pub(crate) fn enabled(cx: &App) -> bool {
    cx.try_global::<Preference>().is_some_and(|pref| pref.0)
}

impl Shell {
    pub(super) fn follow_popouts(&self, window: &Window, cx: &mut Context<Self>) {
        cx.set_global(Preference(self.popouts.enabled));
        let owner = cx.weak_entity();
        let main = window.window_handle();
        cx.on_window_closed(move |cx, closed| {
            if closed == main.window_id() {
                return;
            }
            // A button in the main window can synchronously close the
            // pop-out while Shell is still borrowed for that same action.
            let owner = owner.clone();
            cx.defer(move |cx| {
                let _ = main.update(cx, |_, window, cx| {
                    let _ = owner.update(cx, |shell, cx| {
                        let id = shell.popouts.windows.iter().find_map(|(&id, handle)| {
                            handle
                                .is_some_and(|w| w.window_id() == closed)
                                .then_some(id)
                        });
                        if let Some(id) = id {
                            shell.restore_popout(id, false, window, cx);
                        }
                    });
                });
            });
        })
        .detach();
    }

    pub(super) fn popout_setting(&self, cx: &mut Context<Self>) -> Div {
        let enabled = self.popouts.enabled;
        div().flex().flex_col().gap(px(8.))
            .child(div().font_weight(FontWeight::MEDIUM).child("Thread windows"))
            .child(div().text_color(ui::MUTED).text_size(px(13.)).child("Open a thread in its own window from the thread menu. Turning this off brings all threads back."))
            .child(div().flex().child(
                button("thread-windows", if enabled {"Turn off"} else {"Enable pop-out windows"})
                    .acts_on(Fixed)
                    .on_click(cx.listener(move |shell, _, w, cx| {
                        if enabled && shell.popout_editor_stays_open(cx) { return; }
                        shell.popouts.enabled = !enabled;
                        cx.set_global(Preference(!enabled));
                        if enabled {
                            let ids: Vec<_> = shell.popouts.windows.keys().copied().collect();
                            for id in ids { shell.restore_popout(id, true, w, cx); }
                        }
                        shell.save();
                        cx.refresh_windows();
                    }))
            ))
    }

    pub(super) fn popped(&self, chat: &Entity<Chat>) -> bool {
        self.popouts.windows.contains_key(&chat.entity_id())
    }

    pub(super) fn reveal_popout(&self, chat: &Entity<Chat>, cx: &mut App) -> bool {
        self.visit_popout(chat, cx, |w, _| w.activate_window())
    }

    pub(super) fn forward_to_popout(
        &self,
        chat: &Entity<Chat>,
        action: &impl Action,
        cx: &mut App,
    ) -> bool {
        self.visit_popout(chat, cx, |w, cx| {
            w.activate_window();
            w.dispatch_action(action.boxed_clone(), cx);
        })
    }

    fn visit_popout(
        &self,
        chat: &Entity<Chat>,
        cx: &mut App,
        visit: impl FnOnce(&mut Window, &mut App),
    ) -> bool {
        match self.popouts.windows.get(&chat.entity_id()) {
            Some(Some(handle)) => handle.update(cx, |_, window, cx| visit(window, cx)).is_ok(),
            Some(None) => true,
            None => false,
        }
    }

    pub(super) fn toggle_popout(
        &mut self,
        chat: Entity<Chat>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.deleting_project() {
            return;
        }
        let id = chat.entity_id();
        if self.popped(&chat) {
            self.restore_popout(id, true, window, cx);
            if self.popped(&chat) {
                return;
            }
            self.open_thread(&chat, window, cx);
            window.activate_window();
            return;
        }
        if !self.popouts.enabled || !chat.read(cx).summary().open() || self.welcome.is_some() {
            return;
        }
        let Some(space) = self.spaces.iter().find(|s| s.threads.contains(&chat)) else {
            return;
        };
        let project = space.project.name().to_string();
        let theme = space.project.theme;
        self.popouts.windows.insert(id, None);
        let main = window.window_handle();
        let view = chat.clone();
        let bounds = Bounds::centered(None, size(px(960.), px(740.)), cx);
        let title = format!("{} — {project}", chat.read(cx).summary().title);
        let opened = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(crate::placement::LEAST),
                titlebar: Some(TitlebarOptions {
                    title: Some(title.into()),
                    ..Default::default()
                }),
                app_id: Some(crate::APP_ID.into()),
                ..Default::default()
            },
            move |w, cx| {
                let content = cx.new(|cx| {
                    cx.observe_window_activation(w, |this: &mut ThreadWindow, w, cx| {
                        if w.is_window_active() {
                            this.chat.update(cx, |chat, cx| chat.mark_read(cx));
                        }
                    })
                    .detach();
                    cx.subscribe_in(
                        &view,
                        w,
                        |this: &mut ThreadWindow, chat, edit: &Edit, w, cx| {
                            if this.editor.is_some() {
                                return;
                            }
                            this.editor = super::editor::open_document(
                                chat,
                                edit,
                                w,
                                cx,
                                |this, doc, w, cx| {
                                    if this.editor.as_ref() == Some(doc) {
                                        this.editor = None;
                                        this.chat.update(cx, |chat, cx| {
                                            chat.draft_focus(w, cx).focus(w, cx)
                                        });
                                        cx.notify();
                                    }
                                },
                            );
                            cx.notify();
                        },
                    )
                    .detach();
                    ThreadWindow {
                        main,
                        answer_down: None,
                        editor: None,
                        chat: view,
                        project,
                        theme,
                    }
                });
                let weak = content.downgrade();
                w.on_window_should_close(cx, move |w, cx| {
                    !weak
                        .update(cx, |this, cx| this.keep_editor(w, cx))
                        .unwrap_or(false)
                });
                cx.new(|cx| gpui_component::Root::new(content, w, cx))
            },
        );
        self.focus_page(window, cx);
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = opened.await;
            let _ = cx.update(|w, cx| {
                let _ = this.update(cx, |shell, cx| {
                    let Ok(handle) = result else {
                        shell.restore_popout(id, false, w, cx);
                        drop(w.prompt(
                            PromptLevel::Warning,
                            "Could not open the thread window.",
                            Some("Your thread is still here."),
                            &["OK"],
                            cx,
                        ));
                        return;
                    };
                    let handle = AnyWindowHandle::from(handle);
                    if !shell.popped(&chat)
                        || !chat.read(cx).summary().open()
                        || !shell.spaces.iter().any(|s| s.threads.contains(&chat))
                    {
                        shell.popouts.windows.remove(&id);
                        let _ = handle.update(cx, |_, w, _| w.remove_window());
                        return;
                    }
                    shell.popouts.windows.insert(id, Some(handle));
                    let moved = handle.update(cx, |_, window, cx| {
                        chat.update(cx, |chat, cx| {
                            chat.move_window(true, window, cx);
                            chat.draft_focus(window, cx).focus(window, cx);
                        });
                        window.activate_window();
                    });
                    if moved.is_err() {
                        shell.restore_popout(id, false, w, cx);
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    pub(super) fn popout_editor_stays_open(&self, cx: &mut App) -> bool {
        self.popouts
            .windows
            .values()
            .flatten()
            .any(|w| ThreadWindow::protect(*w, cx))
    }

    pub(super) fn restore_popout(
        &mut self,
        id: EntityId,
        close: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if close
            && let Some(Some(handle)) = self.popouts.windows.get(&id)
            && ThreadWindow::protect(*handle, cx)
        {
            return;
        }
        let Some(handle) = self.popouts.windows.remove(&id) else {
            return;
        };
        if close && let Some(handle) = handle {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
        if let Some(chat) = self
            .spaces
            .iter()
            .flat_map(|s| &s.threads)
            .find(|chat| chat.entity_id() == id)
        {
            chat.update(cx, |chat, cx| chat.move_window(false, w, cx));
            let space = &self.spaces[self.active];
            if space.page == Page::Chat
                && self.panel.is_none()
                && space.threads[space.selected] == *chat
            {
                self.focus_page(w, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn popout_placeholder(&self, chat: &Entity<Chat>, cx: &mut Context<Self>) -> Div {
        let chat = chat.clone();
        let id = chat.entity_id();
        let other = self.popouts.windows[&id];
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(12.))
            .child(if other.is_some() {
                "This thread is in another window."
            } else {
                "Opening thread window…"
            })
            .when_some(other, |content, handle| {
                content.child(
                    button("show-thread-window", "Show window")
                        .acts_on(id)
                        .on_click(move |_, _, cx| {
                            let _ = handle.update(cx, |_, window, _| window.activate_window());
                        }),
                )
            })
            .child(
                button("bring-thread-back", "Bring back here")
                    .quiet()
                    .acts_on(id)
                    .on_click(
                        cx.listener(move |shell, _, w, cx| {
                            shell.toggle_popout(chat.clone(), w, cx)
                        }),
                    ),
            )
    }
}

struct ThreadWindow {
    main: AnyWindowHandle,
    answer_down: Option<String>,
    editor: Option<Entity<Document>>,
    chat: Entity<Chat>,
    project: String,
    theme: Theme,
}

impl ThreadWindow {
    fn protect(handle: AnyWindowHandle, cx: &mut App) -> bool {
        handle
            .update(cx, |root, w, cx| {
                let Ok(root) = root.downcast::<gpui_component::Root>() else {
                    return false;
                };
                let view = root.read(cx).view().clone();
                view.downcast::<Self>()
                    .is_ok_and(|view| view.update(cx, |this, cx| this.keep_editor(w, cx)))
            })
            .unwrap_or(false)
    }

    fn keep_editor(&self, w: &mut Window, cx: &mut App) -> bool {
        let stays = self
            .editor
            .as_ref()
            .is_some_and(|editor| editor.update(cx, |doc, cx| doc.ask_to_close(w, cx)));
        if stays {
            w.activate_window();
        }
        stays
    }

    fn main_action<A: Action>(&self, action: &A, cx: &mut App) {
        let action = action.boxed_clone();
        let _ = self.main.update(cx, |_, window, cx| {
            window.activate_window();
            window.dispatch_action(action, cx);
        });
    }
}

impl ChatWindow for ThreadWindow {
    fn key_target(&self, _: &Window, _: &App) -> Option<Entity<Chat>> {
        self.editor.is_none().then(|| self.chat.clone())
    }

    fn held_key(&mut self) -> &mut Option<String> {
        &mut self.answer_down
    }

    fn submit_idle(&mut self, chat: &Entity<Chat>, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(prompt) = chat.read(cx).background_prompt(w, cx) {
            chat.update(cx, |chat, cx| chat.send_background(&prompt, w, cx));
        }
    }
}

impl Render for ThreadWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        ui::enter(self.theme);
        if let Some(editor) = &self.editor {
            return div()
                .size_full()
                .font_family(ui::text_font(cx))
                .text_color(ui::STRONG)
                .on_action(cx.listener(|this, _: &CloseWindow, w, cx| {
                    if !this.keep_editor(w, cx) {
                        w.remove_window();
                    }
                }))
                .child(editor.clone());
        }
        let announcements = self.chat.update(cx, |chat, cx| {
            let title = format!("{} — {}", chat.summary().title, self.project);
            chat.window_announcements(&self.project, &title, window, cx)
        });
        let root = div()
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(ui::CARD)
            .font_family(ui::text_font(cx))
            .text_color(ui::STRONG)
            .on_key_down(cx.listener(|this, key: &KeyDownEvent, w, cx| {
                this.chat.update(cx, |chat, cx| {
                    if key.keystroke.key == "escape" && !key.keystroke.modifiers.modified() {
                        if !chat.escape_tool(w, cx) && !chat.keeps_the_keys(w, cx) {
                            chat.draft_focus(w, cx).focus(w, cx);
                        }
                    } else {
                        chat.type_from_anywhere(key, w, cx);
                    }
                })
            }))
            .on_action(|_: &CloseWindow, w, _| w.remove_window())
            .on_action(cx.listener(|this, _: &PopOutThread, _, cx| {
                this.chat
                    .update(cx, |_, cx| cx.emit(crate::chat::MoveWindow))
            }))
            .on_action(cx.listener(|this, _: &ToggleTerminal, w, cx| {
                this.chat
                    .update(cx, |chat, cx| chat.open_tool(Tool::Terminal, w, cx))
            }))
            .on_action(cx.listener(|this, a: &LargerText, _, cx| this.main_action(a, cx)))
            .on_action(cx.listener(|this, a: &SmallerText, _, cx| this.main_action(a, cx)))
            .on_action(cx.listener(|this, a: &UsualTextSize, _, cx| this.main_action(a, cx)))
            .on_action(cx.listener(|this, a: &NewThread, _, cx| this.main_action(a, cx)))
            .on_action(cx.listener(|this, a: &OpenCommands, _, cx| this.main_action(a, cx)))
            .on_action(cx.listener(|this, a: &OpenSettings, _, cx| this.main_action(a, cx)))
            .on_action(cx.listener(|this, a: &super::OpenIssues, _, cx| this.main_action(a, cx)))
            .on_action(
                cx.listener(|this, a: &super::GitHubSettings, _, cx| this.main_action(a, cx)),
            )
            .child(self.chat.clone())
            .children(announcements);
        let root = Self::answer_keys(root, cx);
        let root = super::reading::reading_keys(root, cx);
        #[cfg(target_os = "macos")]
        let root = super::voice::popout_read_aloud(root, &self.chat);
        super::controls::composer_keys(root, cx)
    }
}

#[cfg(test)]
mod tests;
