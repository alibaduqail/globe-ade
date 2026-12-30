//! Outside MCP clients have no ambient desktop identity. Access starts with a
//! controller-issued invitation and ends with this listener. None of these
//! credentials is a WebSocket ticket or an environment bearer.
#[cfg(test)]
mod tests;

use crate::{
    auth::{Expiry, secret},
    gateway, token_digest,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use subtle::ConstantTimeEq;
use url::Url;

pub(crate) type Form = BTreeMap<String, String>;
type Result<T> = std::result::Result<T, &'static str>;
pub(crate) const READ: &str = "orchestration:read";
pub(crate) const BOTH: &str = "orchestration:read orchestration:operate";
const BAD: &str = "invalid_request";
const INVALID: &str = "invalid_grant";
const BUSY: &str = "temporarily_unavailable";
const MAX_CLIENTS: usize = 64;
const MAX_PENDING: usize = 64;
const MAX_SIGNED_IN: usize = 32;
const ACCESS_SECONDS: u64 = 3600;
const REFRESH_SECONDS: u64 = 30 * 24 * 3600;

#[derive(Default)]
pub(crate) struct Grants(Mutex<State>);

#[derive(Default)]
struct State {
    clients: VecDeque<Client>,
    invitation: Option<Invitation>,
    pending: VecDeque<Pending>,
    approved: Vec<Approved>,
    active: Vec<Active>,
}

struct Client {
    id: String,
    name: String,
    callbacks: Vec<String>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum OperatorPermission {
    InteractiveWidgets,
    WorkflowAuthor,
    ContextTransfers,
    ContextMerge,
}

#[derive(Clone)]
pub(crate) enum Offer {
    Read,
    Operate,
    Extended(OperatorPermission),
    Receive(Import),
}

#[derive(Clone)]
pub(crate) struct Import {
    pub source: String,
    pub patches: bool,
}

#[derive(Clone, Copy)]
pub(crate) enum Consent {
    Read,
    Operate,
    Extended(OperatorPermission),
    Receive,
    ReceivePatches,
}

struct Invitation {
    digest: [u8; 32],
    offer: Offer,
    expiry: Expiry,
}

struct Pending {
    id: String,
    requested: Request,
    operate: bool,
    reviewed_invitation: Option<[u8; 32]>,
    state: String,
    expiry: Expiry,
}

struct Request {
    client: String,
    callback: String,
    challenge: [u8; 32],
}

pub(crate) struct Review {
    pub id: String,
    pub client: String,
    pub callback: String,
    pub offer: Offer,
}

struct Approved {
    request: Request,
    offer: Offer,
    digest: [u8; 32],
    expiry: Expiry,
}

struct Active {
    client: String,
    operate: bool,
    session: Arc<gateway::Session>,
    access: [u8; 32],
    refresh: [u8; 32],
    used: Vec<[u8; 32]>,
    access_expiry: Expiry,
    expiry: Expiry,
    // Each access token owns its sender. A refresh closes every outstanding
    // wait made with the previous token.
    revocation: (async_channel::Sender<()>, async_channel::Receiver<()>),
}

#[derive(Clone)]
pub(crate) struct Grant {
    pub operate: bool,
    pub session: Arc<gateway::Session>,
    pub revoked: async_channel::Receiver<()>,
    pub expiry: Expiry,
}

impl Grant {
    pub fn live(&self) -> bool {
        !self.revoked.is_closed() && self.expiry.live()
    }
}

fn expiry(seconds: u64) -> Result<Expiry> {
    Expiry::after(Duration::from_secs(seconds)).ok_or(BUSY)
}

fn equal(a: &[u8; 32], b: &[u8; 32]) -> bool {
    bool::from(a.ct_eq(b))
}

fn requested_scope(scope: &str) -> Result<bool> {
    let mut operate = false;
    for s in scope.split_ascii_whitespace() {
        match s {
            READ => {}
            "orchestration:operate" => operate = true,
            _ => return Err("invalid_scope"),
        }
    }
    Ok(operate)
}

fn field<'a>(params: &'a Form, name: &str) -> Result<&'a str> {
    params
        .get(name)
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .ok_or(BAD)
}

