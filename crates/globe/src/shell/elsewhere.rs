//! The spaces of the user's other computers, beside those of this one. Globe
//! Connect says which computers there are. Each has an engine of its own, which
//! holds copies of its threads. Nothing here waits for any of them.
//!
//! `docs/other-computers.md` says what works on such a thread.

use super::{Page, Shell, Space};
use crate::{
    chat::{Chat, Home},
    computer::Computer,
    history::Record,
    spaces::{Elsewhere, Profile, Project},
    theme::Theme,
};
use globe_connect::list::Kind;
use globe_engine::engine::{self, Engine, Far, Feed, Reach};
use globe_host::connect::State;
use gpui::{prelude::*, *};
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
};

#[derive(Default)]
pub(super) struct Others {
    pub computers: Vec<Entity<Computer>>,
    /// What this computer remembers of their spaces, also of those of a
    /// computer that is off.
    pub kept: Vec<Elsewhere>,
    /// The chats on screen that are kept up to date.
    pub looked_at: Vec<Entity<Chat>>,
}

impl Space {
    pub(super) fn home(&self) -> Home {
        Home {
            environment: self.environment.clone(),
            graph: self.graph.clone(),
            computer: self.computer.clone(),
        }
    }

    pub(super) fn is_elsewhere(&self) -> bool {
        self.computer.is_some()
    }

    /// The name of the computer it is on, unless that is this one.
    pub(super) fn computer_name(&self, cx: &App) -> Option<SharedString> {
        Some(self.computer.as_ref()?.read(cx).name.clone())
    }

    /// Whether its threads show what they do now.
    pub(super) fn is_reached(&self, cx: &App) -> bool {
        let computer = self.computer.as_ref();
        computer.is_none_or(|computer| computer.read(cx).is_reached())
    }

    fn is_of(&self, computer: &Entity<Computer>) -> bool {
        self.computer.as_ref() == Some(computer)
    }
}

impl Shell {
    /// How many spaces are on this computer. They come before the others.
    pub(super) fn own_spaces(&self) -> usize {
        self.spaces.partition_point(|space| !space.is_elsewhere())
    }

    /// Whether this window tells what happens in the space. Another computer
    /// tells it on its own screen, but a server has none.
    pub(super) fn speaks_for(&self, space: &Space, cx: &App) -> bool {
        let Some(computer) = &space.computer else {
            return true;
        };
        let id = &computer.read(cx).id;
        let mut devices = self.connect.read(cx).status().devices.iter();
        devices.any(|device| device.id == *id && device.kind == Kind::Server)
    }

    /// The space of this computer that a window opens with next time.
    pub(super) fn own_active(&self) -> usize {
        let own = self.own_spaces();
        if self.active < own {
            return self.active;
        }
        let used = |i: &usize| self.spaces[*i].project.used_ms;
        (0..own).max_by_key(used).unwrap_or(0)
    }

