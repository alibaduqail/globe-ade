use super::{
    EditSpace, ImportProjects, NewThread, NextWaiting, OpenMainChat, OpenSettings, Page,
    SettleThread, Shell, ShowShortcuts, ToggleSidebar, ToggleTerminal, ToggleThreads,
    board::{Place, Spot},
    reading::FindEverywhere,
    settings::Panel,
    shortcuts,
    status::{self, Mark},
};
use crate::{
    chat::{Chat, State, Tool},
    history::millis,
    palette::{Entry, Palette, Pick},
    press::{Fixed, Press},
};
use globe_engine::thread::Action as ThreadAction;
use gpui::{prelude::*, *};
use std::{cmp::Reverse, path::PathBuf, time::SystemTime};

enum Destination {
    Space(PathBuf),
    Thread(Entity<Chat>),
    New,
    Talk(Spot),
    Threads,
    Waiting,
    Recall,
    /// A project from nothing.
    Make,
    Add,
    Settings,
    Panel(Panel),
    Welcome,
    Profile,
    Graph,
    Sidebar,
    Open(Tool),
    Changes,
    /// Adds the thread's work to the project, after its question.
    Bring,
    /// A new thread that begins before the last message of this one.
    StartOver,
    Settle,
    Back,
    Model,
    ResumeQueue,
    EditQueued(usize),
    RemoveQueued(usize),
    Permissions,
    Pictures,
    Pin,
    Rename,
}

pub(super) struct Commands {
    view: Entity<Palette>,
    actions: Vec<Destination>,
    chat: Entity<Chat>,
    previous: Option<FocusHandle>,
}

