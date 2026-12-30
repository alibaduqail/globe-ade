//! A new thread that goes on from a prompt or a completed reply.
use super::Shell;
use crate::chat::{Chat, again::BranchOff};
use globe_core::git::Stop;
use gpui::*;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// How long Globe waits before it quits, so that no half of a copy stays behind.
const PATIENCE: Duration = Duration::from_secs(5);

/// A thread that is being made.
#[derive(Clone, Default)]
pub(super) struct Making {
    stop: Stop,
    running: Arc<AtomicBool>,
}

impl Making {
    pub fn cancel(&self) {
        self.stop.now();
        let until = Instant::now() + PATIENCE;
        while self.running.load(Ordering::Acquire) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Shell {
    /// Shows the thread that this one was begun from.
    pub(super) fn open_parent(
        &mut self,
        chat: &Entity<Chat>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = chat.read(cx).parent_id() {
            self.open_told(id, window, cx);
        }
    }

    /// The parent can keep running while the new thread is prepared.
    pub(super) fn branch_off(
        &mut self,
        chat: &Entity<Chat>,
        point: BranchOff,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.deleting_project() {
            return;
        }
        let mut spaces = self.spaces.iter();
        let Some(space) = spaces.find(|space| space.threads.contains(chat)) else {
            return;
        };
        let threads = space.threads.iter();
        let taken: Vec<_> = threads
            .map(|chat| chat.read(cx).summary().title.to_string())
            .collect();
        let branch = chat.read(cx).branch_off(point, &taken);
        let Some(branch) = branch else {
            return;
        };
        let project = space.project.root.clone();
        let engine = self.engine.clone();
        let making = Making::default();
        self.making
            .retain(|old| Arc::strong_count(&old.running) > 1);
        self.making.push(making.clone());
        // It can copy a whole project.
        let made = cx.background_spawn(async move {
            making.running.store(true, Ordering::Release);
            let record = branch.make(&engine, &making.stop);
            making.running.store(false, Ordering::Release);
            record
        });
        chat.update(cx, |chat, cx| chat.start_branching(cx));
        let chat = chat.downgrade();
        cx.spawn_in(window, async move |this, cx| {
            let made = made.await;
            let _ = this.update_in(cx, |shell, window, cx| {
                let failed = made.as_ref().err();
                let failed = failed.map(|why| format!("Couldn’t make a new thread. {why}"));
                let _ = chat.update(cx, |chat, cx| chat.finish_branching(failed, cx));
                let at = shell.spaces.iter().position(|s| s.project.root == project);
                if let (Ok(record), Some(space)) = (made, at) {
                    let chat = shell.list_first(space, record, window, cx);
                    shell.open_thread(&chat, window, cx);
                }
            });
        })
        .detach();
    }
}
