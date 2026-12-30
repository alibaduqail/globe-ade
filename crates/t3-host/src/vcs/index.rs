//! Build the next index without exposing a partial edit. Only the holder of
//! Git's real index.lock can publish it, after one more check of the review.
use super::{
    Fault, Stop,
    local::Git,
    review::{Checkout, Review},
};
use rustix::fs::{AtFlags, Mode, OFlags, fstat, openat, renameat, statat, unlinkat};
use std::{
    fs::{File, Permissions},
    io::{Seek, Write},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
};
use tempfile::TempDir;

struct Lock<'a> {
    parent: &'a File,
    file: File,
    published: bool,
}

impl<'a> Lock<'a> {
    fn acquire(checkout: &'a Checkout) -> Result<Self, Fault> {
        let parent = &checkout.admin;
        let fd = openat(
            parent,
            "index.lock",
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::RUSR | Mode::WUSR,
        )
        .map_err(|_| Fault::Busy)?;
        Ok(Self {
            parent,
            file: fd.into(),
            published: false,
        })
    }

    fn save(&mut self, source: &Path) -> Result<(), Fault> {
        let mut source = File::open(source).map_err(|_| Fault::Unavailable)?;
        if source.metadata().map_err(|_| Fault::Unavailable)?.len() > 32 << 20 {
            return Err(Fault::Unsupported);
        }
        std::io::copy(&mut source, &mut self.file)
            .and_then(|_| self.file.sync_all())
            .map_err(|_| Fault::Unavailable)?;
        Ok(())
    }

    fn held(&self) -> bool {
        let Ok(current) = statat(self.parent, "index.lock", AtFlags::SYMLINK_NOFOLLOW) else {
            return false;
        };
        fstat(&self.file)
            .is_ok_and(|ours| (ours.st_dev, ours.st_ino) == (current.st_dev, current.st_ino))
    }

    fn publish(mut self) -> Result<(), Fault> {
        if !self.held() {
            return Err(Fault::Stale);
        }
        renameat(self.parent, "index.lock", self.parent, "index").map_err(|_| Fault::Unknown)?;
        self.published = true;
        Ok(())
    }
}
impl Drop for Lock<'_> {
    fn drop(&mut self) {
        if !self.published && self.held() {
            let _ = unlinkat(self.parent, "index.lock", AtFlags::empty());
        }
    }
}

struct Scratch<'a> {
    dir: TempDir,
    git: Git<'a>,
}

impl<'a> Scratch<'a> {
    fn new(checkout: &'a Checkout, review: &Review, stop: &'a Stop) -> Result<Self, Fault> {
        const OWNER_ONLY: u32 = 0o700;
        let dir = tempfile::Builder::new()
            .prefix("globe-git-")
            .permissions(Permissions::from_mode(OWNER_ONLY))
            .tempdir()
            .map_err(|_| Fault::Unavailable)?;
        let git = Git::checked(&checkout.root, stop)?;
        let scratch = Self { dir, git };
        if let Some(index) = &review.index {
            let mut copy = tempfile::NamedTempFile::new_in(scratch.dir.path())
                .map_err(|_| Fault::Unavailable)?;
            copy.write_all(index).map_err(|_| Fault::Unavailable)?;
            copy.persist_noclobber(scratch.dir.path().join("index"))
                .map_err(|_| Fault::Unavailable)?;
        } else {
            scratch.run("index", &["read-tree", &review.base])?;
        }
        Ok(scratch)
    }

    fn command(&self, name: &str) -> Command {
        let mut command = self.git.command();
        command
            .env("GIT_INDEX_FILE", self.dir.path().join(name))
            .args([
                "-c",
                "core.splitIndex=false",
                "-c",
                "core.sharedRepository=false",
            ]);
        command
    }

    fn stage(&self, review: &Review, paths: &[String]) -> Result<(), Fault> {
        let mut attributes = self.command("index");
        attributes
            .args([
                "check-attr",
                "-z",
                "filter",
                "working-tree-encoding",
                "ident",
                "text",
                "eol",
                "--",
            ])
            .args(paths);
        let data = self.git.output(attributes, false)?;
        let fields: Vec<_> = data.split_terminator('\0').collect();
        if fields.len() != paths.len() * 15 {
            return Err(Fault::Unavailable);
        }
        for [path, key, value] in fields.as_chunks::<3>().0 {
            if matches!(*value, "unspecified" | "unset") {
                continue;
            }
            if matches!(*key, "text" | "eol")
                && !review
                    .entries
                    .get(*path)
                    .and_then(|e| e.disk.as_deref())
                    .is_some_and(|b| b.contains(&b'\r'))
            {
                continue;
            }
            return Err(Fault::Unsupported);
        }
        let mut input = tempfile::tempfile_in(self.dir.path()).map_err(|_| Fault::Unavailable)?;
        let mut hash = self.command("index");
        hash.args(["hash-object", "--no-filters", "-w", "--"]);
        let mut blobs = Vec::new();
        for path in paths {
            let entry = review.entries.get(path).ok_or(Fault::Stale)?;
            if let Some(bytes) = &entry.disk {
                let mut file = tempfile::NamedTempFile::new_in(self.dir.path())
                    .map_err(|_| Fault::Unavailable)?;
                file.write_all(bytes).map_err(|_| Fault::Unavailable)?;
                hash.arg(file.path());
                blobs.push(file.into_temp_path());
            }
        }
        let ids = if blobs.is_empty() {
            String::new()
        } else {
            self.git.output(hash, false)?
        };
        let mut ids = ids.lines();
        let deleted = "0".repeat(review.base.len());
        for path in paths {
            let entry = review.entries.get(path).ok_or(Fault::Stale)?;
            let (mode, id) = if entry.disk.is_some() {
                let value = ids
                    .next()
                    .filter(|id| {
                        id.len() == review.base.len() && id.bytes().all(|b| b.is_ascii_hexdigit())
                    })
                    .ok_or(Fault::Unavailable)?;
                (if entry.executable { "100755" } else { "100644" }, value)
            } else {
                ("0", deleted.as_str())
            };
            write!(input, "{mode} {id}\t{path}\0").map_err(|_| Fault::Unavailable)?;
        }
        input.rewind().map_err(|_| Fault::Unavailable)?;
        let mut update = self.command("index");
        update
            .args(["update-index", "--add", "--remove", "-z", "--index-info"])
            .stdin(input);
        self.git.output(update, false)?;
        Ok(())
    }

