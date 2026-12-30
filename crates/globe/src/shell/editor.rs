//! A document belongs to the window. A checkout change can remove its preview
//! without throwing away the user's edits.
use super::Shell;
use crate::{
    chat::Chat,
    document::{Closed, Document, Edit},
    explorer::Explorer,
};
use gpui::{AppContext, Context, Entity, Window};

impl Shell {
    pub(super) fn edit_here(
        &mut self,
        chat: &Entity<Chat>,
        edit: &Edit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overlaid()
            || self.welcome.is_some()
            || self.new_project.is_some()
            || self.importing.is_some()
            || self.panel.is_some()
            || self.question.is_some()
            || self.server_view().is_some()
            || self.making_scratch
            || self.stash.is_some()
            || self.open_now().entity_id() != chat.entity_id()
            || self.chat_in_front(window, cx).as_ref() != Some(chat)
        {
            return;
        }
        if let Some(document) =
            open_document(chat, edit, window, cx, |shell, source, window, cx| {
                if shell.editor.as_ref() == Some(source) {
                    shell.editor = None;
                    shell.focus_page(window, cx);
                    cx.notify();
                }
            })
        {
            self.editor = Some(document);
            self.answer_down = None;
            self.swipe = Default::default();
            self.slide = None;
            cx.notify();
        }
    }

    pub(super) fn editor_stays_open(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let wait = self
            .editor
            .as_ref()
            .is_some_and(|editor| editor.update(cx, |doc, cx| doc.ask_to_close(window, cx)));
        if wait {
            window.activate_window();
        }
        wait
    }
}

pub(super) fn open_document<V: 'static>(
    chat: &Entity<Chat>,
    edit: &Edit,
    window: &mut Window,
    cx: &mut Context<V>,
    close: fn(&mut V, &Entity<Document>, &mut Window, &mut Context<V>),
) -> Option<Entity<Document>> {
    let chat = chat.read(cx);
    let files = chat.editable_files()?;
    if !files.read(cx).still_previews(edit, cx) {
        return None;
    }
    let (thread, workspace) = match chat.edit_workspace() {
        Ok(workspace) => workspace,
        Err(why) => {
            files.update(cx, |files, cx| files.block_edit(Some(why), cx));
            return None;
        }
    };
    let document = cx.new(|cx| Document::new(thread, workspace, edit.clone(), window, cx));
    let preview = files.downgrade();
    cx.subscribe_in(
        &document,
        window,
        move |view, source, _: &Closed, window, cx| {
            let _ = preview.update(cx, Explorer::reload);
            close(view, source, window, cx);
        },
    )
    .detach();
    Some(document)
}