fn callback(text: &str) -> Option<String> {
    if text.len() > 2048
        || text.bytes().any(|c| !c.is_ascii_graphic() || c == b'\\')
        || !text.contains("://")
    {
        return None;
    }
    let url = Url::parse(text).ok()?;
    let https = url.scheme() == "https";
    let local = url.scheme() == "http"
        && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    if !(https || local)
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.port() == Some(0)
        || text
            .split_once("://")?
            .1
            .split(['/', '?'])
            .next()?
            .contains('@')
        || url
            .query_pairs()
            .any(|(k, _)| matches!(k.as_ref(), "code" | "state" | "error" | "iss"))
    {
        return None;
    }
    Some(text.to_owned())
}

impl State {
    fn trim(&mut self) {
        if !self.invitation.as_ref().is_some_and(|i| i.expiry.live()) {
            self.invitation = None;
        }
        self.pending.retain(|entry| entry.expiry.live());
        self.approved.retain(|entry| entry.expiry.live());
        self.active.retain(|entry| entry.expiry.live());
    }
}

impl Grants {
    fn lock(&self) -> Result<MutexGuard<'_, State>> {
        self.0.lock().map_err(|_| BUSY)
    }

    pub(crate) fn invite(&self, offer: Offer) -> Result<String> {
        let raw = secret();
        let mut state = self.lock()?;
        state.invitation = Some(Invitation {
            digest: token_digest(&raw).ok_or(BUSY)?,
            offer,
            expiry: expiry(300)?,
        });
        Ok(raw)
    }

    pub(crate) fn revoke_all(&self) -> Result<()> {
        *self.lock()? = State::default();
        Ok(())
    }

    pub(crate) fn register(&self, body: Value) -> Result<Value> {
        let urls = body["redirect_uris"]
            .as_array()
            .filter(|v| (1..=8).contains(&v.len()))
            .ok_or("invalid_redirect_uri")?;
        let callbacks = urls
            .iter()
            .map(|url| url.as_str().and_then(callback))
            .collect::<Option<Vec<_>>>()
            .ok_or("invalid_redirect_uri")?;
        if body
            .get("token_endpoint_auth_method")
            .is_some_and(|v| v != "none")
            || body
                .get("response_types")
                .is_some_and(|v| v != &json!(["code"]))
            || body.get("grant_types").is_some_and(|types| {
                types.as_array().is_none_or(|list| {
                    !list.iter().any(|v| v == "authorization_code")
                        || list
                            .iter()
                            .any(|v| v != "authorization_code" && v != "refresh_token")
                })
            })
        {
            return Err("invalid_client_metadata");
        }
        let name = body["client_name"]
            .as_str()
            .unwrap_or("Unnamed MCP client")
            .trim();
        if name.is_empty()
            || name.len() > 128
            || name.chars().any(|c| {
                c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
            })
        {
            return Err("invalid_client_metadata");
        }
        let id = uuid::Uuid::new_v4().to_string();
        let result = json!({"client_id":id,"client_name":name,"redirect_uris":callbacks,
            "grant_types":["authorization_code","refresh_token"],"response_types":["code"],"token_endpoint_auth_method":"none"});
        let mut state = self.lock()?;
        state.clients.push_front(Client {
            id,
            name: name.into(),
            callbacks,
        });
        state.clients.truncate(MAX_CLIENTS);
        Ok(result)
    }

    pub(crate) fn begin(&self, resource: &str, params: &Form) -> Result<Review> {
        if field(params, "response_type")? != "code"
            || field(params, "resource")? != resource
            || field(params, "code_challenge_method")? != "S256"
        {
            return Err(BAD);
        }
        let challenge = URL_SAFE_NO_PAD
            .decode(field(params, "code_challenge")?)
            .map_err(|_| BAD)?
            .try_into()
            .map_err(|_| BAD)?;
        let relay = field(params, "state")?;
        if relay.len() > 1024 {
            return Err(BAD);
        }
        let operate = requested_scope(params.get("scope").map_or(READ, String::as_str))?;
        let mut state = self.lock()?;
        state.trim();
        let id = field(params, "client_id")?;
        let target = field(params, "redirect_uri")?;
        let client = state
            .clients
            .iter()
            .find(|c| c.id == id && c.callbacks.iter().any(|s| s == target))
            .ok_or("invalid_client")?;
        let (offer, reviewed_invitation) = match &state.invitation {
            Some(Invitation {
                offer: offer @ (Offer::Receive(_) | Offer::Extended(_)),
                digest,
                ..
            }) if operate => (offer.clone(), Some(*digest)),
            _ if operate => (Offer::Operate, None),
            _ => (Offer::Read, None),
        };
        let review = Review {
            id: secret(),
            client: client.name.clone(),
            callback: target.into(),
            offer,
        };
        state.pending.push_front(Pending {
            id: review.id.clone(),
            operate,
            reviewed_invitation,
            state: relay.into(),
            expiry: expiry(300)?,
            requested: Request {
                client: id.into(),
                callback: target.into(),
                challenge,
            },
        });
        state.pending.truncate(MAX_PENDING);
        Ok(review)
    }

    pub(crate) fn finish(&self, id: &str, code: Option<&str>, consent: Consent) -> Result<Url> {
        let mut state = self.lock()?;
        state.trim();
        let i = state
            .pending
            .iter()
            .position(|p| p.id == id)
            .ok_or(INVALID)?;
        let pending = state.pending.remove(i).ok_or(INVALID)?;
        let request = pending.requested;
        let mut destination = Url::parse(&request.callback).map_err(|_| BAD)?;
        destination
            .query_pairs_mut()
            .append_pair("state", &pending.state);
        let Some(raw) = code else {
            destination
                .query_pairs_mut()
                .append_pair("error", "access_denied");
            return Ok(destination);
        };
        let digest = token_digest(raw.trim()).ok_or(INVALID)?;
        let invitation = state
            .invitation
            .as_ref()
            .filter(|c| equal(&c.digest, &digest))
            .ok_or(INVALID)?;
        let reviewed = pending.operate
            && pending
                .reviewed_invitation
                .is_some_and(|reviewed| equal(&reviewed, &digest));
        let offer = match (consent, &invitation.offer) {
            (Consent::Read, _) => Offer::Read,
            (Consent::Operate, Offer::Operate)
                if pending.operate && pending.reviewed_invitation.is_none() =>
            {
                Offer::Operate
            }
            (Consent::Extended(chosen), Offer::Extended(offered))
                if reviewed && chosen == *offered =>
            {
                Offer::Extended(chosen)
            }
            (Consent::Receive | Consent::ReceivePatches, Offer::Receive(import))
                if reviewed && import.patches == matches!(consent, Consent::ReceivePatches) =>
            {
                Offer::Receive(import.clone())
            }
            _ => return Err("invalid_scope"),
        };
        if state.approved.len() + state.active.len() >= MAX_SIGNED_IN {
            return Err(BUSY);
        }
        let raw = secret();
        state.approved.push(Approved {
            request,
            offer,
            digest: token_digest(&raw).ok_or(BUSY)?,
            expiry: expiry(60)?,
        });
        state.invitation = None;
        destination.query_pairs_mut().append_pair("code", &raw);
        Ok(destination)
    }

    pub(crate) fn token(&self, resource: &str, params: &Form) -> Result<Value> {
        let client = field(params, "client_id")?;
        if field(params, "resource")? != resource {
            return Err("invalid_target");
        }
        let narrow = |allowed: bool| match params.get("scope") {
            Some(scope) if requested_scope(scope)? => {
                allowed.then_some(true).ok_or("invalid_scope")
            }
            Some(_) => Ok(false),
            None => Ok(allowed),
        };
        let mut state = self.lock()?;
        state.trim();
        let (operate, session, deadline, used) = match field(params, "grant_type")? {
            "authorization_code" => {
                let digest = token_digest(field(params, "code")?).ok_or(INVALID)?;
                let i = state
                    .approved
                    .iter()
                    .position(|c| equal(&c.digest, &digest))
                    .ok_or(INVALID)?;
                let request = &state.approved[i].request;
                let verifier = field(params, "code_verifier")?;
                if !(43..=128).contains(&verifier.len())
                    || !verifier
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
                    || request.client != client
                    || request.callback != field(params, "redirect_uri")?
                    || !equal(&request.challenge, &Sha256::digest(verifier).into())
                {
                    return Err(INVALID);
                }
                let operate = narrow(!matches!(state.approved[i].offer, Offer::Read))?;
                let approved = state.approved.swap_remove(i);
                let mut session = gateway::Session::default();
                if operate {
                    match approved.offer {
                        Offer::Receive(import) => {
                            session.import_from = Some(import.source);
                            session.receive_patches = import.patches;
                        }
                        Offer::Extended(permission) => match permission {
                            OperatorPermission::InteractiveWidgets => {
                                session.interactive_widgets = true
                            }
                            OperatorPermission::WorkflowAuthor => {
                                session.workflow_author = Some(uuid::Uuid::new_v4())
                            }
                            OperatorPermission::ContextTransfers => {
                                session.context_transfers = true
                            }
                            OperatorPermission::ContextMerge => {
                                session.context_transfers = true;
                                session.context_merge = true;
                            }
                        },
                        Offer::Read | Offer::Operate => {}
                    }
                }
                (
                    operate,
                    Arc::new(session),
                    expiry(REFRESH_SECONDS)?,
                    Vec::new(),
                )
            }
            "refresh_token" => {
                let digest = token_digest(field(params, "refresh_token")?).ok_or(INVALID)?;
                let Some(i) = state
                    .active
                    .iter()
                    .position(|c| c.client == client && equal(&c.refresh, &digest))
                else {
                    // A reused credential invalidates that chain, leaving other clients signed in.
                    state.active.retain(|c| {
                        c.client != client || !c.used.iter().any(|old| equal(old, &digest))
                    });
                    return Err(INVALID);
                };
                let operate = narrow(state.active[i].operate)?;
                let mut old = state.active.swap_remove(i);
                if old.used.len() >= 2048 {
                    return Err(INVALID);
                }
                old.used.push(digest);
                if !operate
                    && (old.session.import_from.is_some()
                        || old.session.interactive_widgets
                        || old.session.context_transfers
                        || old.session.context_merge
                        || old.session.workflow_author.is_some())
                {
                    old.session = Arc::default();
                }
                (operate, old.session, old.expiry, old.used)
            }
            _ => return Err("unsupported_grant_type"),
        };
        let access = secret();
        let refresh = secret();
        let scope = if operate { BOTH } else { READ };
        state.active.push(Active {
            client: client.into(),
            operate,
            session,
            access: token_digest(&access).ok_or(BUSY)?,
            refresh: token_digest(&refresh).ok_or(BUSY)?,
            used,
            access_expiry: expiry(ACCESS_SECONDS)?,
            expiry: deadline,
            revocation: async_channel::bounded(1),
        });
        Ok(
            json!({"access_token":access,"refresh_token":refresh,"token_type":"Bearer","expires_in":ACCESS_SECONDS,"scope":scope}),
        )
    }

    pub(crate) fn authenticate(&self, raw: &str) -> Option<Grant> {
        let digest = token_digest(raw)?;
        let state = self.lock().ok()?;
        state
            .active
            .iter()
            .find(|g| g.expiry.live() && g.access_expiry.live() && equal(&g.access, &digest))
            .map(|g| Grant {
                operate: g.operate,
                session: g.session.clone(),
                revoked: g.revocation.1.clone(),
                expiry: Expiry {
                    deadline: g.expiry.deadline.min(g.access_expiry.deadline),
                    at: g.expiry.at.min(g.access_expiry.at),
                },
            })
    }
}
