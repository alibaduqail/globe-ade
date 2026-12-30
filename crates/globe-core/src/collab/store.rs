//! Private state for one project hosted by one Globe profile.
use super::*;
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

mod disk;
mod messages;
mod runs;
#[cfg(test)]
mod tests;

const FILE_LIMIT: usize = 4 * 1024 * 1024;
const TOO_LARGE: &str = "Choose a file up to 4 MiB.";
const AUTH: &str = "This session is invalid or has been revoked.";
const JOIN: &str = "This invitation is invalid, expired, or already used.";
const DENIED: &str = "That action is not available to this team member.";

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn secret() -> String {
    Uuid::new_v4().simple().to_string()
}

fn fingerprint(value: &str) -> [u8; 32] {
    Sha256::digest(value.as_bytes()).into()
}

fn label(input: &str) -> Result<String, String> {
    let value = input.trim();
    if value.is_empty() || value.len() > 96 || value.chars().any(char::is_control) {
        return Err("Enter a name of up to 96 bytes on one line.".into());
    }
    Ok(value.to_owned())
}

#[derive(Clone, Serialize, Deserialize)]
enum Access {
    Invited { hash: [u8; 32], expires: i64 },
    Session([u8; 32]),
    Revoked,
}

#[derive(Clone, Serialize, Deserialize)]
struct Account {
    id: u64,
    name: String,
    role: Role,
    access: Access,
    revision: u64,
    seen: Vec<(Room, u64)>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    thread_seen: BTreeMap<u64, u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    sent: BTreeMap<SendId, u64>,
}

impl Account {
    fn member(&self) -> Member {
        Member {
            id: self.id,
            name: self.name.clone(),
            role: self.role,
            active: matches!(self.access, Access::Session(_)),
            pending: matches!(self.access, Access::Invited { expires, .. } if expires > now()),
        }
    }

