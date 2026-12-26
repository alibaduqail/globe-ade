//! A new thread that goes on from an earlier prompt of another one.
use super::Shell;
use crate::chat::Chat;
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

    /// Makes the thread and opens it, with the prompt of this turn as its draft. The
    /// other thread goes on as it was.
    pub(super) fn branch_off(
        &mut self,
        chat: &Entity<Chat>,
        turn: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut spaces = self.spaces.iter();
        let Some(space) = spaces.find(|space| space.threads.contains(chat)) else {
            return;
        };
        let threads = space.threads.iter();
        let taken: Vec<_> = threads
            .map(|chat| chat.read(cx).summary().title.to_string())
            .collect();
        let branch = chat.read(cx).branch_off(turn, &taken);
        let (Some(branch), Some(archive)) = (branch, self.engine.archive()) else {
            return;
        };
        let project = space.project.root.clone();
        let read = project.clone();
        let making = Making::default();
        self.making
            .retain(|old| Arc::strong_count(&old.running) > 1);
        self.making.push(making.clone());
        // It can copy a whole project.
        let made = cx.background_spawn(async move {
            making.running.store(true, Ordering::Release);
            let id = branch.make(&making.stop);
            making.running.store(false, Ordering::Release);
            let id = id?;
            let listing = archive.load(read, Some(id.clone())).recv().await;
            let listing = listing.map_err(|_| "Globe storage stopped.")??;
            let mut records = listing.records.into_iter();
            let record = records.find(|record| record.id == id);
            record.ok_or_else(|| "Couldn’t read the new thread.".to_owned())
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
