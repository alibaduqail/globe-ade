use super::Chat;
use globe_engine::thread::{Action, Message, rewind::Review};
use gpui::{App, AppContext, Context, PromptLevel, WeakEntity, Window};
use gpui_component::menu::{PopupMenu, PopupMenuItem};

#[cfg(test)]
mod tests;

impl Chat {
    pub(super) fn edit_prompt_menu(
        &self,
        chat: &WeakEntity<Self>,
        turn: usize,
        menu: PopupMenu,
        cx: &App,
    ) -> PopupMenu {
        let chat = chat.clone();
        let review = self.thread.read(|t| t.review_rewind(turn));
        let entry = PopupMenuItem::new("Edit from here…")
            .disabled(
                review.is_err()
                    || self.workspace_locked(cx).is_some()
                    || self.stash_draft(cx).is_err(),
            )
            .on_click(move |_, window, cx| {
                if let Ok(review) = &review {
                    let _ = chat.update(cx, |chat, cx| {
                        chat.edit_from_here(review.clone(), window, cx)
                    });
                }
            });
        menu.item(entry)
    }

    fn reviewing_prompt(&self, review: &Review, window: &Window, cx: &App) -> bool {
        self.workspace_locked(cx).is_none()
            && self.stash_draft(cx).as_ref().ok() == Some(review.prompt())
            && self
                .shown
                .as_ref()
                .is_some_and(|shown| shown.window == window.window_handle())
            && !self.behind
            && window.is_window_active()
            && self.draft_focused(window, cx)
            && self.thread.read(|thread| review.current(thread))
    }

    fn edit_from_here(&mut self, review: Review, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(draft) = self.stash_draft(cx) else {
            return;
        };
        if self.workspace_locked(cx).is_some()
            || (draft != Message::default() && draft != *review.prompt())
            || !self.thread.read(|thread| review.current(thread))
        {
            return;
        }
        self.set_draft(review.prompt().clone(), window, cx);
        self.focus_draft(window, cx);
        self.save(cx);
        let thread = self.thread.clone();
        let count = review.removed();
        let which = if count == 1 {
            "this turn".to_owned()
        } else {
            format!("the last {count} turns")
        };
        cx.spawn_in(window, async move |this, cx| {
            let preview = review.clone();
            let files = cx.background_spawn(async move { thread.review_rewind_files(&preview) }).await;
            let Ok(Some(answer)) = this.update_in(cx, |chat, window, cx| {
                if !chat.reviewing_prompt(&review, window, cx) {
                    return None;
                }
                let mut choices = vec!["Cancel", "Revert and keep changes"];
                let file_note = match &files {
                    Ok(files) => {
                        choices.push("Revert files too");
                        format!(
                            "“Revert files too” restores only the listed files in this thread’s private checkouts. The edits stay unstaged. Commits and other folders stay unchanged.\n\n{}",
                            files.paths.join("\n"),
                        )
                    }
                    Err(why) => format!("Files will stay as they are. {why}"),
                };
                let details = format!(
                    "Remove {which} from this conversation. The selected prompt stays in the composer. Your next message starts a new provider session. External actions and provider memory stay unchanged.\n\n{file_note}"
                );
                Some(window.prompt(PromptLevel::Warning, "Edit from here?", Some(&details), &choices, cx))
            }) else {
                return;
            };
            let request = match (crate::ui::prompt_choice(answer, cx).await, files) {
                (Some(1), _) => review.keep_files(),
                (Some(2), Ok(restore)) => restore.request,
                _ => return,
            };
            let Ok(Some(thread)) = this.update_in(cx, |chat, window, cx| {
                chat.reviewing_prompt(&review, window, cx).then(|| chat.thread.clone())
            }) else {
                return;
            };
            let result = cx.background_spawn(async move { thread.rewind(request) }).await;
            let _ = this.update_in(cx, |chat, window, cx| {
                if let Err(error) = result {
                    let _ = chat.thread.desk(Action::Report(error));
                } else {
                    chat.recalled = None;
                    chat.last_edit = None;
                    chat.stopped = None;
                    chat.show_end(cx);
                }
                chat.hear(window, cx);
                cx.notify();
            });
        }).detach();
    }
}
