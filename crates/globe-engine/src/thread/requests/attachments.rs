//! The picker and remote uploader prepare private files without the thread lock.
//! Only the owner of the still-open request can move them into its history.
use super::{Ask, Command, Decision, Refusal, RequestId, Thread};
use crate::saved_file;
use globe_core::session::{
    AttachedAnswer, Event,
    attachments::{self, AnswerAttachment, AnswerFile, Media},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs,
    io::{self, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};
use tempfile::TempDir;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnswerBatch {
    opened_at: u64,
    token: String,
    files: Vec<AnswerAttachment>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct AnswerTarget {
    root: PathBuf,
    folder: PathBuf,
    opened_at: u64,
    allowed: Vec<bool>,
}

pub struct StagedAnswer {
    _directory: TempDir,
    batch: AnswerBatch,
}

impl StagedAnswer {
    pub fn batch(&self) -> AnswerBatch {
        self.batch.clone()
    }
}

pub(in crate::thread) struct PendingAnswer {
    answer: AttachedAnswer,
    provisional: Option<PathBuf>,
}

impl PendingAnswer {
    pub(in crate::thread) fn request(&self) -> &RequestId {
        &self.answer.request
    }
}

impl Drop for PendingAnswer {
    fn drop(&mut self) {
        if let Some(folder) = &self.provisional {
            discard(folder, &self.answer.files);
        }
    }
}

fn discard(folder: &Path, files: &[AnswerAttachment]) {
    if !AnswerAttachment::valid_set(files)
        || !fs::symlink_metadata(folder).is_ok_and(|m| m.is_dir())
        || !folder
            .parent()
            .is_some_and(|parent| fs::symlink_metadata(parent).is_ok_and(|m| m.is_dir()))
    {
        return;
    }
    for file in files {
        let _ = fs::remove_file(destination(folder, file));
    }
    let _ = fs::remove_dir(folder);
}

impl Thread {
    pub fn answer_target(&self) -> Option<AnswerTarget> {
        let request = self.record.session.requests().first()?;
        self.answerable(&request.id).ok()?;
        let Ask::Question { questions, .. } = &request.ask else {
            return None;
        };
        let mut seen = HashSet::new();
        if !self.record.valid_id()
            || !self.record.session.turn_open()
            || !questions.iter().any(|q| q.allow_custom_answer)
            || questions.iter().any(|q| !seen.insert(&q.text))
        {
            return None;
        }
        let archive = self.archive()?;
        let root = std::path::absolute(archive.root()).ok()?;
        let folder = self.pictures_folder()?.with_file_name("answers");
        Some(AnswerTarget {
            folder: root.join(folder.strip_prefix(archive.root()).ok()?),
            root,
            opened_at: request.opened_at,
            allowed: questions.iter().map(|q| q.allow_custom_answer).collect(),
        })
    }

    pub(in crate::thread) fn record_answer_event(&mut self, mut event: Event) -> Event {
        if let Event::Sent(Command::Answer {
            request,
            decision: Decision::Allow { .. },
        }) = &event
            && let Some(mut pending) = self.pending_answer.take_if(|p| p.request() == request)
        {
            pending.provisional = None;
            return Event::QuestionAnswered(pending.answer.clone());
        }
        // Claude echoes the complete answer in its tool result, including
        // our private paths. Remove only references this thread generated.
        if let Event::ToolFinished { output, .. } = &mut event
            && output.contains("/answers/")
            && output.contains("Attached ")
            && let Some(pictures) = self.pictures_folder()
            && let Ok(folder) = std::path::absolute(pictures.with_file_name("answers"))
        {
            for answer in self
                .record
                .session
                .turns()
                .iter()
                .rev()
                .flat_map(|turn| &turn.question_answers)
            {
                for file in &answer.files {
                    if output.contains(&file.id)
                        && let Some(reference) =
                            file_reference(&folder.join(answer.opened_at.to_string()), file)
                    {
                        *output =
                            output.replace(&reference, &format!("Attached {}", file.media.kind()));
                    }
                }
                if !output.contains("/answers/") {
                    break;
                }
            }
        }
        event
    }
}

fn file_reference(folder: &Path, file: &AnswerAttachment) -> Option<String> {
    attachments::file_reference(file.media.kind(), &file.name, &destination(folder, file))
}

fn destination(folder: &Path, file: &AnswerAttachment) -> PathBuf {
    let ext = match file.media {
        Media::Png => "png",
        Media::Jpeg => "jpg",
        Media::File => attachments::extension(&file.name),
    };
    folder.join(format!("{}.{ext}", file.id))
}

impl AnswerTarget {
    pub(crate) fn discard_saved(folder: &Path, answer: &AttachedAnswer) {
        discard(
            &folder.join("answers").join(answer.opened_at.to_string()),
            &answer.files,
        );
    }

    fn accepts(&self, file: &AnswerAttachment) -> bool {
        self.allowed.get(file.question) == Some(&true)
    }

    pub fn stage(&self, files: &[AnswerFile]) -> Result<StagedAnswer, String> {
        if !AnswerFile::valid(files) || files.iter().any(|f| !self.accepts(&f.info)) {
            return Err("Check the files and questions before answering.".into());
        }
        self.save(files)
            .map_err(|_| "Could not save the answer files privately.".into())
    }

    fn save(&self, files: &[AnswerFile]) -> io::Result<StagedAnswer> {
        let permissions = saved_file::private_folder(&self.root, &self.folder, true)?;
        let directory = tempfile::Builder::new()
            .permissions(permissions)
            .prefix(&format!(".pending-{}-", self.opened_at))
            .rand_bytes(24)
            .tempdir_in(&self.folder)?;
        let token = directory
            .path()
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or(io::ErrorKind::InvalidData)?
            .to_owned();
        for file in files {
            let saved = saved_file::prepare(directory.path(), |out| out.write_all(&file.data))?;
            saved.as_file().sync_all()?;
            saved.persist_noclobber(destination(directory.path(), &file.info))?;
        }
        Ok(StagedAnswer {
            _directory: directory,
            batch: AnswerBatch {
                opened_at: self.opened_at,
                token,
                files: files.iter().map(|file| file.info.clone()).collect(),
            },
        })
    }

    fn history(&self) -> PathBuf {
        self.folder.join(self.opened_at.to_string())
    }

    /// Includes paths in the form's length checks before the user submits it.
    pub fn choices(
        &self,
        answers: &[Vec<String>],
        files: &[AnswerAttachment],
    ) -> Option<Vec<Vec<String>>> {
        if answers.len() != self.allowed.len() || !AnswerAttachment::valid_set(files) {
            return None;
        }
        let mut choices = answers.to_vec();
        let mut attached = vec![false; choices.len()];
        let history = self.history();
        for file in files {
            if !self.accepts(file) {
                return None;
            }
            let slot = &mut choices[file.question];
            let more = std::mem::replace(&mut attached[file.question], true);
            if !more {
                let mut answer = slot.join(", ");
                if !answer.is_empty() {
                    answer.push_str("\n\n");
                }
                *slot = vec![answer];
            }
            let text = slot.first_mut()?;
            if more {
                text.push('\n');
            }
            text.push_str(&file_reference(&history, file)?);
        }
        Some(choices)
    }

    pub(super) fn claim(
        &self,
        thread: &Thread,
        id: &RequestId,
        answers: &[Vec<String>],
        batch: AnswerBatch,
    ) -> Result<(Vec<Vec<String>>, PendingAnswer), Refusal> {
        if batch.opened_at != self.opened_at
            || thread.archive().and_then(|a| a.writable_root()).is_none()
            || !batch
                .token
                .strip_prefix(&format!(".pending-{}-", self.opened_at))
                .is_some_and(|token| {
                    token.len() == 24 && token.bytes().all(|b| b.is_ascii_alphanumeric())
                })
        {
            return Err(Refusal::NotOpen);
        }
        let choices = self
            .choices(answers, &batch.files)
            .ok_or(Refusal::Unanswered)?;
        let pending = self.folder.join(&batch.token);
        let history = self.history();
        if saved_file::private_folder(&self.root, &self.folder, false).is_err()
            || !fs::symlink_metadata(&pending).is_ok_and(|m| m.is_dir() && m.mode() & 0o077 == 0)
            || !fs::read_dir(&pending)
                .is_ok_and(|dir| dir.take(batch.files.len() + 1).count() == batch.files.len())
            || batch.files.iter().any(|file| {
                !fs::symlink_metadata(destination(&pending, file)).is_ok_and(|m| {
                    m.is_file()
                        && m.nlink() == 1
                        && m.mode() & 0o077 == 0
                        && m.len() == file.size_bytes as u64
                })
            })
            || history.try_exists().unwrap_or(true)
            || fs::rename(&pending, &history).is_err()
        {
            return Err(Refusal::Failed(
                "The files for this answer are no longer available.".into(),
            ));
        }
        let labels = answers.iter().map(|set| set.join(", ")).collect();
        Ok((
            choices,
            PendingAnswer {
                answer: AttachedAnswer {
                    request: id.clone(),
                    opened_at: self.opened_at,
                    answers: labels,
                    files: batch.files,
                },
                provisional: Some(history),
            },
        ))
    }
}
