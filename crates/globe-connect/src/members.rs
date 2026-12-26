//! What this computer keeps once it has joined: its keys, its account and the
//! list, in one file that only its user can read. The lock is held for a save at
//! most, and never while anything waits for the network.

use crate::{
    Broken, Keys,
    bytes::{decode, encode},
    channel::{Channel, Claim, Computer, Opener, take_first},
    list::{Change, Device, Entry, Kind, List, Problem, change_of, values},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs,
    io::{self, Write},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard,
        atomic::{AtomicBool, Ordering},
    },
};

const FILE: &str = "device.json";

/// Why Globe Connect serves nobody, although this computer has joined.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stopped {
    /// The list has an entry that only a newer Globe can read.
    Newer,
    /// There are two lists with the same beginning. Join again.
    Forked,
}

#[derive(Serialize, Deserialize)]
struct File {
    v: u8,
    on: bool,
    account: String,
    who: String,
    sign: String,
    channel: String,
    entries: Vec<Entry>,
    #[serde(default)]
    removing: Vec<String>,
    #[serde(default)]
    signed: Option<Entry>,
    #[serde(default)]
    forked: bool,
}

/// Why there is no entry to send.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unsigned {
    /// The list doesn't take such a change.
    Problem(Problem),
    /// It could not be written down first.
    Unsaved,
}

struct Inner {
    list: List,
    on: bool,
    /// Devices that somebody removed here, while the relay does not know yet.
    removing: Vec<String>,
    /// What this computer signed for the place after `list`. It is forgotten
    /// once `list` has moved on.
    signed: Option<Entry>,
    /// Two lists are never forgotten: only joining anew ends that.
    stopped: Option<Stopped>,
    /// This computer has left. Nothing that comes late brings anything back.
    left: bool,
}

impl Inner {
    /// Whether this computer lets anybody in now.
    fn serves(&self) -> bool {
        self.on && !self.left && self.stopped.is_none()
    }

    /// Whether this device may use this computer now.
    fn allows(&self, id: &str) -> bool {
        self.serves()
            && !self.removing.iter().any(|gone| gone == id)
            && self.list.device(id).is_some_and(|d| d.kind != Kind::Server)
    }

    /// Notes what stops it, or that nothing does any more.
    fn stop(&mut self, why: Option<Stopped>) {
        if self.stopped != Some(Stopped::Forked) {
            self.stopped = why;
        }
    }

    /// Takes entries into the list. The relay can hold back a removal, and until
    /// it has it the device that goes can still sign. Whoever it brings in then
    /// goes too.
    fn merge(&mut self, entries: &[Value]) -> Result<usize, Problem> {
        let before = self.list.entries().len();
        let merged = self.list.merge(entries);
        if self.list.entries().len() > before {
            self.signed = None;
        }
        // A removal that is on the list needs no reminder.
        self.removing = self.list.going_with(&self.removing, before);
        merged
    }
}

/// While it lives, a removal waits.
pub struct Admitted<'a>(#[allow(dead_code)] RwLockReadGuard<'a, Inner>);

type Hook = Arc<dyn Fn() + Send + Sync>;

/// The devices that belong together, as this computer knows them.
pub struct Members {
    folder: PathBuf,
    keys: Keys,
    account: String,
    who: String,
    inner: RwLock<Inner>,
    unsaved: AtomicBool,
    hooks: Mutex<Vec<Hook>>,
}

/// Replaces the file, and returns only once it is on disk.
fn write(folder: &Path, file: &File) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)?;
    // It is made for its owner only, and takes the old one's place in one step.
    let mut out = tempfile::NamedTempFile::new_in(folder)?;
    out.write_all(&serde_json::to_vec(file)?)?;
    out.as_file().sync_all()?;
    out.persist(folder.join(FILE))
        .map_err(|error| error.error)?;
    fs::File::open(folder)?.sync_all()
}

