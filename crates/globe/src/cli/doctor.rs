//! Inspect the native thread store without opening transcripts or recovering a profile.
use crate::spaces::Settings;
use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags};
use serde::Serialize;
use std::{
    ffi::OsString,
    fs::File,
    io::{self, Read},
    os::unix::fs::MetadataExt,
    path::Path,
    process::ExitCode,
};

const HELP: &str = "globe doctor [--dry-run] [--fix] [--json]

Check spaces.json and count native thread storage. No conversation text,
project paths or setting values are printed. Symbolic links are skipped.

Run globe doctor --dry-run to preview reclaimable bytes. After closing Globe
and stopping its host, use --fix to remove only the rotated host.log.old.
--dry-run always prevents changes, even with --fix. Settings, conversations,
the active log and T3 databases are preserved.";

const READ: OFlags = OFlags::RDONLY
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK);
const DIRECTORY: OFlags = READ.union(OFlags::DIRECTORY);
const MAX_SETTINGS: u64 = 16 << 20;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    dry_run: bool,
    settings: &'static str,
    thread_bytes: u64,
    thread_files: usize,
    partial: bool,
    reclaimable_bytes: u64,
    reclaimed_bytes: u64,
}

fn regular(root: &File, name: &str) -> io::Result<File> {
    let file = File::from(fs::openat(root, name, READ, Mode::empty())?);
    let info = file.metadata()?;
    if !info.is_file() || info.uid() != rustix::process::geteuid().as_raw() || info.nlink() != 1 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(file)
}

fn settings(root: &File) -> io::Result<&'static str> {
    let mut bytes = Vec::new();
    regular(root, "spaces.json")?
        .take(MAX_SETTINGS + 1)
        .read_to_end(&mut bytes)?;
    Ok(if bytes.len() as u64 > MAX_SETTINGS {
        "tooLarge"
    } else if serde_json::from_slice::<Settings>(&bytes).is_ok_and(|settings| {
        settings
            .projects
            .iter()
            .all(|project| project.root.is_absolute())
    }) {
        "ok"
    } else {
        "invalid"
    })
}

impl Report {
    fn rotated_log(&mut self, root: &File) -> Result<(), &'static str> {
        const OLD: &str = "host.log.old";
        const UNSAFE: &str = "Cannot confirm ownership of host.log.old. No files removed.";
        let old = match regular(root, OLD) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(_) => return Err(UNSAFE),
        };
        let info = old.metadata().map_err(|_| UNSAFE)?;
        if info.mode() & 0o077 != 0 {
            return Err(UNSAFE);
        }
        if self.dry_run {
            self.reclaimable_bytes = info.len();
            return Ok(());
        }
        let lock = regular(root, "lock").map_err(|_| UNSAFE)?;
        lock.try_lock()
            .map_err(|_| "Stop the Globe host before removing the rotated log.")?;
        let current = regular(root, OLD)
            .and_then(|file| file.metadata())
            .map_err(|_| UNSAFE)?;
        if current.dev() != info.dev() || current.ino() != info.ino() || current.len() != info.len()
        {
            return Err(UNSAFE);
        }
        fs::unlinkat(root, OLD, AtFlags::empty()).map_err(|_| "Could not remove host.log.old.")?;
        self.reclaimed_bytes = info.len();
        Ok(())
    }

    fn count(&mut self, folder: File, depth: u8, left: &mut usize) -> io::Result<()> {
        for entry in Dir::read_from(&folder)? {
            let entry = entry?;
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            if *left == 0 {
                self.partial = true;
                break;
            }
            *left -= 1;
            let Ok(info) = fs::statat(&folder, name, AtFlags::SYMLINK_NOFOLLOW) else {
                self.partial = true;
                continue;
            };
            match FileType::from_raw_mode(info.st_mode) {
                FileType::RegularFile => {
                    self.thread_files += 1;
                    self.thread_bytes =
                        self.thread_bytes.saturating_add(info.st_size.max(0) as u64);
                }
                FileType::Directory if depth > 0 => {
                    let child = fs::openat(&folder, name, DIRECTORY, Mode::empty())?;
                    self.count(child.into(), depth - 1, left)?;
                }
                _ => self.partial = true,
            }
        }
        Ok(())
    }
}

