//! Who may connect: the one pairing code, and the phones that have paired.

use crate::clock::Clock;
use globe_engine::saved_file;
use globe_protocol::{
    ErrorCode,
    limits::{
        DEVICE_IDLE_LIFETIME, DEVICE_NAME_CHARS, PAIRING_ATTEMPTS, PAIRING_CODE_ALPHABET,
        PAIRING_CODE_LENGTH, PAIRING_CODE_LIFETIME,
    },
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

const DEVICES: &str = "devices.json";
const HOST_ID: &str = "host-id";
/// How old the saved "last used" may grow before the next message writes it.
const SAVE_USE_AFTER: Duration = Duration::from_secs(60 * 60);
const KEY_BYTES: usize = 32;

/// A paired phone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    /// What the phone calls itself. It is one line, and it is still untrusted.
    pub name: String,
    pub created: SystemTime,
    /// Access ends 30 days after this.
    pub last_used: SystemTime,
}

/// The code that pairs one phone, to show on the computer's screen.
#[derive(Clone, PartialEq, Eq)]
pub struct PairingOffer {
    pub code: String,
    /// When it stops working.
    pub ends: SystemTime,
}

/// What `devices.json` holds for each phone. The key itself is nowhere.
#[derive(Serialize, Deserialize)]
struct Saved {
    id: String,
    name: String,
    /// The SHA-256 of the key, in hex.
    key_sha256: String,
    created_ms: u64,
    last_used_ms: u64,
}

#[derive(Serialize, Deserialize)]
struct File {
    devices: Vec<Saved>,
}

pub(crate) struct Paired {
    id: String,
    name: String,
    key_sha256: String,
    created_ms: u64,
    last_used_ms: AtomicU64,
    /// The `last_used_ms` last written, or tried.
    saved_ms: AtomicU64,
    /// Removed, and the file does not say so yet. It gets nothing.
    removed: bool,
}

impl Paired {
    fn expired(&self, now_ms: u64) -> bool {
        let idle = now_ms.saturating_sub(self.last_used_ms.load(Ordering::Relaxed));
        u128::from(idle) >= DEVICE_IDLE_LIFETIME.as_millis()
    }
}

struct Code {
    offer: PairingOffer,
    hash: [u8; 32],
    deadline: Instant,
    wrong: u32,
}

impl Code {
    /// The wall clock counts too, because the other one stops while the
    /// computer sleeps.
    fn current(&self, clock: &Clock) -> bool {
        clock.now() < self.deadline && clock.wall() < self.offer.ends
    }
}

pub(crate) struct Access {
    folder: PathBuf,
    devices: RwLock<Vec<Paired>>,
    code: Mutex<Option<Code>>,
    watchers: Mutex<Vec<async_channel::Sender<()>>>,
    /// Why the saved list could not be read.
    pub problem: Option<String>,
    /// False while a list that can't be read is in the way, so that nothing
    /// overwrites it.
    writable: bool,
}

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).expect("the system's random source");
    bytes
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn hash(secret: &str) -> [u8; 32] {
    Sha256::digest(secret.as_bytes()).into()
}

/// Looks at every byte, so that the time taken says nothing about where two
/// values differ.
fn same(a: &[u8], b: &[u8]) -> bool {
    let differ = a.iter().zip(b).fold(0, |differ, (a, b)| differ | (a ^ b));
    a.len() == b.len() && std::hint::black_box(differ) == 0
}

/// A phone's name is its own to choose, so it is cut to one plain line. The
/// protocol already refuses control characters. This also takes out the other
/// line breaks and the marks that change which way text runs.
fn clean(name: &str) -> String {
    let name = one_line(name);
    if name.is_empty() {
        "Phone".into()
    } else {
        name
    }
}

/// Untrusted text as one plain line, which may be empty.
pub fn one_line(name: &str) -> String {
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{2028}' | '\u{2029}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{061c}' | '\u{feff}')
    };
    let line: String = name.chars().filter(|c| !hidden(*c)).collect();
    line.trim().chars().take(DEVICE_NAME_CHARS).collect()
}

/// Replaces `folder/name`, and returns only once it is on disk.
fn write(folder: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let file = saved_file::prepare(folder, |out| io::Write::write_all(out, bytes))?;
    file.as_file().sync_all()?;
    file.persist(folder.join(name))
        .map_err(|error| error.error)?;
    // The new name is in the folder, which has to reach the disk too.
    fs::File::open(folder)?.sync_all()
}

/// The id that tells a phone this is the computer it paired with. It is made
/// once. It has its own file, so that a damaged device list does not change it.
pub(crate) fn host_id(folder: &Path) -> io::Result<String> {
    // The listener and Globe Connect may both start now, and need the same one.
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Ok(saved) = fs::read_to_string(folder.join(HOST_ID))
        && let Ok(id) = Uuid::try_parse(saved.trim())
    {
        return Ok(id.to_string());
    }
    let id = Uuid::new_v4().to_string();
    write(folder, HOST_ID, id.as_bytes())?;
    Ok(id)
}

