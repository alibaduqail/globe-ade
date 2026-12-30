use super::{Origin, Shell, checkout, link, models};
use crate::chat::Chat;
use gpui::{AppContext, ClipboardItem, Context, Entity, Window};
use gpui_component::menu::{PopupMenu, PopupMenuItem};

pub(crate) fn sent_message_menu(menu: PopupMenu, text: Option<String>) -> PopupMenu {
    let Some(text) = text else { return menu };
    let item = match link::build(&text, None) {
        Ok(url) => PopupMenuItem::new("Copy prompt link").on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
        }),
        Err(why) => PopupMenuItem::new(why).disabled(true),
    };
    menu.item(item)
}

fn copy(chat: &Entity<Chat>, link: Result<String, &'static str>, cx: &mut Context<Shell>) {
    let note = match link {
        Ok(url) => {
            cx.write_to_clipboard(ClipboardItem::new_string(url));
            "Prompt link copied. The link shares your text without attachments."
        }
        Err(why) => why,
    };
    chat.update(cx, |chat, cx| chat.stash_note(note, cx));
}

impl Shell {
    pub(in crate::shell) fn copy_prompt_link(
        &mut self,
        chat: &Entity<Chat>,
        with_repo: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.prompt_links.dialog.is_some()
            || self.server_view().is_some()
            || self.question.is_some()
            || self.panel.is_some()
            || self.welcome.is_some()
            || self.chat_in_front(window, cx).as_ref() != Some(chat)
        {
            return;
        }
        self.prompt_links.copy = None;
        let before = match chat.read(cx).stash_draft(cx) {
            Ok(message) if !message.text.trim().is_empty() => message,
            Ok(_) => return copy(chat, Err("Write a prompt before copying a link."), cx),
            Err(_) => {
                return copy(
                    chat,
                    Err("Finish the pending action before copying a prompt link."),
                    cx,
                );
            }
        };
        if !with_repo {
            return copy(chat, link::build(&before.text, None), cx);
        }
        let space = &self.spaces[self.active];
        if space.origin != Origin::Project {
            return copy(
                chat,
                Err("Open a repository to copy a link with the project and model."),
                cx,
            );
        }
        let model = chat.read(cx).model(cx);
        let Some(hint) = models::for_copy(&model) else {
            return copy(
                chat,
                Err("This model has local settings. Copy the prompt link without a model."),
                cx,
            );
        };
        let root = space.project.root.clone();
        let lookup = cx.background_spawn(async move { checkout(&root) });
        let chat = chat.clone();
        self.prompt_links.copy=Some(cx.spawn_in(window,async move |this,cx|{
            let repo=lookup.await;
            let _=this.update_in(cx,|s,w,cx|{
                if s.server_view().is_some() || s.prompt_links.dialog.is_some()
                    || s.chat_in_front(w,cx).as_ref()!=Some(&chat)
                    || chat.read(cx).model(cx)!=model || chat.read(cx).stash_draft(cx).as_ref()!=Ok(&before) {
                    return;
                }
                let url = repo.as_ref()
                    .ok_or("No supported repository was found. Copy the prompt link without a repository.")
                    .and_then(|repo|link::build(&before.text,Some((repo,&hint))));
                copy(&chat,url,cx);
            });
        }));
    }
}
