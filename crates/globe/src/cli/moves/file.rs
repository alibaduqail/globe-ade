//! The terminal and the desktop must present the same move and confirm exactly
//! that move. Reviewing has no side effects. Dropping a review cancels it.
use super::{
    Action, Arrival, Command, Imported, Package, Reply, Review, delivery, destination, incoming,
    line, outgoing, read, send, write,
};
use globe_engine::engine::cli::ProjectRef;
use std::{
    fs::File,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

type Host<'a> = &'a dyn Fn(Command) -> Result<Reply, String>;

const MOVED: &str = "The destination folder changed. Choose the file again. Nothing was written.";
const REPLACED: &str = "The move file changed. Open it again to review the new contents.";

pub(crate) struct Receipt {
    pub text: String,
    pub thread_id: Option<String>,
}

pub(super) enum Source {
    File(PathBuf),
    Inbox(String),
}

impl Source {
    fn load(&self) -> Result<Package, String> {
        match self {
            Self::File(path) => read(path),
            Self::Inbox(id) => delivery::load(id),
        }
    }
}

pub(super) struct Prepared {
    pub text: String,
    pub operation: Operation,
}

pub(super) enum Operation {
    Export {
        review: Box<Review>,
        file: PathBuf,
        directory: File,
    },
    Import {
        source: Source,
        approved: Box<Arrival>,
    },
}

// Keep a handle open while the user reads the review. Even if the folder
// is removed, its inode cannot be reused by a replacement at the same path.
fn folder(file: &Path) -> Result<File, String> {
    use rustix::fs::{Mode, OFlags, open};
    let parent = file.parent().ok_or(MOVED)?;
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = open(parent, flags, Mode::empty()).map_err(|_| MOVED)?;
    Ok(File::from(fd))
}

fn check_folder(file: &Path, selected: &File) -> Result<(), String> {
    let parent = file.parent().ok_or(MOVED)?;
    let then = selected.metadata().map_err(|_| MOVED)?;
    let now = parent.symlink_metadata().map_err(|_| MOVED)?;
    if !now.is_dir()
        || (then.dev(), then.ino()) != (now.dev(), now.ino())
        || parent.canonicalize().as_deref().ok() != Some(parent)
    {
        return Err(MOVED.into());
    }
    Ok(())
}

impl Prepared {
    pub(super) fn export(
        host: Host<'_>,
        thread: String,
        files: Option<Vec<String>>,
        file: PathBuf,
    ) -> Result<Self, String> {
        let review: Review = send(host, Action::Review { thread, files })?;
        let file = destination(&file, &review)?;
        Ok(Self {
            text: format!(
                "Save as  {}\n\n{}",
                line(&file.to_string_lossy()),
                outgoing(&review, None),
            ),
            operation: Operation::Export {
                directory: folder(&file)?,
                review: Box::new(review),
                file,
            },
        })
    }

    pub(super) fn import(
        host: Host<'_>,
        project: ProjectRef,
        source: Source,
    ) -> Result<Self, String> {
        let package = Box::new(source.load()?);
        let arrival: Arrival = send(
            host,
            Action::Inspect {
                project,
                package: package.clone(),
            },
        )?;
        let from = match &source {
            Source::File(file) => line(&file.to_string_lossy()),
            Source::Inbox(_) => "Globe inbox".to_owned(),
        };
        Ok(Self {
            text: format!("From  {from}\n\n{}", incoming(&package, &arrival)),
            operation: Operation::Import {
                source,
                approved: Box::new(arrival),
            },
        })
    }
}

impl Operation {
    pub(super) fn finish(self, host: Host<'_>) -> Result<Receipt, String> {
        match self {
            Self::Export {
                file,
                directory,
                review,
            } => {
                // The host compares the source with the approved state again.
                // Git can take time, so check the folder after it returns too.
                check_folder(&file, &directory)?;
                if destination(&file, &review)? != file {
                    return Err(MOVED.into());
                }
                let package: Package = send(host, Action::Export(review))?;
                let fingerprint = package.fingerprint()?;
                check_folder(&file, &directory)?;
                write(&file, &package)?;
                Ok(Receipt {
                    text: format!(
                        "Wrote {}\nFingerprint  {fingerprint}\n\nCarry the file to the other computer and import it in Globe or run\n  globe move import FILE --project /absolute/project/path",
                        line(&file.to_string_lossy())
                    ),
                    thread_id: None,
                })
            }
            Self::Import { source, approved } => {
                // Do not keep a Git pack in the window while someone reads the
                // review. Reopen it and bind the bytes to the host's fingerprint.
                let package = Box::new(source.load()?);
                if package.fingerprint()? != approved.fingerprint {
                    return Err(REPLACED.into());
                }
                let done: Imported = send(host, Action::Import { approved, package })?;
                let what = if done.created {
                    "Imported"
                } else {
                    "This file was already imported. Nothing changed."
                };
                Ok(Receipt {
                    text: format!(
                        "{what}\nThread    {}\nCheckout  {}\n\nThe conversation is idle and asks before each change. Delete the file from both computers.",
                        line(&done.thread_id),
                        line(&done.checkout.to_string_lossy())
                    ),
                    thread_id: Some(done.thread_id),
                })
            }
        }
    }
}
