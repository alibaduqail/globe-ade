//! Review and carry an idle conversation to another computer. The host checks
//! and prepares everything. This side shows it, asks, and holds the file.

use super::ssh::target::Destination;
use super::threads::{execute, project, safe, thread};
mod adopt;
mod delivery;
pub(crate) mod desktop;
mod file;
use globe_core::{git::move_checkout::Manifest, portable::ThreadCopy, readable::visible};
use globe_engine::{
    engine::cli::{
        Command, Reply,
        moves::{Action, Arrival, Imported, LIMIT, Package, Review},
    },
    saved_file,
};
use serde::de::DeserializeOwned;
use std::{
    ffi::{OsStr, OsString},
    fmt::Write as _,
    fs::File,
    io::{self, IsTerminal as _, Read as _, Write as _},
    path::{Path, PathBuf},
    process::ExitCode,
};

#[cfg(test)]
mod tests;

const HELP: &str = "Take an idle conversation to another computer

  globe move export THREAD FILE [--only PATH]... [--commits-only]
  globe move import FILE --project ID|PATH
  globe move import FILE --clone URL --into FOLDER
  globe move send THREAD --to USER@HOST [--port N] [--only PATH]... [--commits-only]
  globe move inbox
  globe move accept FINGERPRINT --project ID|PATH
  globe move accept FINGERPRINT --clone URL --into FOLDER

Export shows the messages, unpushed commits and working files, then asks. It
writes them to FILE, which must not exist yet. All changed files go along,
except those that Git ignores. Use --only for each file you want instead, or
--commits-only for none of them.

Carry FILE to the other computer, or use send to transfer it over SSH to the
other computer's private Globe inbox. Send requires a verified host key, key
authentication and globe on the remote PATH. Use inbox there to list arrivals,
then accept to review and import one. Nothing runs on arrival.

The file is unencrypted on disk. Delete it after importing.

Import shows FILE, then asks. It creates a new conversation with its own
checkout and branch in the project, which needs the commit the work is based
on. No setup runs and no agent starts. Importing FILE again changes nothing.

The original conversation and its checkout stay on the first computer. Both
commands need the local Globe ADE host and a terminal to ask you in. Export
requires “Share history with providers and tools” above the composer.

If the project isn't on the receiving computer, use --clone with its HTTPS
address or the full path to a local repository, and --into with a new folder.
The move file names no address. The first run reviews the clone, then asks.
Only the Globe ADE window adds projects, so this command never does. Add the
folder there with Open folder…, then run the same command again. It skips
the clone and reviews the import into the project at exactly that folder.";
const EXISTS: &str = "That file already exists. Choose a new name. Nothing was written.";
/// The system's OpenSSH, never one found on PATH.
pub(crate) const SSH: &str = "/usr/bin/ssh";
const UNREADABLE: &str =
    "Expected a move file of up to 6 MiB from a compatible build of Globe ADE.";

#[derive(Debug, PartialEq)]
enum Request {
    Send {
        thread: String,
        destination: Destination,
        files: Option<Vec<String>>,
    },
    Inbox,
    Accept {
        fingerprint: String,
        target: Target,
    },
    Export {
        thread: String,
        file: PathBuf,
        files: Option<Vec<String>>,
    },
    Import {
        file: PathBuf,
        target: Target,
    },
}

/// Where a received conversation goes.
#[derive(Debug, PartialEq)]
enum Target {
    Project(String),
    /// A new folder for a clone of the address that the person typed.
    Clone {
        address: String,
        folder: PathBuf,
    },
}

