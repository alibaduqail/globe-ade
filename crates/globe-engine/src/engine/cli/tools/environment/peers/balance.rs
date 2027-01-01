//! Chooses the computer where a new thread starts. Callers read every fact
//! through their existing peer path and pass it in. Nothing here reaches a
//! network, links a server, approves a device or widens a grant.

use crate::saved_file;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
    sync::Mutex,
};

#[cfg(test)]
mod tests;

const FILE: &str = "load-balancing.json";
const LIMIT: u64 = 64 * 1024;
const GROUPS: usize = 32;
const MEMBERS: usize = 8;

/// The order of the variants is the order in which hosts are tried.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum Preference {
    Prefer,
    #[default]
    Normal,
    Last,
    Never,
}

impl Preference {
    pub fn name(self) -> &'static str {
        match self {
            Self::Prefer => "Prefer",
            Self::Normal => "Normal",
            Self::Last => "Last resort",
            Self::Never => "Never",
        }
    }

    /// The choice after this one on a control that cycles through them.
    pub fn next(self) -> Self {
        match self {
            Self::Prefer => Self::Normal,
            Self::Normal => Self::Last,
            Self::Last => Self::Never,
            Self::Never => Self::Prefer,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Health {
    Ready,
    /// Its first answer hasn't arrived.
    Checking,
    Unreachable,
    Expired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Load {
    /// Threads that are starting, running or queued there.
    Running(u32),
    Unknown,
}

impl Load {
    fn rank(self) -> (bool, u32) {
        match self {
            Self::Running(count) => (false, count),
            Self::Unknown => (true, 0),
        }
    }
}

/// What the caller read about one host. A host appears once.
pub struct Candidate<K> {
    pub host: K,
    pub label: String,
    /// The user or the host's operator bound it to this project by exact id.
    pub bound: bool,
    /// The host lets this computer start a thread there.
    pub granted: bool,
    /// The host supports the requested handoff features (e.g. draft/patch).
    pub supported: bool,
    pub health: Health,
    pub load: Load,
    pub preference: Preference,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Excluded {
    Never,
    Unbound,
    Ungranted,
    Unsupported,
    Checking,
    Unreachable,
    Expired,
}

impl<K> Candidate<K> {
    fn excluded(&self) -> Option<Excluded> {
        Some(match (self.preference, self.health) {
            (Preference::Never, _) => Excluded::Never,
            (_, Health::Expired) => Excluded::Expired,
            (_, Health::Unreachable) => Excluded::Unreachable,
            (_, Health::Checking) => Excluded::Checking,
            _ if !self.granted => Excluded::Ungranted,
            _ if !self.bound => Excluded::Unbound,
            _ if !self.supported => Excluded::Unsupported,
            (_, Health::Ready) => return None,
        })
    }
}

pub struct Row<K> {
    pub host: K,
    pub label: String,
    pub load: Load,
    pub preference: Preference,
    pub excluded: Option<Excluded>,
}

impl<K> Row<K> {
    pub fn status(&self) -> String {
        let load = match self.load {
            Load::Running(count) => format!("{count} running"),
            Load::Unknown => "Load unknown".into(),
        };
        match self.excluded {
            None => format!("{load} · {}", self.preference.name()),
            Some(Excluded::Never) => "Never chosen automatically".into(),
            Some(Excluded::Unbound) => "Not bound to this project".into(),
            Some(Excluded::Ungranted) => "No permission to start threads there".into(),
            Some(Excluded::Unsupported) => "Does not support this handoff".into(),
            Some(Excluded::Checking) => "Checking".into(),
            Some(Excluded::Unreachable) => "Unreachable".into(),
            Some(Excluded::Expired) => "Link expired".into(),
        }
    }
}

/// Every host, with the ones that can take the thread first and in the order
/// they would be chosen.
pub struct Plan<K> {
    rows: Vec<Row<K>>,
}

impl<K: Ord> Plan<K> {
    pub fn new(candidates: impl IntoIterator<Item = Candidate<K>>) -> Self {
        let mut rows: Vec<_> = candidates
            .into_iter()
            .map(|candidate| Row {
                excluded: candidate.excluded(),
                host: candidate.host,
                label: candidate.label,
                load: candidate.load,
                preference: candidate.preference,
            })
            .collect();
        rows.sort_by(|a, b| {
            (a.excluded.is_some(), a.preference, a.load.rank())
                .cmp(&(b.excluded.is_some(), b.preference, b.load.rank()))
                .then_with(|| a.host.cmp(&b.host))
        });
        Self { rows }
    }

    pub fn rows(&self) -> &[Row<K>] {
        &self.rows
    }

    pub fn selected(&self) -> Option<&Row<K>> {
        self.rows.first().filter(|row| row.excluded.is_none())
    }

    pub fn eligible(&self) -> impl Iterator<Item = &Row<K>> {
        self.rows.iter().take_while(|row| row.excluded.is_none())
    }

    pub fn reason(&self) -> Option<&'static str> {
        let mut eligible = self.eligible();
        let first = eligible.next()?;
        let Some(second) = eligible.next() else {
            return Some("It is the only computer that can take it.");
        };
        Some(if first.preference != second.preference {
            match first.preference {
                Preference::Prefer => "It is set to Prefer.",
                _ => "The others are set to Last resort.",
            }
        } else if first.load.rank() != second.load.rank() {
            "It has the fewest running threads."
        } else {
            "It ties with the next one, and the order is fixed."
        })
    }
}

/// What the user chose. A file Globe can't read turns balancing off and is
/// never saved over.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub enabled: bool,
    /// Globe Connect device ids.
    pub computers: BTreeMap<String, Preference>,
    /// Linked environment ids.
    pub environments: BTreeMap<String, Preference>,
    pub groups: Vec<Group>,
}

/// Spaces on different computers that the user bound to each other.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    pub id: String,
    pub members: Vec<Member>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Member {
    pub device: String,
    pub space: String,
    /// Shown to the user only. Never matched.
    pub label: String,
}

fn id(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= 256 && !text.chars().any(char::is_control)
}

fn label(text: &str) -> bool {
    text.chars().count() <= 200 && !text.chars().any(char::is_control)
}

impl Settings {
    pub fn read(root: &Path) -> io::Result<Self> {
        let settings: Self = saved_file::read_private(root, FILE, LIMIT)?;
        if settings.valid() {
            Ok(settings)
        } else {
            Err(io::ErrorKind::InvalidData.into())
        }
    }

    /// Only desktop windows edit these preferences. Serialize their replacements
    /// and refuse to overwrite another window's choices or a damaged file.
    pub fn save(&self, root: &Path, previous: &Self) -> io::Result<()> {
        static SAVING: Mutex<()> = Mutex::new(());
        let _guard = SAVING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !self.valid() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if Self::read(root)? != *previous {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        let file = saved_file::prepare(root, |out| Ok(serde_json::to_writer_pretty(out, self)?))?;
        if file.as_file().metadata()?.len() > LIMIT {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        file.as_file().sync_all()?;
        file.persist(root.join(FILE))?;
        Ok(())
    }

    fn valid(&self) -> bool {
        let mut groups = BTreeSet::new();
        let mut spaces = BTreeSet::new();
        self.groups.len() <= GROUPS
            && self
                .computers
                .keys()
                .chain(self.environments.keys())
                .all(|key| id(key))
            && self.groups.iter().all(|group| {
                let mut devices = BTreeSet::new();
                id(&group.id)
                    && groups.insert(group.id.as_str())
                    && (1..=MEMBERS).contains(&group.members.len())
                    && group.members.iter().all(|m| {
                        id(&m.device)
                            && id(&m.space)
                            && label(&m.label)
                            && devices.insert(m.device.as_str())
                            && spaces.insert((m.device.as_str(), m.space.as_str()))
                    })
            })
    }

    pub fn computer(&self, device: &str) -> Preference {
        self.computers.get(device).copied().unwrap_or_default()
    }

    pub fn environment(&self, id: &str) -> Preference {
        self.environments.get(id).copied().unwrap_or_default()
    }

    pub fn set_computer(&mut self, device: &str, preference: Preference) {
        if preference == Preference::Normal {
            self.computers.remove(device);
        } else {
            self.computers.insert(device.to_owned(), preference);
        }
    }

    pub fn group(&self, device: &str, space: &str) -> Option<&Group> {
        self.groups.iter().find(|group| {
            group
                .members
                .iter()
                .any(|m| m.device == device && m.space == space)
        })
    }

    /// Starts a group with this space, or adds it to the group `into`. A space
    /// belongs to one group at most, and a group holds one space per computer.
    pub fn bind(&mut self, member: Member, into: Option<&str>) -> bool {
        if !id(&member.device)
            || !id(&member.space)
            || !label(&member.label)
            || self.group(&member.device, &member.space).is_some()
        {
            return false;
        }
        match into {
            None if self.groups.len() < GROUPS => {
                self.groups.push(Group {
                    id: uuid::Uuid::new_v4().to_string(),
                    members: vec![member],
                });
                true
            }
            None => false,
            Some(into) => {
                let Some(group) = self.groups.iter_mut().find(|g| g.id == into) else {
                    return false;
                };
                if group.members.len() >= MEMBERS
                    || group.members.iter().any(|m| m.device == member.device)
                {
                    return false;
                }
                group.members.push(member);
                true
            }
        }
    }

    pub fn unbind(&mut self, device: &str, space: &str) {
        for group in &mut self.groups {
            group
                .members
                .retain(|m| m.device != device || m.space != space);
        }
        self.groups.retain(|group| !group.members.is_empty());
    }
}
