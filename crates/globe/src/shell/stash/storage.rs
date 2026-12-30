//! Each prompt and its attachments appear together in one private directory.
//! Only the local window writes here. A picker keeps the directory's ID, never a row number.
use crate::{history::millis, pictures, saved_file};
use globe_core::session::{
    Picture,
    attachments::{Budget, MAX_FILES},
};
use globe_engine::{
    engine::ThreadHandle,
    thread::{Action, Message, Thread},
};
use rustix::fs::{Mode, OFlags};
use std::{
    cmp::Reverse,
    fs,
    io::{self, ErrorKind, Read, Write},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};
use uuid::Uuid;

const LIMIT: usize = 100;
const DRAFT: &str = "draft.json";
const MAX_DRAFT: u64 = 4 << 20;

pub(super) struct Stash(PathBuf);

pub(super) struct Preview {
    pub id: Uuid,
    pub title: String,
    pub attachments: Option<String>,
    pub when: u64,
}

fn read(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = fs::File::from(rustix::fs::open(path, flags, Mode::empty())?);
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > limit {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let folder = path.parent().ok_or(ErrorKind::InvalidInput)?;
    let file = saved_file::prepare(folder, |file| file.write_all(bytes))?;
    file.as_file().sync_all()?;
    file.persist_noclobber(path)?;
    Ok(())
}

fn attachment<'a>(
    folder: &Path,
    pic: &'a Picture,
    budget: &mut Budget,
) -> io::Result<(Vec<u8>, &'a str)> {
    if let Some(doc) = &pic.document {
        if !budget.add(false, doc.size_bytes) {
            return Err(io::Error::other(pictures::LIMIT));
        }
        let ext = globe_core::session::attachments::extension(&doc.name);
        return Ok((pic.document_bytes(folder)?, ext));
    }
    let path = pic.path(folder).ok_or(ErrorKind::InvalidData)?;
    let bytes = read(&path, pictures::LARGEST_SENT as u64)?;
    if !budget.add(true, bytes.len()) {
        return Err(io::Error::other(pictures::LIMIT));
    }
    let format = image::guess_format(&bytes).map_err(io::Error::other)?;
    let extension = match format {
        image::ImageFormat::Jpeg => "jpg",
        image::ImageFormat::Png => "png",
        _ => return Err(ErrorKind::InvalidData.into()),
    };
    let image = pictures::unpack(&bytes, format).map_err(io::Error::other)?;
    if (image.width(), image.height()) != (pic.width, pic.height) {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok((bytes, extension))
}

impl Stash {
    pub fn open(preferences: &Path) -> io::Result<Self> {
        let folder = preferences.with_file_name("prompt-stash");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&folder)?;
        if !fs::symlink_metadata(&folder)?.is_dir() {
            return Err(ErrorKind::InvalidData.into());
        }
        Ok(Self(folder))
    }

    fn folder(&self, id: Uuid) -> io::Result<PathBuf> {
        let folder = self.0.join(id.to_string());
        if !fs::symlink_metadata(&folder)?.is_dir() {
            return Err(ErrorKind::InvalidData.into());
        }
        Ok(folder)
    }

    fn ids(&self) -> io::Result<Vec<Uuid>> {
        let mut ids = Vec::new();
        for file in fs::read_dir(&self.0)? {
            let name = file?.file_name();
            if let Some(name) = name.to_str()
                && let Ok(id) = Uuid::try_parse(name)
                && id.to_string() == name
            {
                ids.push(id);
            }
        }
        Ok(ids)
    }

    pub fn save(&self, draft: &Message, pictures: Option<&Path>) -> io::Result<()> {
        if self.ids()?.len() >= LIMIT {
            return Err(io::Error::other(
                "The stash holds 100 prompts. Remove one before stashing another.",
            ));
        }
        let bytes = serde_json::to_vec(draft)?;
        if bytes.len() as u64 > MAX_DRAFT || draft.pictures.len() > MAX_FILES {
            return Err(io::Error::other("The draft is too large to stash."));
        }
        let folder = tempfile::tempdir_in(&self.0)?;
        let mut budget = Budget::default();
        for pic in &draft.pictures {
            let source = pictures.ok_or(ErrorKind::NotFound)?;
            let (data, _) = attachment(source, pic, &mut budget)?;
            if pic.document.is_some() {
                saved_file::save_document(folder.path(), folder.path(), pic, &data)?;
            } else {
                write(&folder.path().join(&pic.file), &data)?;
            }
        }
        write(&folder.path().join(DRAFT), &bytes)?;
        fs::rename(folder.path(), self.0.join(Uuid::new_v4().to_string()))?;
        fs::File::open(&self.0)?.sync_all()
    }

    fn draft(&self, id: Uuid) -> io::Result<Message> {
        let bytes = read(&self.folder(id)?.join(DRAFT), MAX_DRAFT)?;
        let draft: Message = serde_json::from_slice(&bytes)?;
        if draft.is_blank() || draft.pictures.len() > MAX_FILES {
            return Err(ErrorKind::InvalidData.into());
        }
        Ok(draft)
    }

    pub fn list(&self) -> io::Result<Vec<Preview>> {
        let mut entries = Vec::new();
        for id in self.ids()? {
            let when = self
                .folder(id)
                .and_then(fs::metadata)
                .and_then(|m| m.modified())
                .map_or(0, millis);
            let (title, attachments) = match self.draft(id) {
                Ok(draft) => {
                    let title: String = draft.text.trim().chars().take(180).collect();
                    let title = title.replace(['\r', '\n', '\t'], " ");
                    (
                        if title.is_empty() {
                            "Attachments".into()
                        } else {
                            title
                        },
                        (!draft.pictures.is_empty()).then(|| pictures::label(&draft.pictures)),
                    )
                }
                Err(_) => ("Unreadable prompt".into(), None),
            };
            entries.push(Preview {
                id,
                title,
                attachments,
                when,
            });
        }
        entries.sort_by_key(|entry| Reverse(entry.when));
        Ok(entries)
    }

    pub fn restore(
        &self,
        id: Uuid,
        thread: &ThreadHandle,
        have: &[Picture],
    ) -> io::Result<Message> {
        let folder = self.folder(id)?;
        let mut draft = self.draft(id)?;
        let current = thread.read(Thread::pictures_folder).unwrap_or_default();
        let mut budget =
            Budget::stored(have, &current).ok_or_else(|| io::Error::other(pictures::LIMIT))?;
        let mut restored = Vec::new();
        for mut pic in draft.pictures {
            let save = || {
                let (data, ext) = attachment(&folder, &pic, &mut budget)?;
                pic.file = format!("{}.{ext}", Uuid::new_v4());
                if pic.document.is_some() {
                    thread
                        .save_document(&pic, &data)
                        .map_err(io::Error::other)?;
                } else {
                    thread
                        .save_picture(&pic.file, data)
                        .map_err(io::Error::other)?;
                }
                Ok(pic)
            };
            match save() {
                Ok(pic) => restored.push(pic),
                Err(error) => {
                    discard(thread, restored);
                    return Err(error);
                }
            }
        }
        draft.pictures = restored;
        Ok(draft)
    }

    pub fn remove(&self, id: Uuid) -> io::Result<()> {
        let gone = tempfile::tempdir_in(&self.0)?;
        fs::rename(self.folder(id)?, gone.path().join("removed"))?;
        gone.close()
    }
}

