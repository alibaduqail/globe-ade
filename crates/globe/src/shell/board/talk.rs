//! What the shell does with the boards of its spaces: it hears for them, opens
//! Main Chat over the active space, and knows which place is on screen.
use super::{
    Board, Place,
    channel::{Channel, Go, Typed},
};
use crate::{
    chat::instructions::Instruct,
    shell::{Origin, Page, Shell},
    spaces::Project,
};
use globe_core::instructions;
use globe_engine::{
    board::{Say, Told},
    engine::space_id,
};
use gpui::{prelude::*, *};

/// What Main Chat shows of the active space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::shell) enum Spot {
    /// What waits for the user, in every space.
    Needs,
    At(Place),
}

impl Shell {
    /// A board belongs to a local project and runs on its host.
    pub(in crate::shell) fn has_board(&self, index: usize) -> bool {
        self.host.apart() && !self.placeholder && self.spaces[index].origin == Origin::Project
    }

    pub(in crate::shell) fn board(
        &self,
        project: &Project,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Board> {
        let board = Board::new(
            self.engine.clone(),
            space_id(&project.root),
            project.team(),
            self.board_name.clone(),
            project.profile.board.seen,
        );
        let board = cx.new(|_| board);
        cx.observe_in(&board, window, Self::board_changed).detach();
        board
    }

    pub(in crate::shell) fn hear_board(&mut self, told: Told, cx: &mut Context<Self>) {
        let id = match &told {
            Told::Cloud { space, .. }
            | Told::Board { space, .. }
            | Told::Chunk { space, .. }
            | Told::Cleared { space }
            | Told::Entry { space, .. }
            | Told::Memory { space, .. }
            | Told::Refused { space, .. } => space,
            Told::Name { name, problem } => {
                if problem.is_none() {
                    self.board_name = name.clone().unwrap_or_default();
                    self.share_teams(cx);
                } else {
                    self.error = Some("That board name is unavailable");
                }
                cx.notify();
                return;
            }
        };
        let Some(index) = self.spaces.iter().position(|s| s.board.read(cx).is(id)) else {
            return;
        };
        let space = &mut self.spaces[index];
        let cleared = matches!(told, Told::Cleared { .. });
        let cloud = matches!(told, Told::Cloud { .. });
        space.board.update(cx, |board, cx| board.hear(told, cx));
        // A device-wide disconnect applies immediately. An absent status can
        // also mean an unreadable host file, so only act on an explicit removal.
        if cloud && let Some(team) = &mut space.project.profile.board.team {
            let before = team.cloud.len();
            let board = space.board.read(cx);
            team.cloud
                .retain(|seat| board.cloud_status(seat).is_none_or(|s| !s.removing));
            if before != team.cloud.len() {
                self.share_teams(cx);
                self.save();
                cx.notify();
                return;
            }
        }
        if cleared {
            space.project.profile.board.seen = 0;
            space
                .project
                .profile
                .board
                .drafts
                .retain(|key, _| *key == 0);
            space.places.retain(|place, _| *place == Place::Main);
            if matches!(space.page, Page::Board(Spot::At(Place::Task(_)))) {
                space.page = Page::Board(Spot::At(Place::Main));
            }
            if let Some(channel) = space.places.get(&Place::Main) {
                channel.update(cx, |channel, cx| channel.reset(cx));
            } else if matches!(space.page, Page::Board(Spot::At(Place::Main))) {
                space.page = Page::Chat;
            }
            self.needs.clear();
            self.save();
            cx.notify();
        }
    }

    pub(in crate::shell) fn board_username(&self, name: Option<String>) {
        let ask = globe_host::Ask::Board(Box::new(Say::Name(name)));
        if let Ok(ask) = serde_json::to_value(ask) {
            self.engine.ask_host(ask);
        }
    }

    pub(in crate::shell) fn link_boards(&mut self, cx: &mut Context<Self>) {
        self.board_username(None);
        for (index, space) in self.spaces.iter().enumerate() {
            if self.has_board(index) && space.project.profile.board.opened {
                self.host.pending_boards.insert(space.id());
            }
        }
        self.link_saved_boards(cx);
    }

    pub(in crate::shell) fn link_saved_boards(&mut self, cx: &mut Context<Self>) {
        if self.host.pending_boards.is_empty() {
            return;
        }
        // The greeting includes only the last confirmed projects. A project
        // opened offline becomes visible to the board service after a save.
        let saved = self.engine.spaces();
        self.host.pending_boards.retain(|id| {
            let Some(space) = self.spaces.iter().find(|s| s.id() == *id) else {
                return false;
            };
            if !saved.iter().any(|known| known.root == space.project.root) {
                return true;
            }
            space.board.update(cx, |board, _| board.link());
            false
        });
    }

    pub(in crate::shell) fn enable_board(&mut self, index: usize, cx: &mut Context<Self>) {
        if !self.has_board(index) {
            return;
        }
        let project = &mut self.spaces[index].project;
        if !project.profile.board.opened || project.profile.board.team.is_none() {
            // Changing the ordinary chat default must not redirect an active board.
            project.profile.board.team = Some(project.team());
            project.profile.board.opened = true;
            self.save();
        }
        let space = &self.spaces[index];
        if !space.board.read(cx).online() {
            self.host.pending_boards.insert(space.id());
            self.link_saved_boards(cx);
        }
    }

    pub(in crate::shell) fn share_teams(&self, cx: &mut Context<Self>) {
        for space in &self.spaces {
            let team = space.project.team();
            space
                .board
                .update(cx, |board, cx| board.set_team(team, &self.board_name, cx));
        }
    }

    fn board_changed(&mut self, board: Entity<Board>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(i) = self.spaces.iter().position(|space| space.board == board) else {
            return;
        };
        let glance = board.read(cx).glance();
        let space = &mut self.spaces[i];
        let changed = space.glance != glance;
        space.glance = glance;
        if changed || matches!(space.page, Page::Board(_)) {
            space.column.update(cx, |_, cx| cx.notify());
        }
        if changed {
            self.switcher.update(cx, |_, cx| cx.notify());
        }
        if matches!(self.spaces[self.active].page, Page::Board(Spot::Needs)) {
            self.needs.pane.update(cx, |_, cx| cx.notify());
        }
        if i == self.active {
            self.look_at_board(window, cx);
        }
    }

    /// The view of a place. Its unsent text is saved with the space.
    pub(in crate::shell) fn channel(
        &mut self,
        index: usize,
        place: Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Channel> {
        let space = &self.spaces[index];
        if let Some(channel) = space.places.get(&place) {
            return channel.clone();
        }
        let board = space.board.clone();
        let key = match place {
            Place::Main => 0,
            Place::Task(id) => id.0,
        };
        let unsent = space
            .project
            .profile
            .board
            .drafts
            .get(&key)
            .cloned()
            .unwrap_or_default();
        let channel = cx.new(|cx| Channel::new(board, place, unsent, window, cx));
        cx.subscribe_in(&channel, window, |shell, _, go: &Go, window, cx| {
            shell.follow(go, window, cx);
        })
        .detach();
        cx.subscribe(&channel, |shell, channel, Instruct(answer), cx| {
            if let Some(space) = shell.space_of(&channel) {
                shell.set_instructions(space, Some(*answer), cx);
            }
        })
        .detach();
        cx.subscribe(&channel, move |shell, channel, Typed(text), cx| {
            if let Some(space) = shell.space_of(&channel) {
                let drafts = &mut shell.spaces[space].project.profile.board.drafts;
                match text.is_empty() {
                    true => drafts.remove(&key),
                    false => drafts.insert(key, text.clone()),
                };
                shell.board_save = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(250))
                        .await;
                    let _ = this.update(cx, |shell, _| shell.save());
                }));
            }
        })
        .detach();
        self.spaces[index].places.insert(place, channel.clone());
        channel
    }

    fn space_of(&self, channel: &Entity<Channel>) -> Option<usize> {
        let mut spaces = self.spaces.iter();
        spaces.position(|space| space.places.values().any(|c| c == channel))
    }

    /// The place of the active space that is on screen.
    fn place(&self) -> Option<Place> {
        match self.spaces[self.active].page {
            Page::Board(Spot::At(place)) => Some(place),
            _ => None,
        }
    }

    pub(in crate::shell) fn open_channel(&self) -> Option<Entity<Channel>> {
        self.spaces[self.active].places.get(&self.place()?).cloned()
    }

    /// Marks the mentions on screen as seen.
    pub(in crate::shell) fn look_at_board(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.panel.is_some()
            || self.profile.is_some()
            || self.spaces.is_empty()
            || !window.is_window_active()
        {
            return;
        }
        let Some(place) = self.place() else {
            return;
        };
        let space = &mut self.spaces[self.active];
        if let Some(seen) = space.board.update(cx, |board, cx| board.see(place, cx)) {
            space.project.profile.board.seen = seen;
            self.save();
        }
    }

    /// Opens Main Chat, or goes to another part of it.
    pub(in crate::shell) fn show_talk(
        &mut self,
        spot: Spot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.has_board(self.active) {
            return;
        }
        self.enable_board(self.active, cx);
        self.slide = None;
        if let Spot::At(place) = spot {
            self.enter(place, window, cx);
        }
        self.show(Page::Board(spot), window, cx);
        self.look_at_board(window, cx);
    }

    /// Prepares a place of the active space's Main Chat to be shown.
    pub(in crate::shell) fn enter(
        &mut self,
        place: Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let channel = self.channel(self.active, place, window, cx);
        if place == Place::Main {
            self.look_for_instructions(&channel, cx);
        }
    }

    /// Asks in Main Chat about the project's own instructions, unless the user
    /// has answered in this space.
    fn look_for_instructions(&self, channel: &Entity<Channel>, cx: &mut Context<Self>) {
        let project = &self.spaces[self.active].project;
        if project.instructions.is_some() {
            return;
        }
        let root = project.root.clone();
        let found = cx.background_spawn(async move { instructions::files(&root) });
        let channel = channel.downgrade();
        cx.spawn(async move |shell, cx| {
            let found = found.await;
            let _ = shell.update(cx, |shell, cx| {
                // The answer can have come in the meantime, in a chat.
                let mut spaces = shell.spaces.iter();
                let space =
                    spaces.find(|s| s.places.get(&Place::Main) == channel.upgrade().as_ref());
                if space.is_some_and(|space| space.project.instructions.is_none()) {
                    let _ = channel.update(cx, |channel, cx| channel.ask_about(found, cx));
                }
            });
        })
        .detach();
    }

    /// Goes to a part of Main Chat in any space.
    pub(super) fn turn_talk(
        &mut self,
        index: usize,
        spot: Spot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.switch(index, window, cx);
        self.show_talk(spot, window, cx);
    }

    pub(in crate::shell) fn toggle_talk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.spaces[self.active].page, Page::Board(_)) {
            self.show(Page::Chat, window, cx);
        } else {
            self.show_talk(Spot::At(Place::Main), window, cx);
        }
    }

    fn follow(&mut self, go: &Go, window: &mut Window, cx: &mut Context<Self>) {
        match go {
            Go::Back => self.show_talk(Spot::At(Place::Main), window, cx),
            Go::To(place) => self.show_talk(Spot::At(*place), window, cx),
            Go::Settings => self.open_team(window, cx),
            Go::Retry(id) => {
                self.show_talk(Spot::At(Place::Main), window, cx);
                let channel = self.channel(self.active, Place::Main, window, cx);
                if !channel.update(cx, |channel, cx| channel.retry(*id, window, cx)) {
                    self.error = Some("Finish your main chat draft before requesting a retry");
                    cx.notify();
                }
            }
            Go::Thread(id) => self.open_board_agent(id, window, cx),
            Go::Post(place, seq) => {
                self.follow(&Go::To(*place), window, cx);
                let channel = self.channel(self.active, *place, window, cx);
                channel.update(cx, |channel, cx| channel.go_to_post(*seq, cx));
            }
        }
    }

    /// Opens the agent’s transcript.
    pub(in crate::shell) fn open_board_agent(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let threads = &self.spaces[self.active].threads;
        match threads.iter().find(|chat| chat.read(cx).id() == id) {
            Some(chat) => self.select_thread(chat.entity_id(), window, cx),
            None => {
                self.error = Some("That agent’s chat is gone");
                cx.notify();
            }
        }
    }
}
