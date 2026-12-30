//! Use prepared bytes, never a source path, for both recovery and upload.
use super::Server;
use crate::{
    pictures::{self, Origin},
    ui::{self, button},
};
use globe_core::{
    portable::shareable_text,
    session::attachments::{AnswerAttachment, Budget, MAX_FILES},
};
use gpui::{prelude::*, *};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use t3_client::UploadImage;
use uuid::Uuid;

#[derive(Clone)]
pub(super) struct Photo {
    pub(super) id: String,
    preview: Option<Arc<RenderImage>>,
    pub image: UploadImage,
    saved: Option<Document>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    name: String,
    text: SharedString,
}

impl Document {
    fn eligible(name: &str, text: &str) -> bool {
        AnswerAttachment::valid_name(name)
            && !name.starts_with('.')
            && (name.ends_with(".txt") || name.ends_with(".md"))
            && shareable_text(name)
            && shareable_text(text)
    }

    fn capture(name: &str, bytes: &[u8]) -> Option<Self> {
        let text = std::str::from_utf8(bytes).ok()?;
        Self::eligible(name, text).then(|| Self {
            name: name.to_owned(),
            text: text.to_owned().into(),
        })
    }

    fn restore(&self) -> Result<Photo, t3_client::Error> {
        Ok(Photo {
            id: Uuid::new_v4().to_string(),
            preview: None,
            image: UploadImage::file(&self.name, self.text.as_bytes().to_vec())?,
            saved: Some(self.clone()),
        })
    }
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Recovery {
    files: Vec<Document>,
    missing: usize,
}

impl Recovery {
    pub(super) fn len(&self) -> usize {
        self.files.len().saturating_add(self.missing)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub(super) fn validate(&mut self) -> bool {
        let count = self.len();
        if count > MAX_FILES {
            return false;
        }
        self.files
            .retain(|doc| Document::eligible(&doc.name, &doc.text));
        self.missing = count - self.files.len();
        true
    }

    pub(super) fn snapshot(&self, images: &[Photo]) -> Self {
        let mut saved = self.clone();
        for photo in images {
            if let Some(doc) = &photo.saved {
                saved.files.push(doc.clone());
            } else {
                saved.missing += 1;
            }
        }
        saved
    }

    pub(super) fn omit_files(&mut self) {
        self.missing = self.len();
        self.files.clear();
    }

    pub(super) fn bytes(&self) -> usize {
        self.files
            .iter()
            .map(|doc| doc.name.len() + doc.text.len())
            .sum()
    }
}

fn prepare(origin: Origin, allow_files: bool) -> Result<Photo, String> {
    let pictures::Prepared {
        picture,
        name,
        data,
    } = pictures::prepare(origin)?;
    let (image, preview, saved) = if picture.document.is_some() {
        if !allow_files {
            return Err("This server only accepts pictures as attachments.".into());
        }
        let saved = Document::capture(&name, &data);
        let file = UploadImage::file(&name, data).map_err(|e| e.to_string())?;
        (file, None, saved)
    } else {
        let format = image::guess_format(&data).map_err(|_| "Couldn’t read this picture.")?;
        let decoded = pictures::unpack(&data, format).map_err(|_| "Couldn’t prepare a preview.")?;
        let preview = pictures::drawn(decoded.thumbnail(112, 112));
        let image = UploadImage::new(&name, data).map_err(|e| e.to_string())?;
        (image, Some(preview), None)
    };
    Ok(Photo {
        id: picture.file,
        preview,
        image,
        saved,
    })
}

impl Server {
    pub(super) fn upload_allowed(&self) -> bool {
        self.can_operate()
            && self.config.as_ref().is_some_and(|config| {
                config.can_upload_images
                    && self
                        .selected_model()
                        .is_none_or(|model| model.accepts_attachments(&config.providers))
            })
    }

    pub(super) fn file_upload_allowed(&self) -> bool {
        self.upload_allowed() && self.config.as_ref().is_some_and(|c| c.can_upload_files)
    }

    pub(super) fn upload_label(&self) -> &'static str {
        if self.file_upload_allowed() {
            "Attach files"
        } else {
            "Attach images"
        }
    }