    fn admin(&self) -> bool {
        self.role == Role::Admin
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Data {
    revision: u64,
    name: String,
    repo: Option<String>,
    accounts: Vec<Account>,
    channels: Vec<String>,
    posts: Vec<Post>,
    pulls: Vec<Pull>,
    runs: Vec<Run>,
    submitted: Vec<u64>,
}

impl Data {
    fn actor(&self, token: &str) -> Result<&Account, String> {
        let hash = fingerprint(token);
        self.accounts
            .iter()
            .find(|a| matches!(a.access, Access::Session(stored) if stored == hash))
            .ok_or_else(|| AUTH.into())
    }

    fn notify_all(&mut self) {
        for a in &mut self.accounts {
            a.revision = self.revision
        }
    }

    fn invite(&mut self, name: &str, role: Role) -> Result<String, String> {
        let name = label(name)?;
        let folded = name.to_lowercase();
        if self.accounts.iter().any(|a| {
            let m = a.member();
            (m.active || m.pending) && folded == a.name.to_lowercase()
        }) {
            return Err("Another member or pending invitation already uses this name.".into());
        }
        if self.accounts.len() >= 512 {
            return Err("This team has reached its membership limit.".into());
        }
        let code = secret();
        self.accounts.push(Account {
            id: self.accounts.len() as u64 + 1,
            name,
            role,
            access: Access::Invited {
                hash: fingerprint(&code),
                expires: now() + 86_400,
            },
            seen: Vec::new(),
            thread_seen: BTreeMap::new(),
            sent: BTreeMap::new(),
            revision: self.revision,
        });
        self.notify_all();
        Ok(code)
    }

    fn revoke(&mut self, target: u64) -> Result<(), String> {
        let account = self
            .accounts
            .iter_mut()
            .find(|a| a.id == target && a.id != 1 && !matches!(a.access, Access::Revoked))
            .ok_or(DENIED)?;
        account.access = Access::Revoked;
        for run in &mut self.runs {
            if (run.by == target && run.state == Progress::Waiting)
                || (run.admin == Some(target) && run.state == Progress::Running)
            {
                run.state = Progress::Superseded
            }
        }
        self.notify_all();
        Ok(())
    }
}

pub struct Store {
    dir: PathBuf,
    data: Data,
}

impl Store {
    pub fn create(
        dir: &Path,
        name: &str,
        owner: &str,
        repo: Option<String>,
    ) -> Result<(Self, String), String> {
        let session = secret();
        let data = Data {
            revision: 1,
            name: label(name)?,
            repo,
            accounts: vec![Account {
                id: 1,
                name: label(owner)?,
                role: Role::Admin,
                access: Access::Session(fingerprint(&session)),
                seen: vec![],
                thread_seen: BTreeMap::new(),
                sent: BTreeMap::new(),
                revision: 1,
            }],
            channels: vec!["general".into(), "engineering".into()],
            posts: vec![],
            pulls: vec![],
            runs: vec![],
            submitted: vec![],
        };
        disk::persist(dir, &data, true)?;
        Ok((
            Self {
                dir: dir.to_owned(),
                data,
            },
            session,
        ))
    }

    pub fn open(dir: &Path) -> Result<Self, String> {
        let mut store = Self {
            dir: dir.to_owned(),
            data: disk::load(dir)?,
        };
        if store.data.runs.iter().any(|r| r.state == Progress::Running) {
            let mut state = store.edit()?;
            for run in &mut state.runs {
                if run.state == Progress::Running {
                    run.state = Progress::Failed
                }
            }
            state.notify_all();
            store.commit(state)?;
        }
        Ok(store)
    }

    fn edit(&self) -> Result<Data, String> {
        let mut state = self.data.clone();
        state.revision = state
            .revision
            .checked_add(1)
            .ok_or("Team revision limit reached.")?;
        Ok(state)
    }

    fn commit(&mut self, state: Data) -> Result<(), String> {
        disk::persist(&self.dir, &state, false)?;
        self.data = state;
        Ok(())
    }

    pub fn redeem(&mut self, invite: &str) -> Result<String, String> {
        let hash = fingerprint(invite);
        let i = self
            .data
            .accounts
            .iter()
            .position(|a| {
                matches!(a.access, Access::Invited { hash: stored, expires }
                if hash == stored && now() < expires)
            })
            .ok_or(JOIN)?;
        let session = secret();
        let mut state = self.edit()?;
        state.accounts[i].access = Access::Session(fingerprint(&session));
        state.notify_all();
        self.commit(state)?;
        Ok(session)
    }

    pub fn identity(&self, token: &str) -> Result<Member, String> {
        Ok(self.data.actor(token)?.member())
    }

    pub fn revision(&self, token: &str) -> Result<u64, String> {
        Ok(self.data.actor(token)?.revision)
    }

    pub fn view(&self, token: &str) -> Result<View, String> {
        self.changes(token, 0)
    }

    pub fn changes(&self, token: &str, after: u64) -> Result<View, String> {
        let data = &self.data;
        let who = data.actor(token)?;
        Ok(View {
            revision: who.revision,
            name: data.name.clone(),
            repo: data.repo.clone(),
            me: who.id,
            members: data.accounts.iter().map(Account::member).collect(),
            channels: data.channels.clone(),
            posts: data.messages(&who.member(), if after > who.revision { 0 } else { after }),
            seen: who.seen.clone(),
            thread_seen: who.thread_seen.clone(),
            pulls: data.current_pulls(),
            runs: data.runs.clone(),
        })
    }

    pub fn apply(&mut self, token: &str, command: Command) -> Result<Option<String>, String> {
        if self.replayed_post(token, &command)? {
            return Ok(None);
        }
        let actor = self.identity(token)?;
        let admin = actor.role == Role::Admin;
        let mut state = self.edit()?;
        let mut invite = None;
        let mut upload = None;
        match command {
            Command::Invite { name, role } if admin => invite = Some(state.invite(&name, role)?),
            Command::Revoke { member } if admin && member != actor.id => state.revoke(member)?,
            Command::CreateChannel { name } if admin => state.channel(name)?,
            Command::Post {
                send_id,
                room,
                body,
                reply,
                file,
            } => {
                upload = state.post(&actor, room, body, reply, file)?;
                let id = state.revision;
                state.account_mut(&actor)?.sent.insert(send_id, id);
            }
            Command::React { post, emoji } => state.react(&actor, post, emoji)?,
            Command::Seen {
                room,
                thread,
                through,
            } => {
                if !state.mark(&actor, room, thread, through)? {
                    return Ok(None);
                }
            }
            Command::Request { number, head } => state.request(&actor, number, head)?,
            Command::Decide { run, approve } if admin => state.decide(&actor, run, approve)?,
            Command::Report { run, success } if admin => state.report(&actor, run, success)?,
            _ => return Err(DENIED.into()),
        }
        if let Some(bytes) = upload {
            let id = state.revision;
            disk::upload(&self.dir, id, &bytes)?;
            if let Err(error) = self.commit(state) {
                let _ = std::fs::remove_file(self.dir.join(format!("post-{id}")));
                return Err(error);
            }
        } else {
            self.commit(state)?
        }
        Ok(invite)
    }
}