fn inspect(data: &Path, fix: bool) -> Result<Report, &'static str> {
    let mut report = Report {
        dry_run: !fix,
        settings: "missing",
        thread_bytes: 0,
        thread_files: 0,
        partial: false,
        reclaimable_bytes: 0,
        reclaimed_bytes: 0,
    };
    let root = match fs::open(data, DIRECTORY, Mode::empty()) {
        Ok(fd) => File::from(fd),
        Err(rustix::io::Errno::NOENT) => return Ok(report),
        Err(_) => return Err("Cannot inspect the Globe profile directory."),
    };
    let directory = root
        .metadata()
        .map_err(|_| "Cannot inspect the Globe profile directory.")?;
    if directory.uid() != rustix::process::geteuid().as_raw()
        || (fix && directory.mode() & 0o022 != 0)
    {
        return Err("Check ownership and permissions of the Globe profile directory.");
    }
    report.settings = match settings(&root) {
        Ok(value) => value,
        Err(e) if e.kind() == io::ErrorKind::NotFound => "missing",
        Err(_) => "unreadable",
    };
    match fs::openat(&root, "threads", DIRECTORY, Mode::empty()) {
        Ok(fd) => {
            if report.count(fd.into(), 8, &mut 100_000).is_err() {
                report.partial = true;
            }
        }
        Err(rustix::io::Errno::NOENT) => {}
        Err(_) => report.partial = true,
    }
    report.rotated_log(&root)?;
    Ok(report)
}

pub(super) fn run(args: &[OsString]) -> ExitCode {
    if matches!(args, [arg] if arg == "--help" || arg == "-h") {
        println!("{HELP}");
        return ExitCode::SUCCESS;
    }
    let json = args.iter().any(|a| a == "--json");
    let dry = args.iter().any(|a| a == "--dry-run");
    let fix = args.iter().any(|a| a == "--fix");
    let result = if args.len() != usize::from(json) + usize::from(dry) + usize::from(fix) {
        Err(HELP)
    } else {
        Settings::path()
            .as_deref()
            .and_then(Path::parent)
            .ok_or("Cannot locate the Globe profile.")
            .and_then(|data| inspect(data, fix && !dry))
    };
    match result {
        Ok(report) if json => println!("{}", serde_json::json!(report)),
        Ok(report) => {
            println!("spaces.json    {}", report.settings);
            println!(
                "Threads        {} bytes in {} files",
                report.thread_bytes, report.thread_files
            );
            if report.partial {
                println!(
                    "Partial count. Some entries were unreadable, linked or beyond the scan limit."
                );
            }
            if !matches!(report.settings, "ok" | "missing") {
                println!(
                    "Check spaces.json in the Globe profile. Your settings were left untouched."
                );
            }
            if report.dry_run {
                println!(
                    "Reclaimable    {} bytes in host.log.old",
                    report.reclaimable_bytes
                );
                if report.reclaimable_bytes > 0 {
                    println!(
                        "Stop the Globe host, then run globe doctor --fix to remove the rotated log."
                    );
                }
            } else {
                println!(
                    "Reclaimed      {} bytes from host.log.old",
                    report.reclaimed_bytes
                );
            }
        }
        Err(error) => {
            if json {
                eprintln!("{}", serde_json::json!({"error":error}));
            } else {
                eprintln!("{error}");
            }
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn inspection_never_recovers_settings_or_counts_linked_data() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("profile");
        assert_eq!(inspect(&root, false).unwrap().settings, "missing");
        assert!(!root.exists());
        let threads = root.join("threads");
        std::fs::create_dir_all(&threads).unwrap();
        std::fs::write(root.join("spaces.json"), b"private broken profile").unwrap();
        std::fs::write(threads.join("one"), b"abc").unwrap();
        symlink(&root, threads.join("redirect")).unwrap();
        let report = inspect(&root, false).unwrap();
        assert_eq!(report.settings, "invalid");
        assert_eq!(report.thread_bytes, 3);
        assert!(report.partial);
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 2);
        assert!(!serde_json::to_string(&report).unwrap().contains("private"));
    }

    #[test]
    fn cleanup_requires_an_idle_host_and_an_owned_unlinked_log() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        globe_testing::make_private(root);
        let old = root.join("host.log.old");
        let active = root.join("host.log");
        std::fs::write(&old, b"old").unwrap();
        std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::write(&active, b"current").unwrap();
        let lock = File::create(root.join("lock")).unwrap();
        lock.try_lock().unwrap();
        assert_eq!(inspect(root, false).unwrap().reclaimable_bytes, 3);
        assert!(inspect(root, true).is_err());
        assert!(old.exists());
        // A child forked by another test can hold the same file description until exec.
        lock.unlock().unwrap();
        assert_eq!(inspect(root, true).unwrap().reclaimed_bytes, 3);
        assert!(!old.exists());
        assert_eq!(inspect(root, true).unwrap().reclaimed_bytes, 0);
        symlink(&active, &old).unwrap();
        assert!(inspect(root, true).is_err());
        assert_eq!(std::fs::read(&active).unwrap(), b"current");
    }
}
