use super::{Context, Shell, VisualSelection, Window};

impl Shell {
    pub(super) fn quote_visual(
        &mut self,
        selection: VisualSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        if !globe_core::policy::current().allows(globe_core::policy::Capability::LocalBrowser) {
            return Err("Managed policy disables local browsing.");
        }
        let chat = self
            .current_render_chat(cx)
            .or_else(|| self.browser_chat(window, cx))
            .filter(|chat| {
                !self.overlaid()
                    && self.welcome.is_none()
                    && self.question.is_none()
                    && !self.reviewing_prompt_link()
                    && !self.popped(chat)
                    && self.browser.visuals.get(&chat.entity_id()) == Some(&selection.visual)
                    && chat.read(cx).id() == selection.thread
                    && chat.read(cx).can_start_side_chat()
            })
            .ok_or("Return to the chat that opened this visual and try again.")?;
        self.open_thread(&chat, window, cx);
        chat.update(cx, |chat, cx| chat.ask_in_side_chat(&selection.text, cx));
        cx.activate(true);
        window.activate_window();
        Ok(())
    }
}