fn parse(args: &[OsString]) -> Result<Request, String> {
    let text = |value: &OsString| value.to_str().map(str::to_owned).ok_or(HELP);
    match args {
        [command] if command == "inbox" => Ok(Request::Inbox),
        [command, id, rest @ ..] if command == "accept" => {
            let fingerprint = text(id)?;
            delivery::check_id(&fingerprint)?;
            Ok(Request::Accept {
                fingerprint,
                target: target(rest)?,
            })
        }
        [command, id, file, flags @ ..]
            if (command == "export" && !flag(file)) || (command == "send" && file == "--to") =>
        {
            let mut only = Vec::new();
            let mut flags = flags.iter();
            let mut commits = false;
            let host = if command == "send" {
                Some(text(flags.next().ok_or(HELP)?)?)
            } else {
                None
            };
            let mut port = None;
            while let Some(option) = flags.next() {
                match option.to_str() {
                    Some("--only") => only.push(text(flags.next().ok_or(HELP)?)?),
                    Some("--commits-only") if !commits => commits = true,
                    Some("--port") if host.is_some() && port.is_none() => {
                        port = Some(text(flags.next().ok_or(HELP)?)?);
                    }
                    _ => return Err(HELP.into()),
                }
            }
            if commits && !only.is_empty() {
                return Err("Use --only or --commits-only, not both.".into());
            }
            let thread = thread(id.to_str().ok_or(HELP)?)?;
            let files = (commits || !only.is_empty()).then_some(only);
            if let Some(host) = host {
                let destination = Destination::parse(&host, port.as_deref().unwrap_or(""))?;
                Ok(Request::Send {
                    thread,
                    destination,
                    files,
                })
            } else {
                Ok(Request::Export {
                    thread,
                    file: file.into(),
                    files,
                })
            }
        }
        [command, file, rest @ ..] if command == "import" && !flag(file) => Ok(Request::Import {
            file: file.into(),
            target: target(rest)?,
        }),
        _ => Err(HELP.into()),
    }
}

fn target(args: &[OsString]) -> Result<Target, String> {
    let text = |value: &OsString| value.to_str().map(str::to_owned).ok_or(HELP);
    match args {
        [option, project] if option == "--project" => Ok(Target::Project(text(project)?)),
        [clone, address, into, folder]
            if clone == "--clone" && into == "--into" && !flag(folder) =>
        {
            Ok(Target::Clone {
                address: text(address)?,
                folder: folder.into(),
            })
        }
        _ => Err(HELP.into()),
    }
}

fn flag(value: &OsStr) -> bool {
    value.as_encoded_bytes().starts_with(b"-")
}

/// A name or path must not add a line to the review that it appears in.
fn line(text: &str) -> String {
    safe(&visible(text)).replace(['\n', '\t'], " ")
}

fn size(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} bytes")
    } else {
        format!("{} KiB", bytes.div_ceil(1024))
    }
}

fn contents(out: &mut String, title: &str, copy: &ThreadCopy, manifest: &Manifest) {
    let short = |commit: &str| line(commit.get(..12).unwrap_or(commit));
    let _ = writeln!(out, "Title          {}", line(title));
    let _ = writeln!(
        out,
        "Branch         {}",
        manifest.branch.as_deref().map_or("no branch".into(), line)
    );
    let _ = writeln!(out, "Based on       {}", short(&manifest.base));
    let _ = writeln!(
        out,
        "Commits        {} not pushed, up to {}",
        manifest.commits,
        short(&manifest.head)
    );
    let _ = writeln!(
        out,
        "Working files  {}, {} in all",
        manifest.files.len(),
        size(manifest.bytes)
    );
    for entry in &manifest.files {
        let kinds = [
            (entry.untracked, "new"),
            (entry.staged, "staged"),
            (entry.unstaged, "unstaged"),
            (entry.binary, "binary"),
        ];
        let kinds: Vec<_> = kinds.iter().filter(|k| k.0).map(|k| k.1).collect();
        let _ = writeln!(
            out,
            "  {}  ({}, {})",
            line(&entry.path),
            kinds.join(", "),
            size(entry.bytes)
        );
    }
    let count = copy.turns.len();
    let noun = if count == 1 { "exchange" } else { "exchanges" };
    let _ = writeln!(
        out,
        "Messages       {count} {noun} included, {} left out",
        copy.omitted
    );
    for turn in &copy.turns {
        for (who, text) in [("You", &turn.user), ("Assistant", &turn.assistant)] {
            let _ = writeln!(out, "\n{who}");
            // Indented, so that a message can't pass for a part of this review.
            for row in safe(&visible(text)).lines() {
                let _ = writeln!(out, "  | {row}");
            }
        }
    }
}

