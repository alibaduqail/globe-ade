use super::{
    Capability, Path, PathBuf, Rejection, Thread, ThreadHandle, TransferState, cli, policy, visible,
};
use crate::{
    history::{Record, RepositoryFork, Source},
    models::Model,
};
use globe_core::{
    portable::{ThreadCopy, shareable_text},
    runtime::repositories::Approval,
    session::Session,
};
use serde::{Deserialize, Deserializer};

pub(super) const CHANGED: &str =
    "Choose a separate tracked repository with current local agent access in this project.";

pub(super) fn path<'de, D: Deserializer<'de>>(de: D) -> Result<Option<PathBuf>, D::Error> {
    let path = PathBuf::from(String::deserialize(de)?);
    if !path.is_absolute() {
        return Err(serde::de::Error::custom(CHANGED));
    }
    Ok(Some(path))
}

pub(super) fn resolve(
    caller: &ThreadHandle,
    project: &Path,
    path: &Path,
) -> Result<RepositoryFork, Rejection> {
    policy::current()
        .require(Capability::Desktop)
        .map_err(Rejection::Failed)?;
    let archive = caller.engine.archive().ok_or(Rejection::CouldNotSave)?;
    let store = archive.writable_root().ok_or(Rejection::CouldNotSave)?;
    let destination =
        Approval::for_transfer(store, project, path).ok_or(Rejection::Invalid(CHANGED))?;
    let checked = destination
        .pinned_workspace()
        .check()
        .map_err(|_| Rejection::Invalid(CHANGED))?;
    Ok(RepositoryFork {
        destination,
        head: checked.head().map(str::to_owned),
        branch: checked.branch().map(str::to_owned),
    })
}

impl RepositoryFork {
    pub(crate) fn authorized(&self, thread: &Thread) -> bool {
        let Some(root) = thread.archive().and_then(|archive| archive.writable_root()) else {
            return false;
        };
        policy::current().allows(Capability::Desktop)
            && Approval::for_transfer(root, &thread.record().project, self.destination.path())
                .as_ref()
                == Some(&self.destination)
    }

    pub(super) fn review(
        &self,
        project: &Path,
        run: &str,
        copy: &ThreadCopy,
        title: Option<&str>,
    ) -> Result<cli::workflows::Confirmation, Rejection> {
        let safe = |s: &str| !s.chars().any(char::is_control) && visible(s) == s;
        let branch = self.branch.as_deref().unwrap_or("(detached)");
        let head = self.head.as_deref().unwrap_or("(no commit)");
        if !project.to_str().is_some_and(safe)
            || !safe(branch)
            || !safe(head)
            || !safe(run)
            || title.is_some_and(|s| !safe(s) || !shareable_text(s))
        {
            return Err(Rejection::Invalid(
                "Review the repository and choose a shareable title.",
            ));
        }
        let mut details = format!(
            "Destination: {}\nBranch: {branch}\nCommit: {head}\nSource run: {run}\nTitle: {}\n\nCopy only the text below. No files move and no turn starts. The requesting agent can send supervised follow-ups in this repository. The first starts a fresh session.\n\nOmitted exchanges: {}",
            self.destination.path().display(),
            title.map(str::trim).unwrap_or("Repository conversation"),
            copy.omitted
        );
        for turn in &copy.turns {
            details.push_str("\n\nUser\n");
            details.push_str(&turn.user);
            details.push_str("\n\nAssistant\n");
            details.push_str(&turn.assistant);
        }
        Ok(cli::workflows::Confirmation {
            project: project.to_owned(),
            action: "Fork in repository".into(),
            details,
        })
    }

    // The imported prefix can omit exchanges. Its length is not a parent run index.
    pub(super) fn inherited_from(&self, source: &Thread, target: &Thread, count: usize) -> bool {
        let Some(receipt) = source.record().transfers.values().find(
            |t| matches!(&t.state, TransferState::RepositoryFork(fork) if fork.as_ref() == self),
        ) else {
            return false;
        };
        if receipt.source != target.id()
            || target.record().turn_for_run(&receipt.source_run) != Some(receipt.turn)
        {
            return false;
        }
        let Ok(copy) = target.repository_copy(receipt.turn) else {
            return false;
        };
        if copy.turns.len() != count {
            return false;
        }
        let mut prefix = Session::new();
        for turn in copy.turns {
            prefix.import_exchange(turn.user, turn.assistant);
        }
        source.record().session.turns().get(..count) == Some(prefix.turns())
    }

    pub(super) fn verify_return(
        &self,
        caller: &ThreadHandle,
        project: &Path,
    ) -> Result<(), Rejection> {
        if &resolve(caller, project, self.destination.path())? != self {
            return Err(Rejection::Invalid(CHANGED));
        }
        Ok(())
    }

    pub(super) fn confirm_return(
        &self,
        caller: &ThreadHandle,
        key: &str,
        peer: Option<&std::os::unix::net::UnixStream>,
        project: &Path,
        parent: &str,
        transfer: &super::ContextTransfer,
    ) -> Result<Self, Rejection> {
        let current = resolve(caller, project, self.destination.path())?;
        if current.destination != self.destination
            || current.branch != self.branch
            || current.branch.is_none() && current.head != self.head
        {
            return Err(Rejection::Invalid(CHANGED));
        }
        let branch = current.branch.as_deref().unwrap_or("(detached)");
        let head = current
            .head
            .as_deref()
            .and_then(|h| h.get(..12))
            .unwrap_or("(no commit)");
        let TransferState::Pending { text, .. } = &transfer.state else {
            return Err(Rejection::Invalid(CHANGED));
        };
        if visible(text) != text.as_str()
            || visible(branch) != branch
            || !shareable_text(text)
            || !project.to_str().is_some_and(|p| visible(p) == p)
        {
            return Err(Rejection::Invalid(
                "Choose a reply that can be reviewed safely.",
            ));
        }
        let details = format!(
            "Source repository: {}\nBranch: {branch}\nCommit: {head}\nSource run: {}\nParent thread: {parent}\nProject folder: {}\n\nInclude only these excerpts in the parent's next ordinary prompt. No files move and no turn starts.\n\n{text}",
            self.destination.path().display(),
            transfer.source_run,
            project.display()
        );
        super::confirm(
            caller,
            key,
            peer,
            cli::workflows::Confirmation {
                project: project.to_owned(),
                action: "Return repository excerpts".into(),
                details,
            },
        )?;
        Ok(current)
    }

    pub(super) fn install(
        &self,
        record: &mut Record,
        copy: &ThreadCopy,
        model: &Model,
    ) -> TransferState {
        record.title = "Repository conversation".into();
        record.session = Session::new();
        record.fork = None;
        record.sources.clear();
        if let Some(parent) = &mut record.parent {
            parent.turn = copy.turns.len();
        }
        for (index, turn) in copy.turns.iter().enumerate() {
            record
                .session
                .import_exchange(turn.user.clone(), turn.assistant.clone());
            record.sources.insert(
                index,
                Source {
                    model: model.clone(),
                    external_author: Some("Previous assistant".into()),
                    ..Source::default()
                },
            );
        }
        TransferState::RepositoryFork(Box::new(self.clone()))
    }
}
