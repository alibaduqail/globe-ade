use super::{
    EditSpace, NewThread, OpenMainChat, OpenSettings, Page, SettleThread, Shell, ToggleSidebar,
    ToggleThreads,
    board::{Place, Spot},
    shortcuts,
};
use crate::{
    chat::{Chat, Tool},
    palette::{Entry, Palette, Pick},
    press::{Fixed, Press},
};
use gpui::{prelude::*, *};
use std::path::PathBuf;

enum Destination {
    Space(PathBuf),
    Thread(Entity<Chat>),
    New,
    Talk(Spot),
    Threads,
    Add,
    Settings,
    Profile,
    Graph,
    Sidebar,
    Open(Tool),
    Changes,
    Settle,
}

pub(super) struct Commands {
    view: Entity<Palette>,
    actions: Vec<Destination>,
    chat: Entity<Chat>,
    previous: Option<FocusHandle>,
}

impl Shell {
    pub(super) fn toggle_commands(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.commands.is_some() {
            self.pick(&Pick::Cancel, window, cx);
            return;
        }
        self.close_finder(window, cx);
        let chat = self.focused_chat(window, cx);
        chat.update(cx, |chat, cx| chat.look_for_repository(cx));
        let current = chat.read(cx);
        let facts = current.summary();
        let mut items = vec![];
        let mut actions = vec![];
        let keys = |action: &dyn Action| format!("Action · {}", shortcuts::label(action, cx));
        let mut add = |title: &str, detail: &str, action: Destination| {
            items.push(Entry {
                title: title.into(),
                detail: detail.into(),
            });
            actions.push(action);
        };
        add("New thread", &keys(&NewThread), Destination::New);
        if self.host.apart() {
            let main = Destination::Talk(Spot::At(Place::Main));
            add("Main Chat", &keys(&OpenMainChat), main);
            add("Threads", &keys(&ToggleThreads), Destination::Threads);
            add(
                "Needs you",
                "Action · Every space",
                Destination::Talk(Spot::Needs),
            );
        }
        add("Add project", "Action", Destination::Add);
        add("Space profile", &keys(&EditSpace), Destination::Profile);
        add("Settings", &keys(&OpenSettings), Destination::Settings);
        add("Project graph", "Action", Destination::Graph);
        add(
            "Toggle sidebar",
            &keys(&ToggleSidebar),
            Destination::Sidebar,
        );
        let cwd = current.can_open_tool().then(|| current.working_directory());
        if cwd.is_some() {
            add(
                "Toggle terminal",
                "Action · Control + backtick",
                Destination::Open(Tool::Terminal),
            );
            add(
                "Run space commands",
                "Action · Setup, build and launch",
                Destination::Open(Tool::Run),
            );
            add("Browse files", "Action", Destination::Open(Tool::Files));
            if current.supports_github() {
                add(
                    "GitHub pull request",
                    "Action · CI checks and review comments",
                    Destination::Open(Tool::GitHub),
                );
            }
            if facts.branch.is_some() && !facts.busy {
                add("Review changes", "Action · Git", Destination::Changes);
            }
        }
        if facts.can_settle {
            let title = if facts.settled {
                "Reopen thread"
            } else {
                "Settle thread"
            };
            add(title, &keys(&SettleThread), Destination::Settle);
        }
        for space in &self.spaces {
            let name = space.project.name();
            add(
                &name,
                &format!("Space · {}", space.project.root.display()),
                Destination::Space(space.project.root.clone()),
            );
            for thread in &space.threads {
                let chat = thread.read(cx).summary();
                if chat.vacant || space.hides(thread.read(cx), cx) {
                    continue;
                }
                let kind = if chat.archived {
                    "Archived thread"
                } else if chat.settled {
                    "Settled thread"
                } else if chat.drafted {
                    "Draft"
                } else {
                    "Thread"
                };
                let branch = chat
                    .branch
                    .as_ref()
                    .map_or_else(String::new, |b| format!(" · {b}"));
                add(
                    &chat.title,
                    &format!("{kind} · {name}{branch}"),
                    Destination::Thread(thread.clone()),
                );
            }
        }
        let previous = window.focused(cx);
        let view = cx.new(|cx| Palette::new(items, cwd, window, cx));
        cx.subscribe_in(&view, window, |this, source, pick: &Pick, w, cx| {
            if this
                .commands
                .as_ref()
                .is_some_and(|cmd| &cmd.view == source)
            {
                this.pick(pick, w, cx);
            }
        })
        .detach();
        view.read(cx).focus_handle(cx).focus(window, cx);
        self.commands = Some(Commands {
            view,
            actions,
            chat,
            previous,
        });
        self.swipe = Default::default();
        cx.notify();
    }

    fn pick(&mut self, pick: &Pick, w: &mut Window, cx: &mut Context<Self>) {
        let Some(commands) = self.commands.take() else {
            return;
        };
        // Loading saved threads can replace the chat that had focus.
        let present = self.spaces[self.active].threads.contains(&commands.chat);
        if let Some(focus) = commands.previous.filter(|_| present) {
            focus.focus(w, cx);
        } else {
            self.focus_page(w, cx);
        }
        cx.notify();
        let action = match pick {
            Pick::Cancel => return,
            Pick::Index(index) => commands.actions.get(*index),
            Pick::File(_) => None,
        };
        match action {
            Some(Destination::New) => self.new_thread(w, cx),
            Some(Destination::Talk(spot)) => self.show_talk(*spot, w, cx),
            Some(Destination::Threads) => self.toggle_side(w, cx),
            Some(Destination::Add) => self.choose_folder(w, cx),
            Some(Destination::Settings) => self.open_settings(w, cx),
            Some(Destination::Profile) => self.open_profile(w, cx),
            Some(Destination::Graph) => self.show(Page::Graph, w, cx),
            Some(Destination::Sidebar) => self.toggle_sidebar(w, cx),
            Some(Destination::Space(path)) => {
                if let Some(i) = self.spaces.iter().position(|s| &s.project.root == path) {
                    self.switch(i, w, cx);
                }
            }
            Some(Destination::Thread(thread)) => {
                if let Some(i) = self
                    .spaces
                    .iter()
                    .position(|space| space.threads.contains(thread))
                {
                    self.switch(i, w, cx);
                    self.spaces[i].uncover(thread, cx);
                    self.select_thread(thread.entity_id(), w, cx);
                }
            }
            _ => {
                let space = &self.spaces[self.active];
                if !space
                    .panes(cx)
                    .iter()
                    .any(|i| space.threads[*i] == commands.chat)
                {
                    return;
                }
                self.show(Page::Chat, w, cx);
                commands.chat.update(cx, |chat, cx| match (action, pick) {
                    (Some(Destination::Open(tool)), _) => chat.open_tool(*tool, w, cx),
                    (Some(Destination::Changes), _) => chat.open_review(w, cx),
                    (Some(Destination::Settle), _) => chat.toggle_settled(cx),
                    (_, Pick::File(path)) => chat.open_file(path.clone(), w, cx),
                    _ => {}
                });
            }
        }
    }

    pub(super) fn command_overlay(&self, cx: &mut Context<Self>) -> Option<Div> {
        let commands = self.commands.as_ref()?;
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .id("dismiss-commands")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .bg(rgba(0x07070c88))
                        .acts_on(Fixed)
                        .on_click(cx.listener(|this, _, w, cx| this.pick(&Pick::Cancel, w, cx))),
                )
                .child(
                    div()
                        .occlude()
                        .w(px(580.))
                        .h(px(360.))
                        .shadow_lg()
                        .child(commands.view.clone()),
                ),
        )
    }
}