fn outgoing(review: &Review, target: Option<&Destination>) -> String {
    let mut out = match target {
        None => String::from("Write this conversation and its work to a file?\n\n"),
        Some(remote) => format!(
            "Send this conversation and its work over SSH?\n\nReceiving host {}\n",
            remote.label()
        ),
    };
    let _ = writeln!(out, "Thread         {}", line(&review.thread));
    let _ = writeln!(out, "Sender         {}", line(&review.source));
    let _ = writeln!(
        out,
        "Checkout       {}",
        line(&review.checkout.to_string_lossy())
    );
    contents(&mut out, &review.title, &review.copy, &review.manifest);
    if review.manifest.commits > 0 {
        let _ = writeln!(
            out,
            "\nThe commits go along complete, also files that a later one deleted. Read them first with\n  git log --patch {}..{}",
            line(&review.manifest.base),
            line(&review.manifest.head)
        );
    }
    if review.draft {
        out.push_str("\nThe unsent message in the composer stays here.\n");
    }
    out.push_str(
        "\nCheck all of it for private details. The file is not encrypted. Tool activity, pictures, exchanges that look like they hold credentials and files that Git ignores stay here. So does the original.\n",
    );
    out
}

fn incoming(package: &Package, arrival: &Arrival) -> String {
    let mut out = String::from("Import this conversation and its work?\n\n");
    let _ = writeln!(
        out,
        "Into           {}  {}",
        line(&arrival.name),
        line(&arrival.root.to_string_lossy())
    );
    let _ = writeln!(out, "Sender         {}", line(&package.source));
    let _ = writeln!(out, "Fingerprint    {}", arrival.fingerprint);
    contents(
        &mut out,
        &package.title,
        &package.copy,
        &package.payload.manifest,
    );
    out.push_str(
        "\nCompare the fingerprint with the one that the export printed. Globe cannot tell who wrote this file. Its code and messages can try to mislead you or an agent.\nThis creates an idle conversation in a checkout of its own. Your project folder stays as it is. No setup runs and no agent starts.\n",
    );
    out
}

/// The CLI can only take approval from a terminal. The desktop asks in its own window.
fn ask(review: &str, word: &str) -> Result<bool, String> {
    let (input, mut out) = (io::stdin(), io::stdout());
    if !input.is_terminal() || !out.is_terminal() {
        return Err("Run this in a terminal. It asks you to review the move first.".into());
    }
    let failed = |_| "Could not ask in this terminal.";
    write!(
        out,
        "{review}\nType {word} to continue, or press Enter to cancel: "
    )
    .map_err(failed)?;
    out.flush().map_err(failed)?;
    let mut answer = String::new();
    input.read_line(&mut answer).map_err(failed)?;
    Ok(answer.trim() == word)
}

/// The full path, outside the folders that are being read.
fn destination(file: &Path, review: &Review) -> Result<PathBuf, String> {
    let name = file.file_name().ok_or("Choose a file name.")?;
    let parent = match file.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let parent = parent
        .canonicalize()
        .map_err(|_| "Choose an existing folder for the file.")?;
    for folder in [&review.checkout, &review.project] {
        if parent.starts_with(folder.canonicalize().as_ref().unwrap_or(folder)) {
            return Err("Save the file outside the project and its checkout.".into());
        }
    }
    let file = parent.join(name);
    if file.symlink_metadata().is_ok() {
        return Err(EXISTS.into());
    }
    Ok(file)
}

fn write(file: &Path, package: &Package) -> Result<(), String> {
    let failed = "Could not write the file. Nothing was moved.";
    let pending = saved_file::prepare(file.parent().ok_or(failed)?, |out| {
        Ok(serde_json::to_writer(out, package)?)
    })
    .map_err(|_| failed)?;
    pending.as_file().sync_all().map_err(|_| failed)?;
    pending.persist_noclobber(file).map_err(|e| {
        if e.error.kind() == io::ErrorKind::AlreadyExists {
            EXISTS
        } else {
            failed
        }
    })?;
    Ok(())
}

