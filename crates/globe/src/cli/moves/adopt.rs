//! Bring a conversation to a computer that doesn't have its project yet. The
//! person names the repository and a new folder. A package names neither, so a
//! sender can't choose what this computer downloads or where it goes.
use super::{
    Command, Reply, contents,
    file::{Prepared, REPLACED, Source},
    line,
};
use globe_core::git::{CloneSource, Stop, agent_clone::Destination};
use globe_engine::engine::cli::ProjectRef;
use std::{
    fmt::Write as _,
    io,
    path::{self, Path, PathBuf},
};

const ADDRESS: &str = "Enter an HTTPS address or the full path to a local repository. Globe clones without saved sign-ins or SSH keys.";
const FOLDER: &str = "Choose a new folder outside Globe’s profile.";
const TAKEN: &str = "That folder already exists and isn’t a project in Globe. If this command cloned it, add the folder in Globe ADE with Open folder…, then run the same command again to review the import. Globe never clones over a folder. Nothing was changed.";

/// The HTTPS and local-path forms of [`CloneSource`]. A clone for a move has
/// no credentials, so an SSH address could only fail after the review.
pub(super) fn address(value: &str) -> Result<CloneSource, String> {
    let value = value.trim();
    if !value.starts_with("https://") && !value.starts_with('/') {
        return Err(ADDRESS.into());
    }
    CloneSource::parse(value)
}

/// What the review promises once the clone is there.
#[derive(Clone, Copy)]
pub(super) enum After {
    /// The desktop adds the folder as a project and then reviews the import.
    Adding,
    /// The project list belongs to the window, so the terminal leaves it
    /// alone. The same command, run again, reviews the import.
    Rerun,
}

/// What the recipient agrees to before anything is downloaded.
pub(crate) struct Adoption {
    pub text: String,
    source: Source,
    fingerprint: String,
    address: CloneSource,
    folder: Destination,
}

/// A new checkout that holds no project yet, and the package it was made for.
pub(crate) struct Adopted {
    pub root: PathBuf,
    pub(super) source: Source,
    pub(super) fingerprint: String,
}

impl Adoption {
    pub(super) fn prepare(
        source: Source,
        address: &str,
        folder: &Path,
        profile: &Path,
        after: After,
    ) -> Result<Self, String> {
        let shown = address.trim();
        let address = self::address(shown)?;
        let folder = Destination::inspect(folder.to_str().ok_or(FOLDER)?, profile)?;
        let package = source.load()?;
        package.validate(&package.source)?;
        let fingerprint = package.fingerprint()?;
        let (question, next) = match after {
            After::Adding => (
                "Add a project for this conversation?",
                "Globe downloads its committed files without saved sign-ins, SSH keys, hooks or submodules, runs no setup and adds the new folder as a project.\nThe import has a review of its own next. Nothing is imported yet.\n",
            ),
            After::Rerun => (
                "Clone a repository for this conversation?",
                "Globe downloads its committed files without saved sign-ins, SSH keys, hooks or submodules and runs no setup. This command leaves your projects as they are.\nAdd the folder in Globe ADE, then run the same command again to review the import. Nothing is imported yet.\n",
            ),
        };
        let mut text = format!("{question}\n\n");
        let _ = writeln!(text, "Clone from     {}", line(shown));
        let _ = writeln!(
            text,
            "Into           {}",
            line(&folder.path().to_string_lossy())
        );
        let _ = writeln!(text, "From           {}", source.label());
        let _ = writeln!(text, "Sender         {}", line(&package.source));
        let _ = writeln!(text, "Fingerprint    {fingerprint}");
        contents(
            &mut text,
            &package.title,
            &package.copy,
            &package.payload.manifest,
        );
        text.push_str(
            "\nYou chose this address. The move file names none. Check that the work belongs to this repository.\n",
        );
        text.push_str(next);
        Ok(Self {
            text,
            source,
            fingerprint,
            address,
            folder,
        })
    }

    /// The package must still be the one that was shown, before Git starts and
    /// again before the checkout takes the folder. The folder must still be new.
    pub(super) fn finish(self) -> Result<Adopted, String> {
        let unchanged = || {
            if self.source.load()?.fingerprint()? == self.fingerprint {
                Ok(())
            } else {
                Err(REPLACED.to_owned())
            }
        };
        self.folder
            .clone_if(&self.address, &Stop::default(), unchanged)?;
        Ok(Adopted {
            root: self.folder.path().to_owned(),
            source: self.source,
            fingerprint: self.fingerprint,
        })
    }
}

type Host<'a> = &'a dyn Fn(Command) -> Result<Reply, String>;
type Ask<'a> = &'a dyn Fn(&str, &str) -> Result<bool, String>;

/// `--clone ADDRESS --into FOLDER` in a terminal. Only the Globe ADE window
/// adds projects, so each run goes on from what it finds: a new folder gets a
/// reviewed clone, and a folder that is a project gets the import review.
/// A run never clones twice, never clones over a folder and never imports
/// anywhere but the project at exactly `folder`.
pub(super) fn run(
    host: Host<'_>,
    ask: Ask<'_>,
    source: Source,
    address: &str,
    folder: &Path,
    profile: &Path,
) -> Result<String, String> {
    self::address(address)?;
    let folder = path::absolute(folder).map_err(|_| FOLDER)?;
    if let Some((project, root)) = registered(host, &folder)? {
        let prepared = Prepared::import(host, ProjectRef::Id(project), source, None)?;
        let text = format!(
            "{} is a project already. Nothing is cloned.\n\n{}",
            line(&root.to_string_lossy()),
            prepared.text
        );
        if !ask(&text, "import")? {
            return Ok("Cancelled. Nothing was imported.".into());
        }
        return Ok(prepared.operation.finish(host)?.text);
    }
    match folder.symlink_metadata() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Ok(meta)
            if meta.is_dir()
                && folder
                    .read_dir()
                    .is_ok_and(|mut entries| entries.next().is_none()) => {}
        _ => return Err(TAKEN.into()),
    }
    let adoption = Adoption::prepare(source, address, &folder, profile, After::Rerun)?;
    if !ask(&adoption.text, "clone")? {
        return Ok("Cancelled. Nothing was downloaded.".into());
    }
    let adopted = adoption.finish()?;
    Ok(format!(
        "Cloned into {}\nFingerprint  {}\n\nNothing is imported yet, and your projects are as they were. To go on:\n  1. In Globe ADE, choose Open folder… and pick this folder.\n  2. Run the same command again. It skips the clone and shows the import review.",
        line(&adopted.root.to_string_lossy()),
        adopted.fingerprint
    ))
}

/// The project whose root is exactly `folder`. A project around it doesn't
/// count, so a clone inside a project never imports into that project.
fn registered(host: Host<'_>, folder: &Path) -> Result<Option<(String, PathBuf)>, String> {
    let Ok(root) = folder.canonicalize() else {
        return Ok(None);
    };
    let Reply::Projects(projects) = host(Command::Projects)? else {
        return Err("The local host gave an unexpected answer.".into());
    };
    let found = projects.into_iter().find(|p| p.workspace_root == root);
    Ok(found.map(|project| (project.id, root)))
}