impl Commands {
    /// What has been typed.
    pub(super) fn words(&self, cx: &App) -> String {
        self.view.read(cx).words(cx)
    }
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
            if self.has_board(self.active) {
                add("Threads", &keys(&ToggleThreads), Destination::Threads);
            }
            add(
                "Needs you",
                "Action · Every space",
                Destination::Talk(Spot::Needs),
            );
        }
        let news = self.spaces.iter().any(|space| !space.news(cx).is_empty());
        if self.needing(cx) > 0 || news || self.next_to_review(cx).is_some() {
            let title = "Next thread that needs you";
            add(title, &keys(&NextWaiting), Destination::Waiting);
        }
        let everywhere = keys(&FindEverywhere);
        add("Find in all threads", &everywhere, Destination::Recall);
        add("New project", "Action", Destination::Make);
        add("Open folder as project", "Action", Destination::Add);
        add("Edit space", &keys(&EditSpace), Destination::Profile);
        add("Settings", &keys(&OpenSettings), Destination::Settings);
        if !self.spaces[self.active].is_elsewhere() {
            add("Project graph", "Action", Destination::Graph);
        }
        let pages = [
            (Panel::Spaces, "Action · Settings".to_owned()),
            (Panel::Import, keys(&ImportProjects)),
            (Panel::Subscriptions, "Action · Settings".to_owned()),
            (Panel::Phone, "Action · Settings".to_owned()),
            (Panel::Usage, "Action · Settings".to_owned()),
            (Panel::Notifications, "Action · Settings".to_owned()),
            (Panel::Shortcuts, keys(&ShowShortcuts)),
        ];
        for (panel, detail) in pages {
            let title = panel.visible_title(self.connect.read(cx).is_set_up());
            add(title, &detail, Destination::Panel(panel));
        }
        let skills = "Action · Your own Claude Code setup";
        add(
            "Skills and commands",
            skills,
            Destination::Panel(Panel::Subscriptions),
        );
        add("Welcome to Globe", "Action", Destination::Welcome);
        add(
            "Toggle sidebar",
            &keys(&ToggleSidebar),
            Destination::Sidebar,
        );
        if current.tool_open(cx) || self.spaces[self.active].page == Page::Graph {
            add("Back to chat", "Action", Destination::Back);
        }
        let cwd = current
            .can_open_tool(cx)
            .then(|| current.working_directory());
        if cwd.is_some() {
            add(
                "Toggle terminal",
                &keys(&ToggleTerminal),
                Destination::Open(Tool::Terminal),
            );
            add(
                "Run commands",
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
            if current.reviewable() && !facts.busy && !current.reviewing(cx) {
                add("Review changes", "Action · Git", Destination::Changes);
            }
        }
        if current.shows_changes() {
            add("Review changes", "Action · Git", Destination::Changes);
        }
        if current.can_bring() {
            let detail = "Action · What this thread changed";
            add("Add to project", detail, Destination::Bring);
        }
        if current.last_prompt().is_some() {
            let detail = "Action · Same as a right click on it";
            add(
                "New thread from the last message",
                detail,
                Destination::StartOver,
            );
        }
        if current.can_settle() {
            let title = if facts.settled {
                "Reopen thread"
            } else {
                "Settle thread"
            };
            add(title, &keys(&SettleThread), Destination::Settle);
        }
        if current.can_resume_queue(cx) {
            add(
                "Resume queue",
                "Action · Messages that wait",
                Destination::ResumeQueue,
            );
        }
        if let Some(number) = current.first_queued() {
            if current.allows(&ThreadAction::HoldQueued(Some(number))) {
                add(
                    "Edit queued message",
                    "Action · The next one",
                    Destination::EditQueued(number),
                );
            }
            if current.allows(&ThreadAction::RemoveQueued(number)) {
                add(
                    "Remove queued message",
                    "Action · The next one",
                    Destination::RemoveQueued(number),
                );
            }
        }
        if current.can_open_tool(cx) {
            add("Choose model", "Action", Destination::Model);
        }
        if current.can_change_permissions(cx) {
            let modes = if current.allows(&ThreadAction::ChangePermissionsAtTheComputer(
                globe_core::runtime::Permissions::Plan,
            )) {
                "Action · Plan first, Manual, Allow edits, Auto or Bypass"
            } else {
                "Action · Manual, Auto or Bypass"
            };
            add("Choose permissions", modes, Destination::Permissions);
        }
        if current.can_open_tool(cx) {
            add("Add pictures or files", "Action", Destination::Pictures);
        }
        // An empty new thread has no row to pin.
        let preparing = matches!(facts.state, State::Preparing(_));
        if facts.open() && !preparing && !facts.vacant && current.allows(&ThreadAction::TogglePin) {
            let title = if facts.pinned { "Unpin" } else { "Pin" };
            add(&format!("{title} thread"), "Action", Destination::Pin);
        }
        if current.can_rename() {
            add("Rename thread", "Action", Destination::Rename);
        }
        let now = millis(SystemTime::now());
        // Equal matches keep this order: the space on screen, then the ones used last.
        let mut spaces: Vec<_> = (0..self.spaces.len()).collect();
        spaces.sort_by_key(|&i| (i != self.active, Reverse(self.spaces[i].project.used_ms)));
        for &i in &spaces {
            let space = &self.spaces[i];
            let twins = space.twins(cx);
            let name = space.project.name();
            let place = space.computer_name(cx).map_or_else(
                || crate::ui::path(&space.project.root),
                |computer| computer.to_string(),
            );
            add(
                &name,
                &format!("Space · {place}"),
                Destination::Space(space.project.root.clone()),
            );
            for (i, thread) in space.threads.iter().enumerate() {
                let chat = thread.read(cx).summary();
                if chat.vacant || space.hides(thread.read(cx), cx) {
                    continue;
                }
                let kind = if chat.settled {
                    "Settled thread"
                } else if chat.drafted {
                    "Draft"
                } else {
                    // Its line says that it holds unsent text.
                    let mark = Mark::of(&chat).filter(|mark| *mark != Mark::Draft);
                    mark.map_or("Thread", Mark::label)
                };
                let line = status::line(&chat, twins.get(&i), now, cx);
                add(
                    &chat.title,
                    &format!("{kind} · {name} · {line}"),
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

    /// Whether something covers the window that takes every key.
    pub(super) fn overlaid(&self) -> bool {
        self.commands.is_some() || self.recall.is_some()
    }

    /// For what takes the focus itself.
    pub(super) fn leave_overlays(&mut self, cx: &App) {
        self.commands = None;
        self.forget_recall(cx);
    }

    pub(super) fn close_commands(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.commands.is_some() {
            self.pick(&Pick::Cancel, window, cx);
        }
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
            Pick::Words(words) => return self.recall_for(words, w, cx),
        };
        match action {
            Some(Destination::New) => self.new_thread(w, cx),
            Some(Destination::Recall) => self.toggle_recall(w, cx),
            Some(Destination::Make) => {
                self.slide = None;
                self.welcome_step(super::welcome::Step::New, w, cx);
            }
            Some(Destination::Talk(spot)) => self.show_talk(*spot, w, cx),
            Some(Destination::Threads) => self.toggle_side(w, cx),
            Some(Destination::Add) => self.choose_folder(w, cx),
            Some(Destination::Settings) => self.open_settings(w, cx),
            Some(Destination::Panel(panel)) => self.open_panel(*panel, w, cx),
            Some(Destination::Welcome) => {
                self.slide = None;
                self.welcome_step(super::welcome::Step::Accounts, w, cx);
            }
            Some(Destination::Profile) => self.open_profile(w, cx),
            Some(Destination::Graph) => self.show(Page::Graph, w, cx),
            Some(Destination::Sidebar) => self.toggle_sidebar(w, cx),
            Some(Destination::Space(path)) => {
                if let Some(i) = self.spaces.iter().position(|s| &s.project.root == path) {
                    self.switch(i, w, cx);
                }
            }
            Some(Destination::Thread(thread)) => self.open_thread(thread, w, cx),
            Some(Destination::Waiting) => self.next_waiting(w, cx),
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
                    (Some(Destination::Bring), _) => chat.ask_to_bring(w, cx),
                    (Some(Destination::StartOver), _) => chat.start_over(cx),
                    (Some(Destination::Settle), _) => chat.toggle_settled(cx),
                    (Some(Destination::Back), _) => chat.leave_tool(w, cx),
                    (Some(Destination::Model), _) => chat.choose_model(w, cx),
                    (Some(Destination::ResumeQueue), _) => chat.resume_queue(w, cx),
                    (Some(&Destination::EditQueued(number)), _) => {
                        chat.rewrite_queued(number, w, cx);
                    }
                    (Some(&Destination::RemoveQueued(number)), _) => chat.remove_queued(number, cx),
                    (Some(Destination::Permissions), _) => chat.choose_permissions(w, cx),
                    (Some(Destination::Pictures), _) => chat.choose_pictures(w, cx),
                    (Some(Destination::Pin), _) => chat.toggle_pin(cx),
                    (Some(Destination::Rename), _) => chat.start_rename(w, cx),
                    (_, Pick::File(path)) => chat.open_file(path.clone(), None, w, cx),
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
