//! A side chat borrows the parent's checkout, never its agent session or pending work.
mod command;
pub use command::question;

use crate::{
    engine::ThreadHandle,
    history::{Parent, Record, WorkspaceChoice},
    models::Catalog,
    thread::{Message, Thread},
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SideChat {
    pub(crate) shared_root: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) archived_with_parent: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SideContext {
    pub thread: String,
    pub(crate) context: String,
}

impl Record {
    pub(crate) fn side_chat(&self) -> Option<&SideChat> {
        self.parent()?.side_chat.as_ref()
    }

    pub fn side_chat_parent(&self) -> Option<&str> {
        self.side_chat()?;
        Some(&self.parent()?.thread)
    }

    pub fn side_context(&self) -> Option<&SideContext> {
        self.parent()?.side_context.as_ref()
    }
}

impl Thread {
    pub fn can_start_side_chat(&self) -> Result<(), &'static str> {
        if self.rewinding {
            return Err("Wait for the prompt edit to finish.");
        }
        let record = self.record();
        if record.side_chat().is_some() {
            return Err("A side chat can’t start another side chat.");
        }
        if record.delegation().is_some()
            || record.board_agent().is_some()
            || record.repository_fork().is_some()
        {
            return Err("Start a side chat from the main conversation.");
        }
        if !self.open() || !record.opened() {
            return Err("Open an active conversation to start a side chat.");
        }
        if record.unsent() {
            return Err("Side chats are available after the first message.");
        }
        if !self.shares_history() {
            return Err("Turn on history transfer before starting a side chat.");
        }
        if self.preparing().is_some() || self.workspace().is_none() || self.folder_gone() {
            return Err("Wait for the thread’s workspace to be ready.");
        }
        Ok(())
    }

    pub(crate) fn side_chat_record(
        &self,
        catalog: &Catalog,
        draft: &Message,
    ) -> Result<Record, String> {
        self.can_start_side_chat()?;
        let source = self.record();
        if !draft.pictures.is_empty() && draft.pictures != source.draft_pictures {
            return Err("The attachments changed before the side chat opened.".into());
        }
        let mut child = Record::new_in_workspace(source.project.clone(), WorkspaceChoice::Project);
        // The side conversation was requested with the parent's context.
        child.history_off = source.history_off;
        let shared_root = if let Some(target) = self.target() {
            child = child.in_worktree(target.tree);
            Some(target.root)
        } else {
            None
        };
        child.model = Some(self.model(catalog));
        child.effort.clone_from(&source.effort);
        child.permissions = source.permissions;
        child.started_on = source.permissions;
        child.interaction = source.interaction;
        child.parent = Some(Parent {
            thread: source.id.clone(),
            turn: 0,
            first: child.id.clone(),
            delegation: None,
            side_chat: Some(SideChat {
                shared_root,
                archived_with_parent: false,
            }),
            side_context: Some(SideContext {
                thread: source.id.clone(),
                context: self.side_chat_context(),
            }),
        });
        child.touch();
        Ok(child)
    }
}

impl ThreadHandle {
    pub(crate) fn copy_side_attachments(
        &self,
        child: &Self,
        mut draft: Message,
    ) -> Result<Message, String> {
        let Some(folder) = self.read(Thread::pictures_folder) else {
            if !draft.pictures.is_empty() {
                return Err("This thread cannot save attachments.".into());
            }
            return Ok(draft);
        };
        for picture in &draft.pictures {
            if picture.document.is_some() {
                let data = picture
                    .document_bytes(&folder)
                    .map_err(|_| "An attached file is missing or changed.")?;
                child.save_document(picture, &data)?;
                continue;
            }
            let path = picture.path(&folder).ok_or("Invalid picture file.")?;
            child.save_picture(&picture.file, attachment(&path)?)?;
        }
        let pastes = draft.local_pastes(&folder.with_file_name("pasted"));
        for (range, path) in pastes.into_iter().rev() {
            let data = attachment(&path)?;
            let text = std::str::from_utf8(&data).map_err(|_| "This paste isn't text.")?;
            let own = child.save_pasted(text)?;
            let mention = if draft.text[range.clone()].starts_with("@\"") {
                format!(
                    "@{}",
                    serde_json::to_string(&own).map_err(|e| e.to_string())?
                )
            } else {
                format!("@{}", own.display())
            };
            draft.text.replace_range(range, &mention);
        }
        Ok(draft)
    }
}

fn attachment(path: &Path) -> Result<Vec<u8>, String> {
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() > 64 << 20 {
        return Err("The attachment isn't a regular file under 64 MB.".into());
    }
    fs::read(path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests;