/// Deletes what an earlier run left beside the file: a damaged one that it had
/// set aside, or one that it had only half written. Both can hold private keys.
fn delete_old(folder: &Path) -> io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("device.unreadable-") || name.starts_with(".tmp") {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

fn read(bytes: &[u8]) -> Option<(File, Keys, List)> {
    let file: File = serde_json::from_slice(bytes).ok()?;
    let keys = Keys::from_secrets(decode(&file.sign)?, decode(&file.channel)?);
    let list = List::check(&values(&file.entries)).ok()?;
    (file.v == 1).then_some((file, keys, list))
}

impl Members {
    /// Reads what an earlier run kept. Nothing if this computer has not joined.
    pub fn load(folder: &Path) -> io::Result<Option<Self>> {
        let bytes = match fs::read(folder.join(FILE)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            read => read?,
        };
        let (file, keys, list) =
            read(&bytes).ok_or_else(|| io::Error::other("The file is damaged."))?;
        Ok(Some(Self {
            folder: folder.to_owned(),
            keys,
            account: file.account,
            who: file.who,
            inner: RwLock::new(Inner {
                list,
                on: file.on,
                removing: file.removing,
                signed: file.signed,
                stopped: file.forked.then_some(Stopped::Forked),
                left: false,
            }),
            unsaved: AtomicBool::new(false),
            hooks: Mutex::default(),
        }))
    }

    /// Keeps what joining gave. It is on disk when this returns. A file that is
    /// there already could not be read, and its keys are of no more use.
    pub fn join(
        folder: &Path,
        keys: Keys,
        account: String,
        who: String,
        list: List,
    ) -> io::Result<Self> {
        let members = Self {
            folder: folder.to_owned(),
            keys,
            account,
            who,
            inner: RwLock::new(Inner {
                list,
                on: true,
                removing: Vec::new(),
                signed: None,
                stopped: None,
                left: false,
            }),
            unsaved: AtomicBool::new(false),
            hooks: Mutex::default(),
        };
        write(folder, &members.file(&members.read()))?;
        // Leaving tries it again, and says if it can't.
        let _ = delete_old(folder);
        Ok(members)
    }

    fn read(&self) -> RwLockReadGuard<'_, Inner> {
        self.inner.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self) -> RwLockWriteGuard<'_, Inner> {
        self.inner.write().unwrap_or_else(PoisonError::into_inner)
    }

    fn hooks(&self) -> MutexGuard<'_, Vec<Hook>> {
        self.hooks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn file(&self, inner: &Inner) -> File {
        let (sign, channel) = self.keys.secrets();
        File {
            v: 1,
            on: inner.on,
            account: self.account.clone(),
            who: self.who.clone(),
            sign: encode(sign),
            channel: encode(channel),
            entries: inner.list.entries().to_vec(),
            removing: inner.removing.clone(),
            signed: inner.signed.clone(),
            forked: inner.stopped == Some(Stopped::Forked),
        }
    }

    /// Changes something, saves it and tells whoever asked to hear. What changed
    /// holds at once, also when it can't be saved: a removal must not wait for a
    /// full disk.
    fn change<T>(&self, change: impl FnOnce(&mut Inner) -> T) -> T {
        let mut inner = self.write();
        let result = change(&mut inner);
        if !inner.left {
            let saved = write(&self.folder, &self.file(&inner));
            self.unsaved.store(saved.is_err(), Ordering::Relaxed);
        }
        drop(inner);
        self.tell();
        result
    }

    fn tell(&self) {
        let hooks = self.hooks().clone();
        for hook in hooks {
            hook();
        }
    }

    /// Runs `hook` after each change, on the thread that made it.
    pub fn on_change(&self, hook: impl Fn() + Send + Sync + 'static) {
        self.hooks().push(Arc::new(hook));
    }

    pub fn id(&self) -> &str {
        self.keys.id()
    }

    pub fn keys(&self) -> &Keys {
        &self.keys
    }

    pub fn account(&self) -> &str {
        &self.account
    }

    /// The account's name at the relay, only for showing.
    pub fn who(&self) -> &str {
        &self.who
    }

    pub fn list(&self) -> List {
        self.read().list.clone()
    }

    pub fn on(&self) -> bool {
        self.read().on
    }

    pub fn stopped(&self) -> Option<Stopped> {
        self.read().stopped
    }

    /// Whether the last change is only in memory.
    pub fn unsaved(&self) -> bool {
        self.unsaved.load(Ordering::Relaxed)
    }

    /// Whether this computer is still on the list itself.
    pub fn is_listed(&self) -> bool {
        self.read().list.device(self.id()).is_some()
    }

    /// Switching it on again also looks anew at whether a newer Globe is needed.
    pub fn switch(&self, on: bool) {
        self.change(|inner| {
            inner.on = on;
            inner.stop(None);
        });
    }

    /// Whether this computer lets anybody in: it is switched on, and nothing is
    /// wrong with its list.
    pub fn serves(&self) -> bool {
        self.read().serves()
    }

    /// Whether this device may use this computer.
    pub fn allows(&self, id: &str) -> bool {
        self.read().allows(id)
    }

    /// The same, held: while the result lives a removal waits, so that nothing a
    /// removed device asked for starts after its removal.
    pub fn admit(&self, id: &str) -> Option<Admitted<'_>> {
        let inner = self.read();
        inner.allows(id).then(|| Admitted(inner))
    }

    /// Takes what the relay sent. Returns whether anything was new.
    pub fn merge(&self, entries: &[Value]) -> Result<bool, Problem> {
        let mut next = self.list();
        let merged = next.merge(entries);
        let stopped = match merged {
            Ok(_) => self.stopped().filter(|why| *why == Stopped::Forked),
            Err(Problem::Newer) => Some(Stopped::Newer),
            Err(Problem::Forked) => Some(Stopped::Forked),
            Err(_) => return merged.map(|_| false),
        };
        if merged == Ok(0) && stopped == self.stopped() {
            return Ok(false);
        }
        // Again under the lock, since a channel may have brought news meanwhile.
        self.change(|inner| {
            inner.stop(stopped);
            inner.merge(entries).map(|added| added > 0)
        })
    }

    /// Cuts a device off here at once, and remembers to tell the relay.
    pub fn remove(&self, id: &str) {
        self.remove_all(&[id.to_owned()], usize::MAX);
    }

    /// The same for several, and for whoever they let in since the list had
    /// `since` entries, which is when the person was asked.
    pub fn remove_all(&self, ids: &[String], since: usize) {
        self.change(|inner| {
            for id in inner.list.going_with(ids, since) {
                if !inner.removing.contains(&id) {
                    inner.removing.push(id);
                }
            }
        });
    }

    /// The entry to send for the change that is `wanted`, and what it does. This
    /// computer never signs two for the same place, because the relay could give
    /// each of them to half of the devices. So what it signed before goes first,
    /// also if nothing is wanted now, and `wanted` follows after it.
    pub fn next_entry(
        &self,
        wanted: Option<&Change>,
        at: u64,
    ) -> Result<Option<(Entry, Change)>, Unsigned> {
        let mut inner = self.write();
        if let Some(entry) = &inner.signed {
            let change = change_of(entry).map_err(Unsigned::Problem)?;
            return Ok(Some((entry.clone(), change)));
        }
        let Some(change) = wanted else {
            return Ok(None);
        };
        let entry = inner.list.sign(change, &self.keys, at);
        let mut next = inner.list.clone();
        next.merge(&values(std::slice::from_ref(&entry)))
            .map_err(Unsigned::Problem)?;
        inner.signed = Some(entry.clone());
        // A computer that has left has no file, and its keys end with this run.
        if !inner.left {
            let saved = write(&self.folder, &self.file(&inner));
            self.unsaved.store(saved.is_err(), Ordering::Relaxed);
            if saved.is_err() {
                inner.signed = None;
                return Err(Unsigned::Unsaved);
            }
        }
        Ok(Some((entry, change.clone())))
    }

    /// The device that this computer signed in, while its entry is not on the
    /// list. The relay can still put it there.
    pub fn adding(&self) -> Option<Device> {
        match change_of(self.read().signed.as_ref()?) {
            Ok(Change::Add(device)) => Some(device),
            _ => None,
        }
    }

    /// The devices whose removal the relay does not have yet.
    pub fn removing(&self) -> Vec<String> {
        self.read().removing.clone()
    }

    /// Forgets everything, on disk too. Nobody is let in after this.
    pub fn leave(&self) -> io::Result<()> {
        self.change(|inner| {
            inner.left = true;
            inner.on = false;
        });
        match fs::remove_file(self.folder.join(FILE)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => delete_old(&self.folder)?,
        }
        fs::File::open(&self.folder)?.sync_all()
    }

    /// Reads the first message of an opener, and answers it.
    pub(crate) fn answer(&self, opening: &[u8]) -> Result<(Computer, Vec<u8>), Broken> {
        Computer::new(&self.list(), &self.keys, opening)
    }

    /// Takes an opener's first text, and says who the opener is and what to send
    /// back. What it brought is kept, also when it may not come in itself.
    pub(crate) fn settle(&self, claim: &Claim, text: &str) -> Result<(Device, String), Broken> {
        let mut next = self.list();
        let before = next.entries().len();
        let settled = claim.settle(text, &mut next);
        let stopped = match settled {
            Err(Broken::List(Problem::Newer)) => Some(Stopped::Newer),
            Err(Broken::List(Problem::Forked) | Broken::Differs) => Some(Stopped::Forked),
            _ => None,
        };
        // Only a device of ours can say so.
        let removing = self.removing();
        let ours = claim
            .device(&next)
            .is_some_and(|device| !removing.contains(&device.id));
        if let Some(stopped) = stopped.filter(|_| ours) {
            self.change(|inner| inner.stop(Some(stopped)));
        } else if next.entries().len() > before {
            let news = values(next.entries());
            self.change(|inner| {
                // It passed a moment ago. If the list grew since, this adds the
                // rest or nothing.
                let _ = inner.merge(&news);
            });
        }
        let (device, back) = settled?;
        let inner = self.read();
        if inner.allows(&device.id) {
            return Ok((device, back));
        }
        // Only a removal is worth saying. A computer that is switched off just
        // goes, or the phone would think that it was removed.
        match inner.removing.contains(&device.id) {
            true => Err(Broken::NotListed),
            false => Err(Broken::Off),
        }
    }

    pub(crate) fn opener(&self, to: &str) -> Result<(Opener, Vec<u8>), Broken> {
        Opener::new(&self.list(), &self.keys, to)
    }

    pub(crate) fn finish(
        &self,
        opener: Opener,
        answer: &[u8],
    ) -> Result<(Channel, Vec<u8>, String), Broken> {
        opener.finish(answer, &self.list(), &self.keys)
    }

    /// Takes the first text of the computer `to` that this one has opened.
    pub(crate) fn opened(&self, to: &str, text: &str) -> Result<(), Broken> {
        let mut next = self.list();
        if take_first(text, &mut next)? > 0 {
            self.merge(&values(next.entries())).map_err(Broken::List)?;
        }
        match self.read().list.device(to) {
            Some(_) => Ok(()),
            None => Err(Broken::NotListed),
        }
    }
}

#[cfg(test)]
mod tests;