    /// Makes an engine for each computer of Globe Connect, and ends those of
    /// the ones that left.
    pub(super) fn follow_computers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let status = self.connect.read(cx).status();
        let on = status.state == State::On;
        let switched_off = status.state == State::Off;
        let joined = matches!(
            status.state,
            State::On | State::Off | State::Connecting | State::Trouble { .. }
        );
        let whole = status.devices.iter().any(|device| device.this);
        let mut names = HashMap::new();
        let mut wanted = Vec::new();
        for device in &status.devices {
            if device.this
                || device.removing
                || !matches!(device.kind, Kind::Computer | Kind::Server)
            {
                continue;
            }
            let name = match device.name.trim() {
                "" => "Computer",
                name => name,
            };
            let count = names.entry(name.to_owned()).or_insert(0);
            *count += 1;
            let name: SharedString = match count {
                1 => name.to_owned().into(),
                count => format!("{name} ({count})").into(),
            };
            wanted.push((device.id.clone(), name, device.online));
        }
        for computer in self.others.computers.clone() {
            let found = wanted.iter().find(|(id, ..)| *id == computer.read(cx).id);
            computer.update(cx, |computer, cx| {
                let came = on && !computer.connected;
                computer.connected = on;
                computer.switched_off = switched_off;
                if let Some((_, name, online)) = found {
                    let came = came || *online && !computer.online;
                    computer.name = name.clone();
                    computer.online = *online;
                    if came && !computer.gone {
                        computer.engine.retry();
                    }
                } else if (whole || !joined) && !computer.gone {
                    computer.gone = true;
                    // It waits for the disk.
                    let engine = computer.engine.clone();
                    cx.background_spawn(async move { engine.shutdown() })
                        .detach();
                }
                cx.notify();
            });
        }
        // Before the first report about the devices, nothing is known of them.
        if whole {
            let known: HashSet<_> = wanted.iter().map(|(id, ..)| id.clone()).collect();
            self.others
                .kept
                .retain(|kept| known.contains(&kept.computer));
        }
        self.sweep(cx);
        for (id, name, online) in &wanted {
            // One that left and came back starts again once its old spaces are
            // off the screen, because two engines can't share a folder.
            let computers = &self.others.computers;
            if !computers.iter().any(|known| known.read(cx).id == *id) {
                self.open_computer(id, name.clone(), (on, *online), window, cx);
            }
        }
        let order = |computer: &Entity<Computer>| {
            let id = &computer.read(cx).id;
            let at = wanted.iter().position(|(wanted, ..)| wanted == id);
            at.unwrap_or(usize::MAX)
        };
        self.others.computers.sort_by_key(order);
        self.arrange(cx);
    }

    fn open_computer(
        &mut self,
        id: &str,
        name: SharedString,
        (connected, online): (bool, bool),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let switched_off = self.connect.read(cx).status().state == State::Off;
        let Some((auth, dial, folder)) = self.host.other(id) else {
            return;
        };
        let engine = Engine::far(engine::Computer {
            id: id.into(),
            name: name.to_string(),
            auth,
            dial,
            folder,
        });
        // Before anything is read, so that nothing is missed in between.
        let feed = engine.feed();
        let computer = cx.new(|_| Computer::new(id.into(), name, engine));
        cx.observe(&computer, |_, _, cx| cx.notify()).detach();
        let known = computer.downgrade();
        let following = cx.spawn_in(window, async move |this, cx| {
            while let Ok(told) = feed.recv().await {
                let heard = this.update_in(cx, |shell, window, cx| {
                    if let Some(computer) = known.upgrade() {
                        shell.hear_computer(&computer, told, window, cx);
                    }
                });
                if heard.is_err() {
                    break;
                }
            }
        });
        computer.update(cx, |computer, cx| {
            computer.following = following;
            computer.connected = connected;
            computer.switched_off = switched_off;
            computer.online = online;
            computer.hear_reach(cx);
        });
        self.others.computers.push(computer);
    }

    fn hear_computer(
        &mut self,
        computer: &Entity<Computer>,
        told: Feed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if computer.read(cx).gone {
            return;
        }
        match told {
            Feed::Thread(id) => {
                let Some((_, chat)) = self.chat_of(computer, &id, cx) else {
                    return;
                };
                chat.update(cx, |_, cx| cx.notify());
                if !chat.read(cx).summary().open() {
                    self.remove_closed_member(&chat, window, cx);
                }
            }
            Feed::Created(thread) => self.show_created(&thread, window, cx),
            Feed::Far(Far::Reach) => computer.update(cx, Computer::hear_reach),
            Feed::Far(Far::List) => self.list_computer(computer, window, cx),
            Feed::Far(Far::Models) => computer.update(cx, |computer, cx| {
                computer.catalog = computer.engine.models();
                cx.notify();
            }),
            Feed::Far(Far::Gone(id)) => {
                if let Some((index, chat)) = self.chat_of(computer, &id, cx) {
                    chat.update(cx, |chat, cx| chat.lose(true, cx));
                    self.clear_lost(index, window, cx);
                    cx.notify();
                }
            }
            // Globe Connect has the keys, there is no link to a host, and another
            // computer doesn't say what is used of its plan.
            Feed::Far(Far::Paired { .. }) | Feed::Lost | Feed::Host(_) | Feed::Limits(..) => {}
        }
    }

    fn chat_of(
        &self,
        computer: &Entity<Computer>,
        id: &str,
        cx: &App,
    ) -> Option<(usize, Entity<Chat>)> {
        let spaces = self.spaces.iter().enumerate();
        spaces
            .filter(|(_, space)| space.is_of(computer))
            .find_map(|(i, space)| {
                let mut chats = space.threads.iter();
                let chat = chats.find(|chat| {
                    let chat = chat.read(cx);
                    chat.id() == id && !chat.is_lost()
                });
                Some((i, chat?.clone()))
            })
    }

    /// Has the spaces and threads of a computer be what it says they are.
    fn list_computer(
        &mut self,
        computer: &Entity<Computer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let engine = computer.read(cx).engine.clone();
        let list = engine.watch_threads();
        let roots: HashSet<_> = list.spaces.iter().map(|space| space.root.clone()).collect();
        for space in &mut self.spaces {
            if space.is_of(computer) {
                space.lost = !roots.contains(&space.project.root);
                for chat in &space.threads {
                    // The computer says itself which of its threads are gone.
                    if chat.read(cx).is_only_here() {
                        chat.update(cx, |chat, cx| chat.lose(space.lost, cx));
                    }
                }
            }
        }
        for space in &list.spaces {
            let root = &space.root;
            let found = self.spaces.iter().position(|s| s.project.root == *root);
            let index = match found {
                Some(index) => {
                    self.refresh_space(index, space, cx);
                    index
                }
                None => self.insert_elsewhere(computer, space, window, cx),
            };
            let known: HashSet<_> = self.spaces[index]
                .threads
                .iter()
                .map(|chat| chat.read(cx))
                .filter(|chat| !chat.is_lost())
                .map(|chat| chat.id().to_owned())
                .collect();
            let id = space.id();
            let mut new: Vec<_> = list
                .threads
                .iter()
                .filter(|one| one.space == id && !one.summary.vacant && !known.contains(&one.id))
                .collect();
            new.sort_by_key(|one| Reverse(one.active_ms));
            let used = new.first().map_or(0, |one| one.active_ms);
            let records: Vec<_> = new
                .iter()
                .filter_map(|one| Some(engine.thread(&one.id)?.record()))
                .collect();
            if !records.is_empty() {
                self.show_threads(index, records, used, window, cx);
            }
        }
        if engine.reach() == Some(Reach::Connected) {
            let id = &computer.read(cx).id;
            let kept = &mut self.others.kept;
            kept.retain(|kept| kept.computer != *id || roots.contains(&kept.root));
        }
        self.arrange(cx);
        self.sweep(cx);
        cx.notify();
    }

    fn insert_elsewhere(
        &mut self,
        computer: &Entity<Computer>,
        space: &engine::Space,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        let kept = &mut self.others.kept;
        let found = kept.iter().position(|kept| kept.root == space.root);
        let at = found.unwrap_or_else(|| {
            kept.push(Elsewhere {
                computer: computer.read(cx).id.clone(),
                root: space.root.clone(),
                last_thread: None,
                groups: Default::default(),
                used_ms: 0,
            });
            kept.len() - 1
        });
        let kept = kept[at].clone();
        let project = Project {
            root: space.root.clone(),
            theme: Theme::of_colors(space.colors),
            profile: profile(space),
            last_thread: kept.last_thread,
            groups: kept.groups,
            used_ms: kept.used_ms,
            seen: 0,
            instructions: None,
            drafts: Default::default(),
        };
        self.insert(project, Some(computer.clone()), window, cx);
        self.spaces.len() - 1
    }

    /// Takes over what the other computer changed about a space.
    fn refresh_space(&mut self, index: usize, now: &engine::Space, cx: &mut Context<Self>) {
        let space = &mut self.spaces[index];
        let profile = profile(now);
        if space.project.profile.model != profile.model {
            for chat in &space.threads {
                chat.update(cx, |chat, cx| {
                    chat.set_space_default(profile.model.clone(), cx);
                });
            }
        }
        space.project.profile = profile;
        let theme = Theme::of_colors(now.colors);
        if space.project.theme != theme {
            space.project.theme = theme;
            space.graph.update(cx, |graph, cx| {
                graph.theme = theme;
                cx.notify();
            });
        }
    }

    /// Puts the spaces of this computer first, in the order the user gave them,
    /// and then those of each other one in its order. What is on screen stays.
    pub(super) fn arrange(&mut self, cx: &App) {
        if self.own_spaces() == self.spaces.len() {
            return;
        }
        let active = self.spaces[self.active].id();
        let from = self
            .slide
            .as_ref()
            .map(|slide| self.spaces[slide.from].id());
        let mut order = HashMap::new();
        for (rank, computer) in self.others.computers.iter().enumerate() {
            for (at, space) in computer.read(cx).engine.spaces().into_iter().enumerate() {
                order.insert(space.root, (rank, at));
            }
        }
        let computers = &self.others.computers;
        self.spaces.sort_by_cached_key(|space| {
            let computer = space.computer.as_ref()?;
            let rank = computers.iter().position(|known| known == computer);
            let place = order.get(&space.project.root).copied();
            Some(place.unwrap_or((rank.unwrap_or(usize::MAX), usize::MAX)))
        });
        self.active = self.find(active).unwrap_or(0);
        if let (Some(slide), Some(from)) = (&mut self.slide, from) {
            let spaces = &mut self.spaces.iter();
            slide.from = spaces.position(|space| space.id() == from).unwrap_or(0);
        }
    }

    /// Forgets the spaces that their computer no longer has, or that went with
    /// it. The one on screen stays until the user leaves it, and one with unsent
    /// text until that is cleared.
    pub(super) fn sweep(&mut self, cx: &mut Context<Self>) {
        let mut at = self.own_spaces();
        while at < self.spaces.len() {
            let space = &self.spaces[at];
            let computer = space.computer.as_ref();
            let gone = space.lost || computer.is_some_and(|computer| computer.read(cx).gone);
            let has_text = |chat: &Entity<Chat>| chat.read(cx).has_text(cx);
            if !gone || at == self.active || space.threads.iter().any(has_text) {
                at += 1;
                continue;
            }
            self.spaces.remove(at).shutdown(cx);
            self.active -= usize::from(at < self.active);
            self.slide = self.slide.take().filter(|slide| slide.from != at);
            if let Some(slide) = &mut self.slide {
                slide.from -= usize::from(at < slide.from);
            }
        }
        let spaces = &self.spaces;
        self.others.computers.retain(|computer| {
            !computer.read(cx).gone || spaces.iter().any(|space| space.is_of(computer))
        });
    }

    /// Takes the threads off the list that their computer no longer has. One on
    /// screen stays until the user leaves it, and one with unsent text until
    /// that is cleared.
    pub(super) fn clear_lost(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let space = &self.spaces[index];
        if !space.is_elsewhere() {
            return;
        }
        let seen = match index == self.active {
            true => space.panes(cx),
            false => Vec::new(),
        };
        let chats = space.threads.iter().enumerate();
        let gone: Vec<_> = chats
            .filter(|(i, chat)| {
                let chat = chat.read(cx);
                chat.is_lost() && !chat.has_text(cx) && !seen.contains(i)
            })
            .map(|(_, chat)| chat.clone())
            .collect();
        if gone.is_empty() {
            return;
        }
        let selected = space.threads[space.selected].clone();
        let space = &mut self.spaces[index];
        for chat in &gone {
            space.project.groups.detach(chat.read(cx).id());
            chat.update(cx, |chat, _| chat.shutdown());
        }
        space.threads.retain(|chat| !gone.contains(chat));
        let threads = &space.threads;
        let open = |chat: &Entity<Chat>| chat.read(cx).summary().open();
        let next = threads.iter().position(|chat| *chat == selected);
        if let Some(next) = next.or_else(|| threads.iter().position(open)) {
            space.selected = next;
            return;
        }
        let space = &self.spaces[index];
        let record = Record::new(space.project.root.clone());
        let chat = self.chat(record, &space.project, space.home(), window, cx);
        self.spaces[index].threads.insert(0, chat);
        self.spaces[index].selected = 0;
    }

    /// Has the copies on screen kept up to date, and no others.
    pub(super) fn look(&mut self, cx: &mut Context<Self>) {
        let space = &self.spaces[self.active];
        let covered = self.panel.is_some() || self.welcome.is_some() || self.importing.is_some();
        let seen = match space.is_elsewhere() && space.page == Page::Chat && !covered {
            true => space.panes(cx),
            false => Vec::new(),
        };
        let seen: Vec<_> = seen.iter().map(|i| space.threads[*i].clone()).collect();
        if seen == self.others.looked_at {
            return;
        }
        for chat in &seen {
            chat.update(cx, |chat, _| chat.look(true));
        }
        for chat in std::mem::replace(&mut self.others.looked_at, seen) {
            if !self.others.looked_at.contains(&chat) {
                chat.update(cx, |chat, _| chat.look(false));
            }
        }
    }

    /// What this computer saves about the spaces of the others.
    pub(super) fn keep_elsewhere(&mut self) {
        for space in self.spaces.iter().filter(|space| space.is_elsewhere()) {
            let project = &space.project;
            let kept = &mut self.others.kept;
            if let Some(kept) = kept.iter_mut().find(|kept| kept.root == project.root) {
                kept.last_thread.clone_from(&project.last_thread);
                kept.groups.clone_from(&project.groups);
                kept.used_ms = project.used_ms;
            }
        }
    }

    /// Ends every connection, once unsent text is saved. The agents go on.
    pub(super) fn leave_computers(&self, cx: &App) {
        for computer in &self.others.computers {
            computer.read(cx).engine.shutdown();
        }
    }
}

fn profile(space: &engine::Space) -> Profile {
    Profile {
        name: space.name.clone(),
        symbol: space.symbol.clone(),
        model: space.model.clone(),
        permissions: Default::default(),
        environment: Default::default(),
        team: None,
    }
}

#[cfg(test)]
#[cfg(target_os = "macos")]
mod pictures;
