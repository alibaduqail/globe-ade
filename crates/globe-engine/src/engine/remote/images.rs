//! Only the receipt survives in a delivery ID. The thread owns the files
//! once its draft, submission or queue has accepted the message.
use super::Rejection;
use crate::{saved_file, thread::Message};
use globe_core::session::{
    Picture,
    attachments::{self, AnswerAttachment, Budget, MAX_IMAGE_BYTES, Media},
};
use serde::{Deserialize, Serialize};
use std::{io::Write, path::PathBuf, sync::Arc};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageReceipt {
    #[serde(rename = "type")]
    pub kind: String,
    pub id: String,
    pub name: String,
    pub mime_type: String,
    pub size_bytes: usize,
}

#[derive(Clone)]
pub struct SupervisedImage {
    pub receipt: ImageReceipt,
    pub width: u32,
    pub height: u32,
    pub data: Arc<[u8]>,
}

const INVALID: Rejection = Rejection::Invalid("Invalid message attachment.");

impl SupervisedImage {
    fn picture(&self) -> Result<Picture, Rejection> {
        let receipt = &self.receipt;
        if receipt.size_bytes != self.data.len() {
            return Err(INVALID);
        }
        let id = &receipt.id;
        if receipt.kind == "file"
            && receipt.mime_type == Media::File.mime()
            && self.width == 0
            && self.height == 0
        {
            return Picture::document(id, receipt.name.clone(), receipt.size_bytes).ok_or(INVALID);
        }
        if !attachments::valid_id(id)
            || receipt.kind != "image"
            || !AnswerAttachment::valid_name(&receipt.name)
            || self.data.len() > MAX_IMAGE_BYTES
            || !(1..=2576).contains(&self.width)
            || !(1..=2576).contains(&self.height)
        {
            return Err(INVALID);
        }
        let ext = match receipt.mime_type.as_str() {
            "image/png" if self.data.starts_with(b"\x89PNG\r\n\x1a\n") => "png",
            "image/jpeg" if self.data.starts_with(b"\xff\xd8\xff") => "jpg",
            _ => return Err(INVALID),
        };
        Ok(Picture {
            document: None,
            file: format!("{id}.{ext}"),
            width: self.width,
            height: self.height,
        })
    }
}

#[derive(Default)]
pub(super) struct Staged {
    pictures: Vec<Picture>,
    root: PathBuf,
    provisional: Vec<PathBuf>,
}

impl Staged {
    pub(super) fn prepare(
        images: &[SupervisedImage],
        folder: impl FnOnce() -> Result<(PathBuf, PathBuf), Rejection>,
    ) -> Result<Self, Rejection> {
        let mut staged = Self::default();
        if images.is_empty() {
            return Ok(staged);
        }
        let mut budget = Budget::default();
        for (index, image) in images.iter().enumerate() {
            if !budget.add(image.receipt.kind == "image", image.data.len())
                || images[..index]
                    .iter()
                    .any(|other| other.receipt.id == image.receipt.id)
            {
                return Err(INVALID);
            }
            staged.pictures.push(image.picture()?);
        }
        let (root, folder) = folder()?;
        staged.root = root;
        for (picture, image) in staged.pictures.iter().zip(images) {
            let path = picture.path(&folder).ok_or(INVALID)?;
            if picture.document.is_some() {
                saved_file::save_document(&staged.root, &folder, picture, &image.data)
                    .map_err(|_| Rejection::CouldNotSave)?;
                staged.provisional.push(path);
                continue;
            }
            let new = saved_file::prepare(&folder, |file| file.write_all(&image.data))
                .map_err(|_| Rejection::CouldNotSave)?;
            new.as_file()
                .sync_all()
                .map_err(|_| Rejection::CouldNotSave)?;
            new.persist_noclobber(&path)
                .map_err(|_| Rejection::CouldNotSave)?;
            staged.provisional.push(path);
        }
        Ok(staged)
    }

    pub(super) fn message(&self, text: &str) -> Message {
        Message {
            text: text.into(),
            pictures: self.pictures.clone(),
        }
    }

    pub(super) fn keep(&mut self) {
        self.provisional.clear();
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        for file in &self.provisional {
            let _ = saved_file::remove_attachment(&self.root, file);
        }
    }
}