fn read(folder: &Path) -> io::Result<Vec<Saved>> {
    match fs::read(folder.join(DEVICES)) {
        Ok(bytes) => Ok(serde_json::from_slice::<File>(&bytes)?.devices),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

impl Access {
    /// Reads the saved list. One that can't be read lets nobody in: it is moved
    /// aside and kept, and phones pair again.
    pub fn load(folder: PathBuf, clock: &Clock) -> Self {
        let (mut problem, mut writable) = (None, true);
        let saved = read(&folder).unwrap_or_else(|error| {
            let kept = folder.join(format!("devices.unreadable-{}.json", clock.millis()));
            let lost = "Globe couldn't read its list of paired phones, so none can connect";
            problem = Some(match fs::rename(folder.join(DEVICES), &kept) {
                Ok(()) => format!(
                    "{lost} until it pairs again. The old list is kept at {}. {error}",
                    kept.display()
                ),
                Err(move_error) => {
                    writable = false;
                    format!(
                        "{lost}. No phone can pair until {} is moved away. {error} {move_error}",
                        folder.join(DEVICES).display()
                    )
                }
            });
            Vec::new()
        });
        let devices = saved
            .into_iter()
            .map(|saved| Paired {
                id: saved.id,
                name: clean(&saved.name),
                key_sha256: saved.key_sha256,
                created_ms: saved.created_ms,
                last_used_ms: saved.last_used_ms.into(),
                saved_ms: saved.last_used_ms.into(),
                removed: false,
            })
            .collect();
        Self {
            folder,
            devices: RwLock::new(devices),
            code: Mutex::default(),
            watchers: Mutex::default(),
            problem,
            writable,
        }
    }

    fn devices_read(&self) -> RwLockReadGuard<'_, Vec<Paired>> {
        self.devices.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn devices_write(&self) -> RwLockWriteGuard<'_, Vec<Paired>> {
        self.devices.write().unwrap_or_else(PoisonError::into_inner)
    }

    fn current_code(&self) -> MutexGuard<'_, Option<Code>> {
        self.code.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Fires when the devices or the code changed. It never fills up.
    pub fn changes(&self) -> async_channel::Receiver<()> {
        let (sender, receiver) = async_channel::bounded(1);
        self.watchers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(sender);
        receiver
    }

    fn changed(&self) {
        let mut watchers = self.watchers.lock().unwrap_or_else(PoisonError::into_inner);
        watchers.retain(|watcher| {
            !matches!(
                watcher.try_send(()),
                Err(async_channel::TrySendError::Closed(()))
            )
        });
    }

    /// A new code, which ends the one before it.
    pub fn new_code(&self, clock: &Clock) -> PairingOffer {
        // The alphabet has 32 letters, so every one is as likely as the others.
        let letters = PAIRING_CODE_ALPHABET.as_bytes();
        let code: String = random::<PAIRING_CODE_LENGTH>()
            .iter()
            .map(|byte| char::from(letters[usize::from(*byte) % letters.len()]))
            .collect();
        let offer = PairingOffer {
            code,
            ends: clock.wall() + PAIRING_CODE_LIFETIME,
        };
        *self.current_code() = Some(Code {
            hash: hash(&offer.code),
            offer: offer.clone(),
            deadline: clock.now() + PAIRING_CODE_LIFETIME,
            wrong: 0,
        });
        self.changed();
        offer
    }

    /// The code that works now.
    pub fn code(&self, clock: &Clock) -> Option<PairingOffer> {
        self.current_code()
            .as_ref()
            .filter(|code| code.wrong < PAIRING_ATTEMPTS && code.current(clock))
            .map(|code| code.offer.clone())
    }

    pub fn cancel_code(&self) {
        let had = self.current_code().take().is_some();
        if had {
            self.changed();
        }
    }

    /// Uses up the code, if this is it.
    fn take_code(&self, tried: &str, clock: &Clock) -> Result<(), ErrorCode> {
        let mut held = self.current_code();
        let code = held.as_mut().ok_or(ErrorCode::BadCode)?;
        if code.wrong >= PAIRING_ATTEMPTS {
            return Err(ErrorCode::TooManyAttempts);
        }
        if !code.current(clock) {
            return Err(ErrorCode::BadCode);
        }
        if !same(&hash(tried), &code.hash) {
            code.wrong += 1;
            if code.wrong < PAIRING_ATTEMPTS {
                return Err(ErrorCode::BadCode);
            }
            drop(held);
            self.changed();
            return Err(ErrorCode::TooManyAttempts);
        }
        *held = None;
        Ok(())
    }

    /// Writes the list without the removed phones, and then forgets them.
    fn save(&self, devices: &mut Vec<Paired>) -> io::Result<()> {
        if !self.writable {
            return Err(io::Error::other(
                "The old list of paired phones is in the way.",
            ));
        }
        let saved = devices.iter().filter(|device| !device.removed);
        let file = File {
            devices: saved
                .map(|device| Saved {
                    id: device.id.clone(),
                    name: device.name.clone(),
                    key_sha256: device.key_sha256.clone(),
                    created_ms: device.created_ms,
                    last_used_ms: device.last_used_ms.load(Ordering::Relaxed),
                })
                .collect(),
        };
        write(&self.folder, DEVICES, &serde_json::to_vec(&file)?)?;
        devices.retain(|device| !device.removed);
        for device in devices {
            let used = device.last_used_ms.load(Ordering::Relaxed);
            device.saved_ms.store(used, Ordering::Relaxed);
        }
        Ok(())
    }

    /// Pairs a phone with the code on screen. Returns its id and its key, once
    /// it is on disk.
    pub fn pair(
        &self,
        code: &str,
        name: &str,
        clock: &Clock,
    ) -> Result<(String, String), ErrorCode> {
        self.take_code(code, clock)?;
        let id = Uuid::new_v4().to_string();
        let key = hex(&random::<KEY_BYTES>());
        let now = clock.millis();
        let mut devices = self.devices_write();
        devices.push(Paired {
            id: id.clone(),
            name: clean(name),
            key_sha256: hex(&hash(&key)),
            created_ms: now,
            last_used_ms: now.into(),
            saved_ms: now.into(),
            removed: false,
        });
        let saved = self.save(&mut devices);
        if saved.is_err() {
            devices.retain(|device| device.id != id);
        }
        drop(devices);
        // The code is gone either way.
        self.changed();
        saved.map_err(|_| ErrorCode::CouldNotSave)?;
        Ok((id, key))
    }

    pub fn sign_in(&self, id: &str, key: &str, clock: &Clock) -> Result<(), ErrorCode> {
        let now = clock.millis();
        let expired = {
            let devices = self.devices_read();
            let device = devices
                .iter()
                .find(|device| device.id == id && !device.removed)
                .filter(|device| same(hex(&hash(key)).as_bytes(), device.key_sha256.as_bytes()))
                .ok_or(ErrorCode::DeviceRemoved)?;
            device.expired(now)
        };
        if expired {
            let _ = self.remove(id);
            return Err(ErrorCode::DeviceRemoved);
        }
        Ok(())
    }

    /// Whether this phone still has access.
    pub fn allows(&self, id: &str, clock: &Clock) -> bool {
        let now = clock.millis();
        self.devices_read()
            .iter()
            .any(|device| device.id == id && !device.removed && !device.expired(now))
    }

    /// Notes that this phone is in use. While the returned guard lives, a
    /// removal waits, so that nothing a removed phone asked for starts after
    /// its removal returned. Nothing when it has no access any more.
    pub fn admit(&self, id: &str, clock: &Clock) -> Option<RwLockReadGuard<'_, Vec<Paired>>> {
        let now = clock.millis();
        let devices = self.devices_read();
        let device = devices.iter().find(|device| device.id == id)?;
        if device.removed || device.expired(now) {
            return None;
        }
        device.last_used_ms.store(now, Ordering::Relaxed);
        let stale = now.saturating_sub(device.saved_ms.load(Ordering::Relaxed))
            >= SAVE_USE_AFTER.as_millis() as u64;
        if !stale {
            return Some(devices);
        }
        // Once an hour, also when the write fails.
        device.saved_ms.store(now, Ordering::Relaxed);
        drop(devices);
        let _ = self.save(&mut self.devices_write());
        let devices = self.devices_read();
        let kept = devices.iter().any(|d| d.id == id && !d.removed);
        kept.then_some(devices)
    }

    /// Ends a phone's access now, and returns once that is on disk. If it can't
    /// be saved, the phone stays listed, without access, to be removed again.
    pub fn remove(&self, id: &str) -> Result<(), String> {
        let mut devices = self.devices_write();
        let Some(device) = devices.iter_mut().find(|device| device.id == id) else {
            return Ok(());
        };
        device.removed = true;
        let saved = self.save(&mut devices);
        drop(devices);
        self.changed();
        saved.map_err(|error| {
            format!(
                "The phone is locked out until Globe quits, but that couldn't be saved. \
                 Remove it again. {error}"
            )
        })
    }

    pub fn devices(&self, clock: &Clock) -> Vec<Device> {
        let time = |ms| UNIX_EPOCH + Duration::from_millis(ms);
        let now = clock.millis();
        self.devices_read()
            .iter()
            .filter(|device| !device.expired(now))
            .map(|device| Device {
                id: device.id.clone(),
                name: device.name.clone(),
                created: time(device.created_ms),
                last_used: time(device.last_used_ms.load(Ordering::Relaxed)),
            })
            .collect()
    }
}
