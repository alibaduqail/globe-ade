//! What the shell does with the boards of its spaces: it hears for them, opens
//! Main Chat over the active space, and knows which place is on screen.
use super::{
    Board, Place, Side,
    channel::{Channel, Go, Typed},
};
use crate::{
    chat::instructions::Instruct,
    shell::{Shell, Swipe, shared},
    spaces::Project,
};
use globe_core::instructions;
use globe_engine::board::Told;
use gpui::{prelude::*, *};

/// What Main Chat shows of the active space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::shell) enum Spot {
    /// What waits for the user, in every space.
    Needs,
    At(Place),
}

impl Shell {
    /// Whether agents and the user write on a board here. Only a host has boards,
    /// and those of another computer don't reach this window.
    pub(in crate::shell) fn has_board(&self, index: usize) -> bool {
        self.host.apart() && !self.spaces[index].is_elsewhere()
    }

    pub(in crate::shell) fn board(
        &self,
        project: &Project,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Board> {
        let board = Board::new(
            self.engine.clone(),
            shared(project).id(),
            project.team(),
            self.username.text().to_owned(),
            project.seen,
        );
        let board = cx.new(|_| board);
        cx.observe_in(&board, window, Self::board_changed).detach();
        board
    }

    pub(in crate::shell) fn hear_board(&mut self, told: Told, cx: &mut Context<Self>) {
        let id = match &told {
            Told::Cloud { space, .. }
            | Told::Board { space, .. }
            | Told::Entry { space, .. }
            | Told::Memory { space, .. }
            | Told::Refused { space, .. } => space,
            // It is about no space. See `hear_name`.
            Told::Name { .. } => return,
        };
        let own = &self.spaces[..self.own_spaces()];
        let boards = own.iter().map(|space| &space.board);
        // One that was removed a moment ago isn't there any more.
        if let Some(board) = { boards }.find(|board| board.read(cx).is(id)) {
            board.clone().update(cx, |board, cx| board.hear(told, cx));
        }
    }

    /// Tells the boards of a change to a team, a space's model or the username.
    pub(in crate::shell) fn share_teams(&self, cx: &mut Context<Self>) {
        for space in &self.spaces[..self.own_spaces()] {
            let team = space.project.team();
            space.board.update(cx, |board, cx| {
                board.set_team(team, self.username.text(), cx)
            });
        }
    }

    fn board_changed(&mut self, board: Entity<Board>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(i) = self.spaces.iter().position(|space| space.board == board) else {
            return;
        };
        let glance = board.read(cx).glance();
        let was = std::mem::replace(&mut self.spaces[i].glance, glance);
        self.tell_of_board(i, &was, window, cx);
        let now = &self.spaces[i].glance;
        if was.main != now.main && i == self.active {
            cx.notify();
        } else if was != *now {
            // Off screen, only the badges can change.
            self.switcher.update(cx, |_, cx| cx.notify());
        }
        if self.talk.is_some() && (was != *now || i == self.active) {
            self.talk_side.update(cx, |_, cx| cx.notify());
        }
        if i == self.active && self.side() == Some(Side::Tasks) {
            self.side_list.update(cx, |_, cx| cx.notify());
        }
        if self.talk == Some(Spot::Needs) {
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
        let unsent = space.project.drafts.get(&key).cloned().unwrap_or_default();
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
                let drafts = &mut shell.spaces[space].project.drafts;
                match text.is_empty() {
                    true => drafts.remove(&key),
                    false => drafts.insert(key, text.clone()),
                };
                shell.save_soon(cx);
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
        match self.talk {
            Some(Spot::At(place)) => Some(place),
            Some(Spot::Needs) => None,
            None => match self.side()? {
                Side::Task(id) => Some(Place::Task(id)),
                Side::Tasks => None,
            },
        }
    }

    /// The view that takes what the user types, unless that is a chat.
    pub(in crate::shell) fn open_channel(&self) -> Option<Entity<Channel>> {
        let place = self
            .place()
            .filter(|_| self.talk.is_some() || self.covered)?;
        self.spaces[self.active].places.get(&place).cloned()
    }

    /// Marks the mentions on screen as seen.
    pub(in crate::shell) fn look_at_board(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.panel.is_some() || !window.is_window_active() {
            return;
        }
        let Some(place) = self.place() else {
            return;
        };
        let space = &mut self.spaces[self.active];
        if let Some(seen) = space.board.update(cx, |board, cx| board.see(place, cx)) {
            space.project.seen = seen;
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
        if !self.host.apart() {
            return;
        }
        if !self.has_board(self.active) {
            return self.turn(self.own_active(), Some(spot), window, cx);
        }
        self.finder = None;
        self.slide = None;
        self.swipe = Swipe::default();
        self.spaces[self.active].graph.update(cx, |g, _| g.stop());
        self.talk = Some(spot);
        if let Spot::At(place) = spot {
            self.enter(place, window, cx);
        }
        self.look_at_board(window, cx);
        self.focus_page(window, cx);
        cx.notify();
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
        self.turn(index, Some(spot), window, cx);
        self.show_talk(spot, window, cx);
    }

    pub(in crate::shell) fn toggle_talk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.talk.take().is_some() {
            self.activate(window, cx);
            cx.notify();
        } else {
            self.show_talk(Spot::At(Place::Main), window, cx);
        }
    }

    fn follow(&mut self, go: &Go, window: &mut Window, cx: &mut Context<Self>) {
        let side = self.talk.is_none();
        match go {
            Go::Back if side => self.show_side(Some(Side::Tasks), window, cx),
            Go::To(Place::Task(id)) if side => self.show_side(Some(Side::Task(*id)), window, cx),
            Go::Back => self.show_talk(Spot::At(Place::Main), window, cx),
            Go::To(place) => self.show_talk(Spot::At(*place), window, cx),
            Go::Thread(id) => self.open_agent(id, window, cx),
            Go::Post(place, seq) => {
                self.follow(&Go::To(*place), window, cx);
                let channel = self.channel(self.active, *place, window, cx);
                channel.update(cx, |channel, cx| channel.go_to_post(*seq, cx));
            }
        }
    }

    /// Opens the real chat of an agent, which the thread list doesn't show.
    pub(in crate::shell) fn open_agent(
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