pub(super) fn discard(thread: &ThreadHandle, pictures: Vec<Picture>) {
    for picture in pictures {
        let _ = thread.desk(Action::Discard(picture));
    }
}

#[cfg(test)]
mod tests {
    use super::{DRAFT, Message, Stash};
    use globe_core::session::Picture;
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };

    #[test]
    fn stash_never_evicts_an_entry_and_removes_only_the_chosen_id() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("spaces.json");
        let stash = Stash::open(&file).unwrap();
        for n in 0..100 {
            stash
                .save(&Message::from(format!("draft {n}")), None)
                .unwrap();
        }
        let stash = Stash::open(&file).unwrap();
        let before = stash.list().unwrap();
        assert_eq!(before.len(), 100);
        assert!(stash.save(&Message::from("one too many"), None).is_err());
        for entry in &before {
            assert_eq!(stash.draft(entry.id).unwrap().text, entry.title);
        }
        let removed = before[23].id;
        stash.remove(removed).unwrap();
        stash.save(&Message::from("replacement"), None).unwrap();
        assert!(stash.remove(removed).is_err());
        assert_eq!(stash.list().unwrap().len(), 100);
        let kept = stash.folder(before[0].id).unwrap().join(DRAFT);
        assert_eq!(
            fs::metadata(&kept).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::write(&kept, "incomplete").unwrap();
        assert!(stash.draft(before[0].id).is_err());
        assert_eq!(stash.list().unwrap().len(), 100);
        assert!(stash.save(&Message::from("still too many"), None).is_err());
        assert_eq!(fs::read_to_string(kept).unwrap(), "incomplete");
    }

    #[test]
    fn stash_rejects_missing_damaged_and_redirected_pictures_as_a_unit() {
        let root = tempfile::tempdir().unwrap();
        let stash = Stash::open(&root.path().join("spaces.json")).unwrap();
        let pictures = root.path().join("pictures");
        fs::create_dir(&pictures).unwrap();
        image::RgbImage::new(16, 8)
            .save(root.path().join("private.png"))
            .unwrap();
        symlink(root.path().join("private.png"), pictures.join("link.png")).unwrap();
        fs::write(pictures.join("invalid.png"), "not a picture").unwrap();
        for file in ["missing.png", "../private.png", "link.png", "invalid.png"] {
            let message = Message {
                text: "with a picture".into(),
                pictures: vec![Picture {
                    document: None,
                    file: file.into(),
                    width: 16,
                    height: 8,
                }],
            };
            assert!(stash.save(&message, Some(&pictures)).is_err());
            assert!(stash.list().unwrap().is_empty());
        }
        assert!(stash.save(&Message::from("healthy"), None).is_ok());
    }
}