    pub(super) fn pick_images(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.upload_allowed() || self.preparing.is_some() || self.pending.is_some() {
            return;
        }
        let Some(selected) = self.draft_key() else {
            return;
        };
        let environment = self.config.as_ref().map(|c| c.environment_id.clone());
        let input = self.draft.clone();
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(self.upload_label().into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let paths = chosen.await;
            let _ = this.update_in(cx, |s, w, cx| {
                if s.draft_key().as_ref() != Some(&selected)
                    || s.config.as_ref().map(|c| &c.environment_id) != environment.as_ref()
                    || input != s.draft
                {
                    return;
                }
                match paths {
                    Ok(Ok(Some(paths))) => s.add_images(
                        paths
                            .into_iter()
                            .take(MAX_FILES + 1)
                            .map(Origin::File)
                            .collect(),
                        w,
                        cx,
                    ),
                    Ok(Err(_)) => {
                        s.problem = Some("Could not open the file picker.".into());
                        cx.notify();
                    }
                    _ => {}
                }
            });
        })
        .detach();
    }

    pub(super) fn paste_images(
        &mut self,
        item: &ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        for entry in item.entries() {
            if let ClipboardEntry::ExternalPaths(paths) = entry {
                self.add_images(
                    paths
                        .paths()
                        .iter()
                        .take(MAX_FILES + 1)
                        .cloned()
                        .map(Origin::File)
                        .collect(),
                    window,
                    cx,
                );
                return true;
            }
        }
        if item.text().is_some() {
            return false;
        }
        if let Some(bytes) = item.entries().iter().find_map(|entry| match entry {
            ClipboardEntry::Image(p) => Some(p.bytes.clone()),
            _ => None,
        }) {
            self.add_images(vec![Origin::Copied(bytes)], window, cx);
            return true;
        }
        false
    }

