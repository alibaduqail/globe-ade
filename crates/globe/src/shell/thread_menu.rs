//! The menu a right click opens on a thread in the sidebar.
use super::Shell;
use crate::chat::{Chat, Summary, organization};
use gpui::{prelude::*, *};
use gpui_component::menu::{PopupMenu, PopupMenuItem};

pub(super) struct ThreadMenu {
    view: Entity<PopupMenu>,
    position: Point<Pixels>,
    _closed: Subscription,
}

type Act = fn(&mut Shell, Entity<Chat>, &mut Window, &mut Context<Shell>);

enum MenuAction {
    Shell(Act),
    Organize(organization::Choice),
}

impl Shell {
    pub(super) fn open_thread_menu(
        &mut self,
        thread: &Entity<Chat>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(space) = self
            .spaces
            .iter()
            .find(|space| space.threads.contains(thread))
        else {
            return;
        };
        let chat = thread.read(cx);
        let summary = chat.summary();
        let offer_copy = self.can_copy_thread(&summary);
        let popout = self.popouts.enabled && summary.open();
        let in_window = self.popped(thread);
        let Summary {
            pinned,
            settled,
            can_settle,
            visibility,
            ..
        } = summary;
        let parent = chat.begun_from().is_some();
        let grouped = space.project.groups.members(chat.id()).is_some();
        let current = &space.threads[space.selected];
        let can_split = space.id() == self.spaces[self.active].id()
            && current != thread
            && current.read(cx).summary().open();
        let shell = cx.entity().downgrade();
        let choices = organization::choices(chat, &summary, cx);
        let thread = thread.clone();
        let operation = move |title: &'static str, action: MenuAction| {
            let (shell, thread) = (shell.clone(), thread.clone());
            PopupMenuItem::new(title).on_click(move |_, window, cx| {
                let _ = shell.update(cx, |shell, cx| {
                    if !shell
                        .spaces
                        .iter()
                        .any(|space| space.threads.contains(&thread))
                    {
                        return;
                    }
                    // A remote client can pin or settle this thread while its menu is open.
                    let current = thread.read(cx).summary();
                    if current.pinned != pinned
                        || current.settled != settled
                        || current.visibility != visibility
                    {
                        return;
                    }
                    match &action {
                        MenuAction::Shell(act) => act(shell, thread.clone(), window, cx),
                        MenuAction::Organize(choice) => {
                            thread.update(cx, |chat, cx| (choice.act)(chat, window, cx));
                        }
                    }
                });
            })
        };
        let item = |title, act| operation(title, MenuAction::Shell(act));
        let organize = |mut menu: PopupMenu| {
            for choice in choices {
                menu = menu.item(operation(choice.title, MenuAction::Organize(choice)));
            }
            menu
        };
        let settle: Act = |_, thread, _, cx| {
            thread.update(cx, |chat, cx| chat.toggle_settled(cx));
        };
        let rename: Act = |shell, thread, window, cx| {
            shell.open_thread(&thread, window, cx);
            thread.update(cx, |chat, cx| chat.start_rename(window, cx));
        };
        let focus = window.focused(cx).unwrap_or_else(|| self.focus.clone());
        let view = PopupMenu::build(window, cx, |menu, _, _| {
            // Closing the menu gives the focus back.
            let menu = menu.action_context(focus);
            if visibility.snoozed() {
                return organize(menu).item(item("Rename…", rename));
            }
            if settled {
                return organize(menu.item(item("Reopen", settle).disabled(!can_settle)))
                    .item(item("Rename…", rename));
            }
            let menu = if popout {
                menu.item(item(
                    if in_window {
                        "Bring back here"
                    } else {
                        "Pop out into window"
                    },
                    Self::toggle_popout,
                ))
            } else {
                menu
            };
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
            let menu = match parent {
                true => menu.item(item(
                    "Open the thread this began from",
                    |shell, thread, window, cx| {
                        shell.open_parent(&thread, window, cx);
                    },
                )),
                false => menu,
            };
            let menu = menu.separator().item(item(
                if pinned { "Unpin" } else { "Pin" },
                |_, thread, _, cx| thread.update(cx, |chat, cx| chat.toggle_pin(cx)),
            ));
            let menu = if offer_copy {
                menu.item(item("Copy to server…", Self::review_copy))
            } else {
                menu
            };
            organize(menu)
                .item(item("Rename…", rename))
                .separator()
                .item(item("Settle", settle).disabled(!can_settle))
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
