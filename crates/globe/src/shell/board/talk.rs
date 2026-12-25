//! What the shell does with the boards of its spaces.
use super::Board;
use crate::{
    shell::{Shell, shared},
    spaces::Project,
};
use globe_engine::board::Told;
use gpui::{prelude::*, *};

impl Shell {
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
            self.username.clone(),
            project.seen,
        );
        let board = cx.new(|_| board);
        cx.observe_in(&board, window, Self::board_changed).detach();
        board
    }

    pub(in crate::shell) fn hear_board(&mut self, told: Told, cx: &mut Context<Self>) {
        let id = match &told {
            Told::Board { space, .. }
            | Told::Entry { space, .. }
            | Told::Memory { space, .. }
            | Told::Refused { space, .. } => space,
        };
        let boards = self.spaces.iter().map(|space| &space.board);
        // One that was removed a moment ago isn't there any more.
        if let Some(board) = { boards }.find(|board| board.read(cx).is(id)) {
            board.clone().update(cx, |board, cx| board.hear(told, cx));
        }
    }

    /// Tells the host of a change to a team, a space's model or the username.
    pub(in crate::shell) fn share_teams(&self, cx: &mut Context<Self>) {
        for space in &self.spaces {
            let team = space.project.team();
            space
                .board
                .update(cx, |board, cx| board.set_team(team, &self.username, cx));
        }
    }

    fn board_changed(&mut self, board: Entity<Board>, _: &mut Window, cx: &mut Context<Self>) {
        let Some(i) = self.spaces.iter().position(|space| space.board == board) else {
            return;
        };
        let glance = board.read(cx).glance();
        let was = std::mem::replace(&mut self.spaces[i].glance, glance);
        let now = &self.spaces[i].glance;
        if was.main != now.main && i == self.active {
            cx.notify();
        } else if was != *now {
            // Off screen, only the badge under the sidebar can change.
            self.switcher.update(cx, |_, cx| cx.notify());
        }
    }
}
