//! A new thread that goes on from an earlier prompt of another one.
use super::Shell;
use crate::chat::Chat;
use globe_core::git::Stop;
use gpui::*;

/// A name of its own for a thread that begins as another one did: "Fix the login"
/// gives "Fix the login (2)", or the next number that no thread has.
fn free_name(title: &str, taken: &[String]) -> String {
    let numbered = title.strip_suffix(')').and_then(|rest| {
        let (name, number) = rest.rsplit_once(" (")?;
        number.parse::<u32>().is_ok().then_some(name)
    });
    let name = numbered.unwrap_or(title);
    (2u32..)
        .map(|n| format!("{name} ({n})"))
        .find(|name| !taken.contains(name))
        .unwrap_or_default()
}

impl Shell {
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
        let from = chat.read(cx);
        let name = free_name(&from.summary().title, &taken);
        let branch = from.branch_off(turn, name);
        let (Some(branch), Some(archive)) = (branch, self.engine.archive()) else {
            return;
        };
        let project = space.project.root.clone();
        let read = project.clone();
        // It can copy a whole project.
        let made = cx.background_spawn(async move {
            let id = branch.make(&Stop::default())?;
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

#[cfg(test)]
mod tests {
    use super::free_name;

    #[test]
    fn a_thread_that_begins_as_another_did_has_a_number() {
        let taken = ["Fix it".into(), "Fix it (2)".into(), "Plan (old)".into()];
        assert_eq!(free_name("Fix it", &taken), "Fix it (3)");
        assert_eq!(free_name("Fix it (2)", &taken), "Fix it (3)");
        assert_eq!(free_name("Plan (old)", &taken), "Plan (old) (2)");
    }
}
