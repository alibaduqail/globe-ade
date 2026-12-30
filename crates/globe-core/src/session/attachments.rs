//! Draft bytes never enter a session, its snapshots, or the window's thread mirror.

use super::{Picture, Turn};
use rustix::fs::{Mode, OFlags, open, openat};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::File,
    io::{self, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::Arc,
};
use uuid::{Uuid, Variant};

pub const MAX_FILES: usize = 100;
pub const MAX_IMAGES: usize = 10;
pub const MAX_IMAGE_BYTES: usize = 3_700_000;
pub const MAX_BYTES: usize = 30 << 20;

impl Turn {
    pub fn message_attachments(&self) -> impl Iterator<Item = &Picture> {
        self.pictures
            .iter()
            .chain(self.followups.iter().flat_map(|message| &message.pictures))
    }
}

#[derive(Clone, Copy, Default)]
pub struct Budget {
    files: usize,
    images: usize,
    bytes: usize,
}

impl Budget {
    pub fn add(&mut self, image: bool, size: usize) -> bool {
        if self.files == MAX_FILES
            || !(1..=MAX_BYTES - self.bytes).contains(&size)
            || (image && (self.images == MAX_IMAGES || size > MAX_IMAGE_BYTES))
        {
            return false;
        }
        self.files += 1;
        self.images += usize::from(image);
        self.bytes += size;
        true
    }

    pub fn stored(pictures: &[Picture], folder: &Path) -> Option<Self> {
        let mut budget = Self::default();
        for picture in pictures {
            let bytes = if let Some(doc) = &picture.document {
                picture.document_id()?;
                doc.size_bytes
            } else {
                let meta = picture.path(folder)?.symlink_metadata().ok()?;
                if !meta.is_file() {
                    return None;
                }
                usize::try_from(meta.len()).ok()?
            };
            if !budget.add(picture.document.is_none(), bytes) {
                return None;
            }
        }
        Some(budget)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Document {
    pub name: String,
    pub size_bytes: usize,
}

impl Picture {
    fn open_document(&self, folder: &Path) -> io::Result<(PathBuf, File)> {
        let bad = io::ErrorKind::InvalidData;
        let document = self.document.as_ref().ok_or(bad)?;
        let path = self.path(folder).ok_or(bad)?;
        let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
        let base = open(folder, flags | OFlags::DIRECTORY, Mode::empty())?;
        let directory = openat(&base, "files", flags | OFlags::DIRECTORY, Mode::empty())?;
        let file = File::from(openat(directory, self.file.as_str(), flags, Mode::empty())?);
        let meta = file.metadata()?;
        if !meta.is_file()
            || meta.nlink() != 1
            || meta.mode() & 0o077 != 0
            || meta.len() != document.size_bytes as u64
        {
            return Err(bad.into());
        }
        Ok((path, file))
    }

    pub fn document_bytes(&self, folder: &Path) -> io::Result<Vec<u8>> {
        let (_, file) = self.open_document(folder)?;
        let mut data = Vec::new();
        file.take(MAX_BYTES as u64 + 1).read_to_end(&mut data)?;
        if self
            .document
            .as_ref()
            .is_none_or(|doc| doc.size_bytes != data.len())
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(data)
    }

    pub fn document_path(&self, folder: &Path) -> Option<PathBuf> {
        let (path, _) = self.open_document(folder).ok()?;
        std::path::absolute(path).ok()
    }

    pub(crate) fn document_reference(&self, folder: &Path) -> Option<String> {
        let document = self.document.as_ref()?;
        file_reference("file", &document.name, &self.document_path(folder)?)
    }
}

pub fn extension(name: &str) -> &str {
    Path::new(name)
        .extension()
        .and_then(|s| s.to_str())
        .filter(|s| (1..=12).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric()))
        .unwrap_or("bin")
}

pub fn valid_id(id: &str) -> bool {
    Uuid::try_parse(id).is_ok_and(|parsed| {
        parsed.get_variant() == Variant::RFC4122
            && parsed.get_version_num() == 4
            && parsed.to_string() == id
    })
}

pub fn file_reference(kind: &str, name: &str, path: &Path) -> Option<String> {
    let name = serde_json::to_string(name).ok()?;
    let path = serde_json::to_string(path.to_str()?).ok()?;
    Some(format!("Attached {kind} {name}: {path}"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Media {
    File,
    Png,
    Jpeg,
}

impl Media {
    pub fn kind(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Png | Self::Jpeg => "image",
        }
    }

    pub fn mime(self) -> &'static str {
        match self {
            Self::File => "application/octet-stream",
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnswerAttachment {
    pub question: usize,
    pub id: String,
    pub name: String,
    pub media: Media,
    pub size_bytes: usize,
}

impl AnswerAttachment {
    pub fn valid_name(name: &str) -> bool {
        !matches!(name, "" | "." | "..")
            && name.trim() == name
            && name.encode_utf16().count() <= 255
            && !name.contains(['/', '\\'])
            && !matches!(name.as_bytes(), [b'A'..=b'Z' | b'a'..=b'z', b':', ..])
            && !name.chars().any(char::is_control)
    }

    pub fn valid_set<'a>(files: impl IntoIterator<Item = &'a Self>) -> bool {
        let mut ids = HashSet::new();
        let mut budget = Budget::default();
        for file in files {
            if !ids.insert(&file.id)
                || !valid_id(&file.id)
                || !Self::valid_name(&file.name)
                || !budget.add(file.media != Media::File, file.size_bytes)
            {
                return false;
            }
        }
        !ids.is_empty()
    }
}

#[derive(Clone)]
pub struct AnswerFile {
    pub info: AnswerAttachment,
    pub data: Arc<[u8]>,
}

impl AnswerFile {
    pub fn new(question: usize, name: String, media: Media, data: Vec<u8>) -> Option<Self> {
        let info = AnswerAttachment {
            question,
            id: Uuid::new_v4().to_string(),
            name,
            media,
            size_bytes: data.len(),
        };
        let file = Self {
            info,
            data: data.into(),
        };
        Self::valid(std::slice::from_ref(&file)).then_some(file)
    }

    pub fn valid(files: &[Self]) -> bool {
        AnswerAttachment::valid_set(files.iter().map(|f| &f.info))
            && files.iter().all(|file| {
                file.info.size_bytes == file.data.len()
                    && match file.info.media {
                        Media::File => true,
                        Media::Png => file.data.starts_with(b"\x89PNG\r\n\x1a\n"),
                        Media::Jpeg => file.data.starts_with(b"\xff\xd8\xff"),
                    }
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answer_sets_share_one_budget_and_reject_duplicate_or_unsafe_files() {
        let file = |i| AnswerFile::new(i, "notes.txt".into(), Media::File, vec![1]).unwrap();
        let mut set: Vec<_> = (0..100).map(|i| file(i % 3)).collect();
        assert!(AnswerFile::valid(&set));
        set.push(file(0));
        assert!(!AnswerFile::valid(&set));
        assert!(!AnswerFile::valid(&[set[0].clone(), set[0].clone()]));
        let mut bad = set[0].clone();
        bad.info.id = "../not-a-receipt".into();
        assert!(!AnswerFile::valid(&[bad]));
        for name in ["../secret", "bad\nname", "a\\b", "", ".", "..", "D:temp"] {
            assert!(AnswerFile::new(0, name.into(), Media::File, vec![1]).is_none());
        }
        assert!(AnswerFile::new(0, "empty".into(), Media::File, vec![]).is_none());
        assert!(AnswerFile::new(0, "broken.png".into(), Media::Png, vec![1]).is_none());
    }
}