    fn unstage(&self, review: &Review, paths: &[String]) -> Result<(), Fault> {
        let mut reset = self.command("index");
        reset
            .args(["restore", "--staged", "--source", &review.base, "--"])
            .args(paths);
        self.git.output(reset, false)?;
        Ok(())
    }

    fn run(&self, name: &str, args: &[&str]) -> Result<String, Fault> {
        let mut command = self.command(name);
        command.args(args);
        self.git.output(command, false)
    }

    fn tree(&self, name: &str, review: &Review) -> Result<String, Fault> {
        let tree = self.run(name, &["write-tree"])?;
        object_id(&tree, review)
    }
}

fn object_id(output: &str, review: &Review) -> Result<String, Fault> {
    let id = output.trim_end();
    if id.len() != review.base.len() || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Fault::Unavailable);
    }
    Ok(id.to_owned())
}

pub(super) fn change(
    checkout: &Checkout,
    review: &Review,
    paths: &[String],
    stage: bool,
    stop: &Stop,
    verify: impl FnOnce() -> Result<(), Fault>,
) -> Result<(), Fault> {
    if paths.iter().any(|p| {
        !review
            .entries
            .get(p)
            .is_some_and(|e| if stage { e.working } else { e.staged })
    }) {
        return Err(Fault::Stale);
    }
    let scratch = Scratch::new(checkout, review, stop)?;
    if stage {
        scratch.stage(review, paths)?
    } else {
        scratch.unstage(review, paths)?
    }
    let mut lock = Lock::acquire(checkout)?;
    lock.save(&scratch.dir.path().join("index"))?;
    verify()?;
    lock.publish()
}

pub(super) fn commit(
    checkout: &Checkout,
    review: &Review,
    paths: Option<&[String]>,
    message: &str,
    stop: &Stop,
    verify: impl FnOnce() -> Result<(), Fault>,
) -> Result<Option<String>, Fault> {
    let scratch = Scratch::new(checkout, review, stop)?;
    let mut lock = Lock::acquire(checkout)?;
    let tree = if let Some(paths) = paths {
        if paths.is_empty() {
            return Ok(None);
        }
        if paths.iter().any(|path| !review.entries.contains_key(path)) {
            return Err(Fault::Stale);
        }
        // Only selected paths go into the commit. The index to install afterwards
        // also retains any unrelated changes the user had already staged.
        scratch.stage(review, paths)?;
        let index = scratch.tree("index", review)?;
        scratch.run("selected", &["read-tree", &review.base])?;
        let mut restore = scratch.command("selected");
        restore
            .args(["restore", "--staged", "--source", &index, "--"])
            .args(paths);
        scratch.git.output(restore, false)?;
        lock.save(&scratch.dir.path().join("index"))?;
        scratch.tree("selected", review)?
    } else {
        let names = scratch.run(
            "index",
            &[
                "diff-index",
                "--cached",
                "--name-only",
                "--no-renames",
                "-z",
                "--ignore-submodules=none",
                &review.base,
                "--",
            ],
        )?;
        if !names.split_terminator('\0').eq(review
            .entries
            .iter()
            .filter(|(_, e)| e.staged)
            .map(|(p, _)| p.as_str()))
        {
            return Err(Fault::Unsupported);
        }
        scratch.tree("index", review)?
    };
    if tree == review.base {
        return Ok(None);
    }
    let author = scratch.git.author()?;
    let mut command = scratch.command("index");
    command.envs(author.clone()).args([
        "-c",
        "user.useConfigOnly=true",
        "-c",
        "commit.gpgSign=false",
        "commit-tree",
        &tree,
    ]);
    if let Some(head) = &review.head {
        command.args(["-p", head]);
    }
    command.args(["-m", message]);
    let output = scratch.git.output(command, false)?;
    let sha = object_id(&output, review)?;
    verify()?;
    if !lock.held() || stop.stopped() {
        return Err(Fault::Stale);
    }
    let branch = format!("refs/heads/{}", review.branch);
    let initial = "0".repeat(review.base.len());
    let before = review.head.as_deref().unwrap_or(&initial);
    let mut update = scratch.command("index");
    update.envs(author).args([
        "update-ref",
        "--no-deref",
        "-m",
        "commit via Globe",
        &branch,
        &sha,
        before,
    ]);
    let result = scratch.git.output(update, false);
    if result.is_err() {
        match scratch.git.run(&["rev-parse", "--verify", &branch], false) {
            Ok(now) if now.trim_end() == sha => {}
            Ok(now) if now.trim_end() == before => return Err(Fault::Unavailable),
            _ => return Err(Fault::Unknown),
        }
    }
    if paths.is_some() {
        lock.publish().map_err(|_| Fault::Unknown)?
    }
    Ok(Some(sha))
}