    pub(super) fn add_images(
        &mut self,
        origins: Vec<Origin>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if origins.is_empty() {
            return;
        }
        let error = if self.host_agent() && !self.upload_allowed() {
            Some("This shared agent accepts text only. Choose another model to send attachments.")
        } else if !self.upload_allowed() {
            Some("This server connection doesn’t support attachments.")
        } else if self.preparing.is_some() || self.pending.is_some() {
            Some("Wait for the current operation before attaching more files.")
        } else if self.images.len() + self.recovery.files.len() + origins.len() > MAX_FILES {
            Some(pictures::LIMIT)
        } else {
            None
        };
        if let Some(error) = error {
            self.problem = Some(error.into());
            cx.notify();
            return;
        }
        self.problem = None;
        self.draft.focus_handle(cx).focus(window, cx);
        let Some(key) = self.draft_key() else { return };
        let allow_files = self.file_upload_allowed();
        let mut budget = Budget::default();
        if !self
            .images
            .iter()
            .all(|photo| budget.add(!photo.image.is_file(), photo.image.byte_count()))
            || !self
                .recovery
                .files
                .iter()
                .all(|doc| budget.add(false, doc.text.len()))
        {
            self.problem = Some(pictures::LIMIT.into());
            cx.notify();
            return;
        }
        let ticket = Uuid::new_v4();
        self.preparing = Some(ticket);
        // Quitting or changing threads can cancel preparation before any bytes arrive.
        self.recovery.missing = self.recovery.missing.max(origins.len());
        self.remember(cx);
        let task = cx.background_executor().spawn(async move {
            let mut photos = Vec::new();
            for origin in origins {
                let photo = prepare(origin, allow_files)?;
                if !budget.add(!photo.image.is_file(), photo.image.byte_count()) {
                    return Err(pictures::LIMIT.to_owned());
                }
                photos.push(photo);
            }
            Ok(photos)
        });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                if s.preparing != Some(ticket) {
                    return;
                }
                s.preparing = None;
                match result {
                    Ok(photos)
                        if s.draft_key().as_ref() == Some(&key)
                            && s.composer_project().as_ref() == Some(&key.project)
                            && s.upload_allowed()
                            && (s.file_upload_allowed()
                                || photos.iter().all(|photo| !photo.image.is_file())) =>
                    {
                        s.recovery.missing = s.recovery.missing.saturating_sub(photos.len());
                        s.images.extend(photos);
                        s.remember(cx);
                    }
                    Ok(_) => {
                        s.problem =
                            Some("Attachment access changed. Choose the files again.".into())
                    }
                    Err(reason) => s.problem = Some(reason),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn can_restore_files(&self) -> bool {
        self.file_upload_allowed()
            && !self.unavailable_model()
            && self.draft_project.is_some()
            && self.draft_project == self.composer_project()
    }

    fn review_files(&mut self, restore: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_operate() || self.pending.is_some() || self.preparing.is_some() {
            return;
        }
        if restore {
            if !self.can_restore_files() {
                return;
            }
            for doc in &self.recovery.files {
                match doc.restore() {
                    Ok(photo) => self.images.push(photo),
                    Err(_) => self.recovery.missing += 1,
                }
            }
        } else if self.recovery.files.is_empty() {
            self.recovery.missing = 0;
        }
        self.recovery.files.clear();
        self.remember(cx);
        self.draft.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    pub(super) fn recovery_row(&self, cx: &Context<Self>) -> Option<Div> {
        if self.preparing.is_some() {
            return None;
        }
        let row = div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .text_size(px(12.))
            .text_color(ui::WARNING);
        if self.recovery.is_empty() {
            if self.preferences.is_some() && self.store.is_none() {
                return Some(
                    row.debug_selector(|| "remote-drafts-unavailable".into())
                        .child("Can’t open saved drafts. New edits and files stay in memory only."),
                );
            }
            return self
                .images
                .iter()
                .any(|p| p.saved.is_none() || self.store.is_none())
                .then(|| {
                    row.child("Some files can’t be saved. Attach them again after restarting.")
                });
        }
        let saved = self.recovery.files.len();
        let available = saved > 0 && self.can_restore_files();
        let missing = self.recovery.missing;
        let message = match (saved, missing) {
            (0, 1) => "One attachment is missing. Attach it again or remove it.".to_owned(),
            (0, n) => format!("{n} attachments are missing. Attach them again or remove them."),
            _ if !available => "Choose a connection and model that support files to restore this draft’s attachments.".to_owned(),
            (_, 1..) => format!("Review the saved files. You’ll need to attach {missing} more."),
            (1, _) => "Restore one saved file to review before sending.".to_owned(),
            (n, _) => format!("Restore {n} saved files to review before sending."),
        };
        let target = (self.selection_key(), self.draft_project.clone());
        Some(
            row.debug_selector(|| "remote-draft-files".into())
                .child(
                    div()
                        .flex_1()
                        .min_w(px(140.))
                        .whitespace_normal()
                        .child(message),
                )
                .when(available, |row| {
                    row.child(
                        button("remote-restore-files", "Restore files")
                            .small()
                            .when(self.pending.is_some(), |b| b.off("Waiting for the server"))
                            .acts_on(target.clone())
                            .on_click(
                                cx.listener(|s, _, window, cx| s.review_files(true, window, cx)),
                            ),
                    )
                })
                .child(
                    button(
                        "remote-drop-files",
                        if saved > 0 {
                            "Discard saved files"
                        } else {
                            "Remove missing files"
                        },
                    )
                    .small()
                    .quiet()
                    .when(self.pending.is_some(), |b| b.off("Waiting for the server"))
                    .acts_on((target, if saved > 0 { "saved" } else { "missing" }))
                    .on_click(cx.listener(|s, _, window, cx| s.review_files(false, window, cx))),
                ),
        )
    }

    pub(super) fn image_row(&self, cx: &Context<Self>) -> Option<Stateful<Div>> {
        if self.images.is_empty() && self.preparing.is_none() {
            return None;
        }
        let mut row = div()
            .id("remote-images")
            .when(!self.images.is_empty() && self.preparing.is_none(), |row| {
                row.debug_selector(|| "remote-images-ready".into())
            })
            .w_full()
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(50.))
            .overflow_x_scroll()
            .text_size(px(12.));
        for (index, photo) in self.images.iter().enumerate() {
            let label = format!(
                "Remove {}",
                globe_core::readable::visible(photo.image.name())
            );
            row = row.child(
                button(("remote-remove-image", index), label.clone())
                    .quiet()
                    .name(label.clone())
                    .tip(label)
                    .h(px(48.))
                    .flex_shrink_0()
                    .child(match &photo.preview {
                        Some(preview) => img(preview.clone())
                            .size(px(42.))
                            .object_fit(ObjectFit::Contain)
                            .into_any_element(),
                        None => pictures::document(photo.image.name(), photo.image.byte_count())
                            .into_any_element(),
                    })
                    .child(div().text_color(ui::MUTED).child("×"))
                    .when(self.pending.is_some(), |b| b.off("Waiting for the server"))
                    .acts_on(photo.id.clone())
                    .on_click(cx.listener(|s, id, _, cx| {
                        if s.can_operate() && s.pending.is_none() {
                            s.images.retain(|photo| photo.id != *id);
                            s.remember(cx);
                            cx.notify();
                        }
                    })),
            );
        }
        if self.preparing.is_some() {
            row = row.child(div().text_color(ui::MUTED).child("Preparing attachments…"));
        }
        Some(row)
    }
}
