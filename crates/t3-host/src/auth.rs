//! A controller grants access to one running listener. A bootstrap code, a
//! bearer, a browser cookie and an RPC ticket are distinct credentials. Only digests are kept.
use crate::{Access, token_digest};
use serde_json::{Value, json};
use std::{
    io,
    sync::Mutex,
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use uuid::Uuid;

const TICKET_LIFETIME: Duration = Duration::from_secs(30);
const CODE_LIFETIME: Duration = Duration::from_secs(5 * 60);
const SESSION_LIFETIME: Duration = Duration::from_secs(24 * 3600);
const GUEST_LIFETIME: Duration = Duration::from_secs(15 * 60);
const MAX_TICKETS: usize = 64;
const MAX_SESSIONS: usize = 32;
pub(super) const ACCESS_TYPE: &str = "urn:ietf:params:oauth:token-type:access_token";

pub(super) struct Store {
    owner: StoredSession,
    credentials: Mutex<Credentials>,
    pub(super) outside: crate::outside::Grants,
    pub(super) board: std::sync::Arc<crate::guest::Board>,
}

#[derive(Default)]
struct Credentials {
    code: Option<Code>,
    sessions: Vec<StoredSession>,
    tickets: Vec<Ticket>,
}

struct Code {
    id: Uuid,
    digest: [u8; 32],
    grant: Grant,
    expiry: Expiry,
}

pub(super) enum Grant {
    Paired(Access),
    Guest,
    /// A guest who can also queue suggestions for the invited thread.
    Suggest(crate::guest::Invite),
}

struct StoredSession {
    digest: [u8; 32],
    session: Session,
    drafts: std::sync::Arc<globe_engine::engine::cli::workflows::ProjectDrafts>,
    apps: std::sync::Arc<crate::apps::Session>,
    // The store holds the sole sender. Removing a session wakes every socket,
    // including an idle one, without a timer or an entry per connection.
    revocation: (async_channel::Sender<()>, async_channel::Receiver<()>),
}

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub enum CredentialKind {
    Pairing,
    Session,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Credential {
    pub id: String,
    pub access: Access,
    pub guest: bool,
    pub connected: bool,
    pub expires_at: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct IssuedSession {
    pub credential: Credential,
    pub token: String,
}

impl Credential {
    fn new(id: Uuid, access: Access, guest: bool, expiry: Expiry) -> Self {
        Self {
            id: id.to_string(),
            access,
            guest,
            connected: false,
            expires_at: format!("{:.3}", expiry.at),
        }
    }
}

struct Ticket {
    digest: [u8; 32],
    origin: Option<String>,
    expiry: Expiry,
    session: Session,
}

#[derive(Clone, Copy)]
pub(super) struct Session {
    pub(super) id: Uuid,
    pub(super) access: Access,
    pub(super) guest: bool,
    pub(super) expiry: Option<Expiry>,
    pub(super) method: Method,
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub(super) enum Method {
    #[serde(rename = "bearer-access-token")]
    Bearer,
    #[serde(rename = "browser-session-cookie")]
    Browser,
}

// A monotonic deadline resists clock rollbacks. The public timestamp also
// expires a credential across system sleep when the monotonic clock pauses.
#[derive(Clone, Copy)]
pub(super) struct Expiry {
    pub(super) deadline: Instant,
    pub(super) at: jiff::Timestamp,
}

impl Expiry {
    pub(super) fn after(lifetime: Duration) -> Option<Self> {
        Some(Self {
            deadline: Instant::now() + lifetime,
            at: jiff::Timestamp::now().checked_add(lifetime).ok()?,
        })
    }

    pub(super) fn live(self) -> bool {
        self.deadline > Instant::now() && self.at > jiff::Timestamp::now()
    }
}

impl Session {
    fn live(self) -> bool {
        self.expiry.is_none_or(Expiry::live)
    }
}

pub(super) enum ExchangeError {
    Invalid,
    Scope,
    Busy,
}

impl Access {
    pub(super) fn permissions(self) -> Vec<&'static str> {
        let mut permissions = vec!["orchestration:read"];
        if self.operate {
            permissions.push("orchestration:operate");
        }
        if self.read_files() {
            permissions.push("filesystem:read");
        }
        if self.edit_files {
            permissions.push("filesystem:write");
        }
        if self.git_write {
            permissions.push("source-control:write");
        }
        if self.terminal {
            permissions.extend(["terminal:read", "terminal:operate"]);
        }
        permissions
    }

    fn includes(self, other: Self) -> bool {
        (!other.operate || self.operate)
            && (!other.mcp_apps || (self.mcp_apps && other.operate))
            && (!other.workflows || self.workflows)
            && (!other.changes || self.changes)
            && (!other.read_issues() || self.read_issues())
            && (!other.edit_issues || self.edit_issues)
            && (!other.read_files() || self.read_files())
            && (!other.edit_files || self.edit_files)
            && (!other.git_write || self.git_write)
            && (!other.terminal || self.terminal)
    }

    fn restrict(self, scope: Option<&str>) -> Result<Self, ExchangeError> {
        let Some(scope) = scope else { return Ok(self) };
        let has = |name| scope.split_ascii_whitespace().any(|item| item == name);
        // There is no native session without conversation read access. Never
        // infer that permission from operate or any other requested scope.
        if !has("orchestration:read") {
            return Err(ExchangeError::Scope);
        }
        let files = self.read_files() && has("filesystem:read");
        Ok(Self {
            operate: self.operate && has("orchestration:operate"),
            files,
            edit_files: files && self.edit_files && has("filesystem:write"),
            git_write: self.git_write && has("source-control:write"),
            terminal: self.terminal && has("terminal:read") && has("terminal:operate"),
            mcp_apps: self.operate
                && self.mcp_apps
                && has("orchestration:operate")
                && has("mcp-apps:operate"),
            // A client requesting chat controls and workflow reads must also
            // explicitly ask for workflow controls to combine these grants.
            workflows: self.workflows
                && has("workflows:read")
                && (!self.operate || !has("orchestration:operate") || has("workflows:operate")),
            // Explicit T3 scope requests omit the remaining native extensions.
            issues: false,
            edit_issues: false,
            changes: false,
        })
    }
}

pub(super) fn secret() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

impl Credentials {
    fn revoke_session(&mut self, id: Uuid) -> bool {
        let Some(index) = self.sessions.iter().position(|item| item.session.id == id) else {
            return false;
        };
        self.sessions.swap_remove(index);
        self.tickets.retain(|ticket| ticket.session.id != id);
        true
    }

    fn create_session(
        &mut self,
        access: Access,
        lifetime: Duration,
        guest: bool,
        method: Method,
        replace: Option<Uuid>,
    ) -> Option<IssuedSession> {
        self.sessions.retain(|bearer| bearer.session.live());
        let token = secret();
        let expiry = Expiry::after(lifetime)?;
        let id = Uuid::new_v4();
        let stored = StoredSession {
            digest: token_digest(&token)?,
            drafts: Default::default(),
            apps: Default::default(),
            revocation: async_channel::bounded(1),
            session: Session {
                id,
                access,
                guest,
                expiry: Some(expiry),
                method,
            },
        };
        if let Some(id) = replace {
            self.revoke_session(id);
        }
        if self.sessions.len() >= MAX_SESSIONS {
            return None;
        }
        self.sessions.push(stored);
        Some(IssuedSession {
            credential: Credential::new(id, access, guest, expiry),
            token,
        })
    }
}

impl Store {
    pub(super) fn permits_operation(&self) -> bool {
        self.owner.session.access.operate
    }

    pub(super) fn new(digest: [u8; 32], access: Access) -> Self {
        Self {
            owner: StoredSession {
                digest,
                drafts: Default::default(),
                apps: Default::default(),
                revocation: async_channel::bounded(1),
                session: Session {
                    id: Uuid::new_v4(),
                    access,
                    guest: false,
                    expiry: None,
                    method: Method::Bearer,
                },
            },
            credentials: Default::default(),
            outside: Default::default(),
            board: Default::default(),
        }
    }

    pub(super) fn pairing_code(&self, grant: Grant) -> io::Result<String> {
        if let Grant::Paired(access) = &grant
            && !self.owner.session.access.includes(*access)
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Access exceeds the listener grant.",
            ));
        }
        let mut state = self
            .credentials
            .lock()
            .map_err(|_| io::Error::other("Session unavailable."))?;
        let raw = secret();
        state.code = Some(Code {
            id: Uuid::new_v4(),
            digest: token_digest(&raw).ok_or_else(|| io::Error::other("Pairing unavailable."))?,
            grant,
            expiry: Expiry::after(CODE_LIFETIME)
                .ok_or_else(|| io::Error::other("Pairing unavailable."))?,
        });
        Ok(raw)
    }

    pub(super) fn exchange(&self, raw: &str, scope: Option<&str>) -> Result<Value, ExchangeError> {
        let (issued, lifetime) = self.consume_code(raw, scope, Method::Bearer, None)?;
        Ok(json!({
            "access_token":issued.token, "issued_token_type":ACCESS_TYPE, "token_type":"Bearer",
            "expires_in":lifetime.as_secs(), "scope":issued.credential.access.permissions().join(" "),
        }))
    }

    pub(super) fn exchange_browser(
        &self,
        raw: &str,
        previous: Option<Session>,
    ) -> Result<(IssuedSession, Duration), ExchangeError> {
        let replace = previous
            .filter(|s| s.method == Method::Browser)
            .map(|s| s.id);
        self.consume_code(raw, None, Method::Browser, replace)
    }

    fn consume_code(
        &self,
        raw: &str,
        scope: Option<&str>,
        method: Method,
        replace: Option<Uuid>,
    ) -> Result<(IssuedSession, Duration), ExchangeError> {
        use ExchangeError::*;
        let digest = token_digest(raw).ok_or(Invalid)?;
        let mut state = self.credentials.lock().map_err(|_| Busy)?;
        let code = state
            .code
            .as_ref()
            .filter(|c| c.expiry.live() && bool::from(c.digest.ct_eq(&digest)))
            .ok_or(Invalid)?;
        let guest = !matches!(code.grant, Grant::Paired(_));
        let (access, lifetime) = match &code.grant {
            Grant::Paired(access) if method == Method::Browser && access.edit_issues => {
                return Err(Invalid);
            }
            Grant::Paired(access) => (access.restrict(scope)?, SESSION_LIFETIME),
            Grant::Guest | Grant::Suggest(_) => {
                (Access::default().restrict(scope)?, GUEST_LIFETIME)
            }
        };
        let issued = state
            .create_session(access, lifetime, guest, method, replace)
            .ok_or(Busy)?;
        if let Some(Code {
            grant: Grant::Suggest(invite),
            ..
        }) = state.code.take()
            && let Some(Session {
                id,
                expiry: Some(expiry),
                ..
            }) = state.sessions.last().map(|stored| stored.session)
        {
            self.board.admit(id, invite, expiry);
        }
        state.code = None;
        if let Some(previous) = replace {
            self.board.end(previous);
        }
        Ok((issued, lifetime))
    }

    pub(super) fn issue_session(&self, access: Access, seconds: u64) -> io::Result<IssuedSession> {
        let lifetime = Duration::from_secs(seconds);
        if lifetime.is_zero()
            || lifetime > SESSION_LIFETIME
            || access.changes
            || (access.edit_files && !access.files)
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if !self.owner.session.access.includes(access) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        self.credentials
            .lock()
            .ok()
            .and_then(|mut state| {
                state.create_session(access, lifetime, false, Method::Bearer, None)
            })
            .ok_or_else(|| io::Error::other("Session unavailable."))
    }

    pub(super) fn list(&self, kind: CredentialKind) -> io::Result<Vec<Credential>> {
        let state = self
            .credentials
            .lock()
            .map_err(|_| io::Error::other("Session unavailable."))?;
        Ok(match kind {
            CredentialKind::Pairing => state
                .code
                .iter()
                .filter(|code| code.expiry.live())
                .map(|code| {
                    let (access, guest) = match &code.grant {
                        Grant::Paired(access) => (*access, false),
                        Grant::Guest | Grant::Suggest(_) => (Access::default(), true),
                    };
                    Credential::new(code.id, access, guest, code.expiry)
                })
                .collect(),
            CredentialKind::Session => state
                .sessions
                .iter()
                .filter_map(|bearer| {
                    let session = bearer.session;
                    let expiry = session.expiry.filter(|expiry| expiry.live())?;
                    let mut entry =
                        Credential::new(session.id, session.access, session.guest, expiry);
                    entry.connected = bearer.revocation.1.receiver_count() > 1;
                    Some(entry)
                })
                .collect(),
        })
    }

    pub(super) fn revoke(&self, kind: CredentialKind, id: &str) -> io::Result<bool> {
        let id = Uuid::try_parse(id).map_err(|_| io::ErrorKind::InvalidInput)?;
        let mut state = self
            .credentials
            .lock()
            .map_err(|_| io::Error::other("Session unavailable."))?;
        match kind {
            CredentialKind::Pairing => Ok(state.code.take_if(|code| code.id == id).is_some()),
            CredentialKind::Session => {
                let revoked = state.revoke_session(id);
                if revoked {
                    self.board.end(id);
                }
                Ok(revoked)
            }
        }
    }

    pub(super) fn proposer(&self, session: Session) -> Option<crate::guest::Proposer> {
        if !session.guest || !session.live() {
            return None;
        }
        self.board.proposer(session.id)
    }

    pub(super) fn apps(&self, session: Session) -> Option<std::sync::Arc<crate::apps::Session>> {
        if session.guest || !session.access.operate || !session.access.mcp_apps {
            return None;
        }
        if session.id == self.owner.session.id {
            return Some(self.owner.apps.clone());
        }
        self.credentials
            .lock()
            .ok()?
            .sessions
            .iter()
            .find(|s| s.session.id == session.id && s.session.live())
            .map(|s| s.apps.clone())
    }

    // Keep definitions and idempotency receipts across reconnects, but never
    // share either with another login on this listener.
    pub(super) fn draft_author(&self, session: Session) -> Option<crate::workflows::Author> {
        if session.guest || !session.access.operate || !session.access.workflows {
            return None;
        }
        let drafts = if session.id == self.owner.session.id {
            self.owner.drafts.clone()
        } else {
            self.credentials
                .lock()
                .ok()?
                .sessions
                .iter()
                .find(|s| s.session.id == session.id && s.session.live())?
                .drafts
                .clone()
        };
        Some(crate::workflows::Author {
            id: session.id,
            drafts,
        })
    }

    pub(super) fn watch(&self, session: Session) -> Option<async_channel::Receiver<()>> {
        let state = self.credentials.lock().ok()?;
        state
            .sessions
            .iter()
            .find(|bearer| bearer.session.id == session.id && bearer.session.live())
            .map(|bearer| bearer.revocation.1.clone())
    }

    pub(super) fn authenticate(&self, raw: &str) -> Option<Session> {
        self.lookup(raw, Method::Bearer)
    }

    pub(super) fn authenticate_browser(&self, raw: &str) -> Option<Session> {
        self.lookup(raw, Method::Browser)
    }

    fn lookup(&self, raw: &str, method: Method) -> Option<Session> {
        let digest = token_digest(raw)?;
        if method == Method::Bearer && bool::from(self.owner.digest.ct_eq(&digest)) {
            return Some(self.owner.session);
        }
        let state = self.credentials.lock().ok()?;
        state
            .sessions
            .iter()
            .find(|stored| {
                stored.session.method == method
                    && stored.session.live()
                    && bool::from(stored.digest.ct_eq(&digest))
            })
            .map(|bearer| bearer.session)
    }

    pub(super) fn issue(&self, session: Session, origin: Option<&str>) -> Option<Value> {
        let mut state = self.credentials.lock().ok()?;
        state.tickets.retain(|ticket| ticket.expiry.live());
        if state.tickets.len() >= MAX_TICKETS
            || !session.live()
            || (session.id != self.owner.session.id
                && !state.sessions.iter().any(|b| b.session.id == session.id))
        {
            return None;
        }
        let ticket = secret();
        let mut expiry = Expiry::after(TICKET_LIFETIME)?;
        if let Some(end) = session.expiry {
            expiry.deadline = expiry.deadline.min(end.deadline);
            expiry.at = expiry.at.min(end.at);
        }
        state.tickets.push(Ticket {
            digest: token_digest(&ticket)?,
            origin: origin.map(str::to_owned),
            expiry,
            session,
        });
        Some(json!({"ticket":ticket,"expiresAt":format!("{:.3}", expiry.at)}))
    }

    pub(super) fn redeem(&self, secret: &str, origin: Option<&str>) -> Option<Session> {
        let digest = token_digest(secret)?;
        let mut state = self.credentials.lock().ok()?;
        let index = state.tickets.iter().position(|ticket| {
            ticket.expiry.live()
                && ticket.origin.as_deref() == origin
                && bool::from(ticket.digest.ct_eq(&digest))
        })?;
        Some(state.tickets.swap_remove(index).session)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revocation_closes_each_connection_and_invalidates_outstanding_tickets() {
        let owner = secret();
        let store = Store::new(token_digest(&owner).unwrap(), Access::default());
        let code = store.pairing_code(Grant::Guest).unwrap();
        let redeemed = store.exchange(&code, None).ok().unwrap();
        let raw = redeemed["access_token"].as_str().unwrap();
        let guest = store.authenticate(raw).unwrap();
        let ticket = store.issue(guest, None).unwrap();
        let first = store.watch(guest).unwrap();
        let second = store.watch(guest).unwrap();
        let entries = store.list(CredentialKind::Session).unwrap();
        assert_eq!(entries.len(), 1);
        assert!(entries[0].guest);
        assert!(entries[0].connected);
        assert!(!serde_json::to_string(&entries).unwrap().contains(raw));
        assert!(!first.is_closed() && !second.is_closed());
        assert!(
            store
                .revoke(CredentialKind::Session, &entries[0].id)
                .unwrap()
        );
        assert!(first.is_closed() && second.is_closed());
        assert!(store.authenticate(raw).is_none());
        assert!(
            store
                .redeem(ticket["ticket"].as_str().unwrap(), None)
                .is_none()
        );
        assert!(store.watch(guest).is_none());
        assert!(store.issue(guest, None).is_none());
        assert!(store.authenticate(&owner).is_some());
        assert!(store.list(CredentialKind::Session).unwrap().is_empty());
    }

    #[test]
    fn issue_writes_require_an_explicit_grant_and_can_be_narrowed_to_reads() {
        let reader: Access = serde_json::from_value(json!({
            "operate":false, "changes":false, "issues":true, "files":false
        }))
        .unwrap();
        assert_eq!(reader.scopes(), ["orchestration:read", "issues:read"]);
        let writer = Access {
            edit_issues: true,
            ..Default::default()
        };
        let both = ["orchestration:read", "issues:read", "issues:write"];
        assert_eq!(writer.scopes(), both);
        let read_only = Store::new([1; 32], reader);
        assert!(read_only.pairing_code(Grant::Paired(writer)).is_err());
        assert!(read_only.issue_session(writer, 60).is_err());

        let store = Store::new([1; 32], writer);
        let native = store.pairing_code(Grant::Paired(writer)).unwrap();
        assert!(store.exchange_browser(&native, None).is_err());
        assert!(store.exchange(&native, None).is_ok());
        let issued = store.issue_session(reader, 60).unwrap();
        assert_eq!(issued.credential.access.scopes(), reader.scopes());
        let exchange = |grant, scope| {
            let code = store.pairing_code(grant).unwrap();
            let reply = store.exchange(&code, scope).ok().unwrap();
            let token = reply["access_token"].as_str().unwrap();
            store.authenticate(token).unwrap().access.scopes()
        };
        assert_eq!(exchange(Grant::Paired(writer), None), both);
        assert_eq!(exchange(Grant::Paired(reader), None), reader.scopes());
        assert_eq!(exchange(Grant::Guest, None), ["orchestration:read"]);
        assert_eq!(
            exchange(Grant::Paired(writer), Some("orchestration:read")),
            ["orchestration:read"]
        );
    }

    #[test]
    fn issuing_a_scoped_session_preserves_pending_pairing_and_the_controller() {
        let store = Store::new(
            [7; 32],
            Access {
                files: true,
                ..Default::default()
            },
        );
        let owner = store.owner.session;
        let owner_ticket = store.issue(owner, None).unwrap();
        let pending = store.pairing_code(Grant::Guest).unwrap();
        let too_wide = Access {
            operate: true,
            ..Default::default()
        };
        assert!(store.issue_session(too_wide, 60).is_err());
        for seconds in [0, 86_401] {
            assert!(store.issue_session(Access::default(), seconds).is_err());
        }
        let issued = store.issue_session(Access::default(), 60).unwrap();
        let session = store.authenticate(&issued.token).unwrap();
        assert_eq!(session.access.scopes(), ["orchestration:read"]);
        assert_eq!(session.id.to_string(), issued.credential.id);
        assert!(
            !store
                .revoke(CredentialKind::Session, &owner.id.to_string())
                .unwrap()
        );
        assert!(
            store
                .redeem(owner_ticket["ticket"].as_str().unwrap(), None)
                .is_some()
        );
        let codes = store.list(CredentialKind::Pairing).unwrap();
        assert_eq!(codes.len(), 1);
        assert!(!serde_json::to_string(&codes).unwrap().contains(&pending));
        assert!(
            !store
                .revoke(CredentialKind::Pairing, &issued.credential.id)
                .unwrap()
        );
        assert!(store.revoke(CredentialKind::Pairing, &codes[0].id).unwrap());
        assert!(store.exchange(&pending, None).is_err());
        assert!(store.authenticate(&issued.token).is_some());
    }

    #[test]
    fn wall_clock_expiry_during_sleep_prevents_a_new_ticket() {
        let store = Store::new([1; 32], Access::default());
        let mut session = store.owner.session;
        session.expiry = Some(Expiry {
            deadline: Instant::now() + GUEST_LIFETIME,
            at: jiff::Timestamp::UNIX_EPOCH,
        });
        assert!(store.issue(session, None).is_none());
        session.expiry = Some(Expiry {
            deadline: Instant::now(),
            at: jiff::Timestamp::MAX,
        });
        assert!(store.issue(session, None).is_none());
    }
}