fn read(file: &Path) -> Result<Package, String> {
    use rustix::fs::{Mode, OFlags, open};
    // Opening a pipe would wait for its other end.
    if !file.symlink_metadata().is_ok_and(|info| info.is_file()) {
        return Err(UNREADABLE.into());
    }
    let mut bytes = Vec::new();
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let input = File::from(open(file, flags, Mode::empty()).map_err(|_| UNREADABLE)?);
    if !input
        .metadata()
        .is_ok_and(|info| info.is_file() && info.len() <= LIMIT as u64)
    {
        return Err(UNREADABLE.into());
    }
    input
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| UNREADABLE)?;
    if bytes.len() > LIMIT {
        return Err(UNREADABLE.into());
    }
    serde_json::from_slice(&bytes).map_err(|_| UNREADABLE.into())
}

fn send<T: DeserializeOwned>(
    host: &dyn Fn(Command) -> Result<Reply, String>,
    action: Action,
) -> Result<T, String> {
    let Reply::Tool(value) = host(Command::Move(Box::new(action)))? else {
        return Err("The local host gave an unexpected answer.".into());
    };
    serde_json::from_value(value).map_err(|_| "The local host gave an unexpected answer.".into())
}

fn perform(
    request: Request,
    host: &dyn Fn(Command) -> Result<Reply, String>,
    ask: &dyn Fn(&str, &str) -> Result<bool, String>,
) -> Result<String, String> {
    match request {
        Request::Inbox => delivery::list(),
        Request::Send {
            thread,
            destination,
            files,
        } => {
            let prepared = file::Prepared::send(host, thread, files, destination, SSH.into())?;
            confirm(prepared, host, ask)
        }
        Request::Export {
            thread,
            file,
            files,
        } => confirm(
            file::Prepared::export(host, thread, files, file)?,
            host,
            ask,
        ),
        Request::Import { file, target } => arrive(host, ask, file::Source::File(file), target),
        Request::Accept {
            fingerprint,
            target,
        } => {
            let source = file::Source::Inbox {
                home: delivery::home()?,
                id: fingerprint,
            };
            arrive(host, ask, source, target)
        }
    }
}

fn arrive(
    host: &dyn Fn(Command) -> Result<Reply, String>,
    ask: &dyn Fn(&str, &str) -> Result<bool, String>,
    source: file::Source,
    target: Target,
) -> Result<String, String> {
    match target {
        Target::Project(target) => {
            let prepared = file::Prepared::import(host, project(&target)?, source, None)?;
            confirm(prepared, host, ask)
        }
        Target::Clone { address, folder } => {
            adopt::run(host, ask, source, &address, &folder, &delivery::home()?)
        }
    }
}

fn confirm(
    prepared: file::Prepared,
    host: &dyn Fn(Command) -> Result<Reply, String>,
    ask: &dyn Fn(&str, &str) -> Result<bool, String>,
) -> Result<String, String> {
    let (word, cancelled) = match &prepared.operation {
        file::Operation::Export { .. } => ("export", "Cancelled. Nothing was written."),
        file::Operation::Send { .. } => ("send", "Cancelled. Nothing was sent."),
        file::Operation::Import { .. } => ("import", "Cancelled. Nothing was imported."),
    };
    if !ask(&prepared.text, word)? {
        return Ok(cancelled.into());
    }
    Ok(prepared.operation.finish(host)?.text)
}

pub(super) fn receive() -> ExitCode {
    match delivery::receive() {
        Ok(id) => {
            println!("received {id}");
            ExitCode::SUCCESS
        }
        Err(_) => ExitCode::FAILURE,
    }
}

pub(super) fn run(args: &[OsString]) -> ExitCode {
    if args.is_empty() || matches!(args, [flag] if flag == "--help" || flag == "-h") {
        println!("{HELP}");
        return ExitCode::SUCCESS;
    }
    match parse(args).and_then(|request| perform(request, &execute, &ask)) {
        Ok(message) => {
            println!("{message}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("Globe ADE: {}", safe(&error));
            ExitCode::FAILURE
        }
    }
}
