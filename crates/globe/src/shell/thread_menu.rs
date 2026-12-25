//! The menu a right click opens on a thread in the sidebar.
use super::Shell;
use crate::chat::{Chat, Summary};
use globe_engine::thread::Action;
use gpui::{prelude::*, *};
use gpui_component::menu::{PopupMenu, PopupMenuItem};

pub(super) struct ThreadMenu {
    view: Entity<PopupMenu>,
    position: Point<Pixels>,
    _closed: Subscription,
}

type Act = fn(&mut Shell, Entity<Chat>, &mut Window, &mut Context<Shell>);

impl Shell {
    pub(super) fn open_thread_menu(
        &mut self,
        thread: &Entity<Chat>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let space = &self.spaces[self.active];
        if !space.threads.contains(thread) {
            return;
        }
        let chat = thread.read(cx);
        // A thread on another computer can do less.
        let can_archive = chat.allows(&Action::ToggleArchive);
        let can_reopen = chat.allows(&Action::ToggleSettled);
        let can_rename = chat.allows(&Action::Rename(String::new()));
        let can_pin = chat.allows(&Action::TogglePin);
        let Summary {
            archived,
            pinned,
            busy,
            settled,
            can_settle,
            ..
        } = chat.summary();
        let any = can_archive || !archived && (can_rename || can_reopen || !settled);
        if !any {
            return;
        }
        let grouped = space.project.groups.members(chat.id()).is_some();
        let current = &space.threads[space.selected];
        let can_split = current != thread && current.read(cx).summary().open();
        let shell = cx.entity().downgrade();
        let thread = thread.clone();
        let item = move |title: &'static str, act: Act| {
            let (shell, thread) = (shell.clone(), thread.clone());
            PopupMenuItem::new(title).on_click(move |_, window, cx| {
                let _ = shell.update(cx, |shell, cx| act(shell, thread.clone(), window, cx));
            })
        };
        let archive: Act = |_, thread, window, cx| {
            thread.update(cx, |chat, cx| chat.toggle_archive(window, cx));
        };
        let settle: Act = |_, thread, _, cx| {
            thread.update(cx, |chat, cx| chat.toggle_settled(cx));
        };
        let rename: Act = |shell, thread, window, cx| {
            shell.select_thread(thread.entity_id(), window, cx);
            thread.update(cx, |chat, cx| chat.start_rename(window, cx));
        };
        let focus = window.focused(cx).unwrap_or_else(|| self.focus.clone());
        let view = PopupMenu::build(window, cx, |menu, _, _| {
            // Closing the menu gives the focus back.
            let menu = menu.action_context(focus);
            if archived {
                return menu.item(item("Restore", archive));
            }
            if settled {
                return menu
                    .when(can_reopen, |menu| {
                        menu.item(item("Reopen", settle).disabled(!can_settle))
                    })
                    .when(can_rename, |menu| menu.item(item("Rename…", rename)))
                    .when(can_archive, |menu| {
                        menu.separator()
                            .item(item("Archive", archive).disabled(busy))
                    });
            }
            let menu = if grouped {
                menu.item(item(
                    "Remove from split view",
                    |shell, thread, window, cx| {
                        shell.detach_thread(thread.entity_id(), window, cx);
                    },
                ))
            } else {
                menu.item(
                    item("Open in split view", |shell, thread, window, cx| {
                        shell.split_with_current(thread.entity_id(), window, cx);
                    })
                    .disabled(!can_split),
                )
            };
            menu.when(can_pin || can_rename, PopupMenu::separator)
                .when(can_pin, |menu| {
                    menu.item(item(
                        if pinned { "Unpin" } else { "Pin" },
                        |_, thread, _, cx| thread.update(cx, |chat, cx| chat.toggle_pin(cx)),
                    ))
                })
                .when(can_rename, |menu| menu.item(item("Rename…", rename)))
                .when(can_reopen || can_archive, PopupMenu::separator)
                .when(can_reopen, |menu| {
                    menu.item(item("Settle", settle).disabled(!can_settle))
                })
                .when(can_archive, |menu| {
                    menu.item(item("Archive", archive).disabled(busy))
                })
        });
        let closed = cx.subscribe_in(&view, window, |this, view, _: &DismissEvent, _, cx| {
            if this.thread_menu.as_ref().is_some_and(|m| &m.view == view) {
                this.thread_menu = None;
                cx.notify();
            }
        });
        view.focus_handle(cx).focus(window, cx);
        self.thread_menu = Some(ThreadMenu {
            view,
            position,
            _closed: closed,
        });
        cx.notify();
    }

    pub(super) fn thread_menu_view(&self) -> Option<impl IntoElement + use<>> {
        let menu = self.thread_menu.as_ref()?;
        Some(
            deferred(
                anchored()
                    .position(menu.position)
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        div()
                            .debug_selector(|| "thread-menu".into())
                            .child(menu.view.clone()),
                    ),
            )
            .with_priority(1),
        )
    }
}
