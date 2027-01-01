use super::super::{
    DesktopAction, Reply, ThreadHandle, desktop, devices::Owner, lock, mcp_servers::Action,
    transfer::LinkedWrite,
};
use super::update;
use crate::mcp_gateway::{Peer, PeerId, Peers, ReadTool};
use globe_core::policy::{self, Capability};
use jiff::Timestamp;
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};
use serde_json::{Value, json};
use std::{os::unix::net::UnixStream, sync::Arc, time::Duration};

pub mod balance;
mod handoff;
pub use handoff::Handoff;

#[cfg(test)]
mod tests;

const STALE: &str =
    "Peer access requires the original live, full-access desktop turn outside plan mode.";
const MISSING: &str = "No approved peer in this turn. Use t3_environment_link with the signed-in project MCP server name.";
const CHANGED: &str = "The peer link changed. Check t3_environment_links.";

#[derive(Serialize)]
#[serde(untagged)]
pub enum Routed<T, P = T> {
    Local(T),
    Peer {
        #[serde(rename = "environmentId")]
        id: PeerId,
        #[serde(flatten)]
        input: P,
    },
}

// Select the destination once. A malformed peer input must never be
// retried as a local call, even if a local argument type becomes more permissive.
impl<'de, T: Deserialize<'de>, P: Deserialize<'de>> Deserialize<'de> for Routed<T, P> {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        let mut args = serde_json::Map::<String, Value>::deserialize(de)?;
        let target = args.remove("environmentId");
        let input = Value::Object(args);
        match target {
            Some(id) if id != "local" => Ok(Self::Peer {
                id: PeerId::deserialize(id).map_err(D::Error::custom)?,
                input: P::deserialize(input).map_err(D::Error::custom)?,
            }),
            _ => T::deserialize(input)
                .map(Self::Local)
                .map_err(D::Error::custom),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThreadList {
    project_id: Option<String>,
    all_projects: Option<bool>,
    cursor: Option<usize>,
    limit: Option<usize>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(try_from = "String")]
enum Access {
    #[default]
    #[serde(rename = "read-only")]
    ReadOnly,
}

impl TryFrom<String> for Access {
    type Error = &'static str;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        (value == "read-only")
            .then_some(Self::ReadOnly)
            .ok_or("Only read-only peer access is supported.")
    }
}

fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(de: D) -> Result<Option<T>, D::Error> {
    T::deserialize(de).map(Some)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Link {
    hint: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    environment_id: Option<PeerId>,
    #[serde(default)]
    requested_access: Access,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Unlink {
    environment_id: PeerId,
}

struct Request<'a> {
    parent: &'a ThreadHandle,
    key: &'a str,
    socket: &'a UnixStream,
    owner: Owner,
}

impl<'a> Request<'a> {
    fn start(
        parent: &'a ThreadHandle,
        key: &'a str,
        socket: Option<&'a UnixStream>,
    ) -> Result<Self, String> {
        let socket = socket.ok_or(STALE)?;
        let policy = policy::current();
        policy.require(Capability::LinkedEnvironments)?;
        policy.require(Capability::Remote)?;
        policy.require(Capability::McpGateway)?;
        let owner = parent
            .read_open(|thread| update::caller(parent, thread, key, socket))
            .ok_or(STALE)?
            .map_err(|_| STALE)?;
        Ok(Self {
            parent,
            key,
            socket,
            owner,
        })
    }

    fn current<T>(&self, f: impl FnOnce(&Peers) -> Result<T, String>) -> Result<T, String> {
        self.parent
            .read_open(|thread| {
                if update::caller(self.parent, thread, self.key, self.socket).as_ref()
                    != Ok(&self.owner)
                {
                    return Err(STALE.into());
                }
                f(thread.peer_access().ok_or(MISSING)?)
            })
            .ok_or(STALE)?
    }

    fn links(&self) -> Result<Vec<Arc<Peer>>, String> {
        self.current(|peers| {
            Ok(lock(&peers.links)
                .iter()
                .filter(|p| p.turn == self.owner.turn)
                .cloned()
                .collect())
        })
    }

    fn live(&self, peer: &Arc<Peer>) -> Result<(), String> {
        self.current(|peers| {
            if lock(&peers.links).iter().any(|p| Arc::ptr_eq(p, peer)) {
                Ok(())
            } else {
                Err(CHANGED.into())
            }
        })
    }

    fn link(&self, name: &str, expected: Option<&PeerId>) -> Result<Option<Arc<Peer>>, String> {
        let server = self.current(|peers| peers.server(name))?;
        let peer = Arc::new(server.prepare(self.owner.turn, expected)?);
        if !self.review(&peer, true)? {
            return Ok(None);
        }
        peer.read(ReadTool::Environment, json!({}), || {
            self.current(|_| Ok(()))
        })?;
        self.current(|peers| peers.insert(peer.clone()))?;
        Ok(Some(peer))
    }

    fn review(&self, peer: &Peer, link: bool) -> Result<bool, String> {
        let title = if link {
            "Allow read-only access for this turn?"
        } else {
            "Remove read-only access for this turn?"
        };
        let scope = if link {
            "The agent can read this server's environment, shared project and visible conversations until this turn ends or the current access token expires. This permission allows no changes on that server."
        } else {
            "Remove this agent's peer link. The project's separate MCP sign-in and its other tools stay connected."
        };
        let action = Action {
            project: self.owner.project.clone(),
            title: title.into(),
            details: format!("{}\n\n{scope}", peer.review()),
        };
        self.current(|_| Ok(()))?;
        let answer = desktop::private(
            self.parent,
            self.key,
            Some(self.socket),
            DesktopAction::PeerLink(action),
            Duration::from_secs(300),
        )?;
        self.current(|_| Ok(()))?;
        Ok(matches!(answer, Reply::Tool(Value::Bool(true))))
    }
}

impl Link {
    pub(in crate::engine::cli::tools) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
        socket: Option<&UnixStream>,
    ) -> Result<Reply, String> {
        let request = Request::start(parent, key, socket)?;
        let existing = request
            .links()?
            .into_iter()
            .find(|p| p.name() == self.hint && p.expires > Timestamp::now());
        let peer = if let Some(peer) = existing {
            if self.environment_id.is_some_and(|id| id != peer.id) {
                return Err(CHANGED.into());
            }
            peer.read(ReadTool::Environment, json!({}), || request.live(&peer))?;
            peer
        } else {
            let Some(peer) = request.link(&self.hint, self.environment_id.as_ref())? else {
                return Ok(Reply::Tool(json!({"status":"declined"})));
            };
            peer
        };
        Ok(Reply::Tool(
            json!({"status":"linked","environmentId":peer.id,"label":peer.name(),"access":"read-only"}),
        ))
    }
}

impl Unlink {
    pub(in crate::engine::cli::tools) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
        socket: Option<&UnixStream>,
    ) -> Result<Reply, String> {
        let request = Request::start(parent, key, socket)?;
        let peer = request
            .links()?
            .into_iter()
            .find(|p| p.id == self.environment_id);
        let removed = if let Some(peer) = peer {
            if !request.review(&peer, false)? {
                return Err("The user declined to remove this peer link.".into());
            }
            request.current(|peers| {
                let mut links = lock(&peers.links);
                let index = links
                    .iter()
                    .position(|p| Arc::ptr_eq(p, &peer))
                    .ok_or(CHANGED)?;
                links.remove(index);
                Ok(())
            })?;
            true
        } else {
            false
        };
        Ok(Reply::Tool(
            json!({"environmentId":self.environment_id,"removed":removed,"endedThere":false}),
        ))
    }
}

pub(super) fn has_links(parent: &ThreadHandle) -> bool {
    parent.read(|thread| {
        let Some(peers) = thread.peer_access() else {
            return false;
        };
        let Some(owner) = Owner::current(thread) else {
            return false;
        };
        lock(&peers.links).iter().any(|p| p.turn == owner.turn)
    })
}

pub(super) fn list(
    parent: &ThreadHandle,
    key: &str,
    socket: &UnixStream,
) -> Result<Vec<Value>, String> {
    if !has_links(parent) {
        return Ok(Vec::new());
    }
    let request = Request::start(parent, key, Some(socket))?;
    let mut rows = Vec::new();
    for peer in request.links()? {
        let (status, error) = if peer.expires <= Timestamp::now() {
            (
                "expired",
                Some("Request a new link after checking sign-in."),
            )
        } else if peer
            .read(ReadTool::Environment, json!({}), || request.live(&peer))
            .is_ok()
        {
            ("reachable", None)
        } else {
            (
                "unreachable",
                Some("Check the peer identity, connection and MCP sign-in."),
            )
        };
        request.live(&peer)?;
        rows.push(json!({"environmentId":peer.id,"label":peer.name(),"status":status,"access":"read-only","expiresAt":peer.expires.to_string(),"lastError":error}));
    }
    Ok(rows)
}

impl<T, P: Serialize> Routed<T, P> {
    pub(in crate::engine::cli::tools) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
        socket: Option<&UnixStream>,
        tool: ReadTool,
        local: fn(T, &ThreadHandle, &str) -> Result<Reply, String>,
    ) -> Result<Reply, String> {
        match self {
            Self::Local(input) => local(input, parent, key),
            Self::Peer { id, input } => {
                let request = Request::start(parent, key, socket)?;
                let peer = request
                    .links()?
                    .into_iter()
                    .find(|p| p.id == id)
                    .ok_or(MISSING)?;
                let mut args = json!(input);
                args.as_object_mut()
                    .ok_or(MISSING)?
                    .retain(|_, value| !value.is_null());
                peer.read(tool, args, || request.live(&peer))
                    .map(Reply::Tool)
            }
        }
    }
}

pub(in crate::engine::cli::tools) fn transfer(
    parent: &ThreadHandle,
    key: &str,
    socket: Option<&UnixStream>,
    environment: String,
    thread: String,
    write: Option<LinkedWrite>,
) -> Result<Reply, String> {
    let id = PeerId::try_from(environment)?;
    let args = if let Some(LinkedWrite {
        run,
        client,
        parent,
    }) = &write
    {
        let mut args = json!({"action":"fork","threadId":thread,"sourcePoint":{"type":"run","runId":run},"clientRequestId":client});
        if let Some(id) = parent {
            args["action"] = json!("merge_back");
            args["targetThreadId"] = json!(id);
        }
        args
    } else {
        json!({"action":"status","threadId":thread})
    };
    Peer::check_transfer(&args)?;
    let request = Request::start(parent, key, socket)?;
    let peer = request
        .links()?
        .into_iter()
        .find(|p| p.id == id)
        .ok_or(MISSING)?;
    let active = || request.live(&peer);
    let target = peer.read(ReadTool::Environment, json!({}), active)?;
    let project = Peer::transfer_project(&target)?;
    if let Some(LinkedWrite {
        run,
        client,
        parent: destination,
    }) = write
    {
        let (title, effect) = if let Some(id) = destination {
            if target["contextMerge"] != json!({"projectId":project}) {
                return Err("The linked server needs a separate permission to merge context back into this project.".into());
            }
            (
                "Return replies to the linked parent?",
                format!(
                    "Original parent  {id}\n\nInclude new text from this fork through the selected reply in the parent's next message."
                ),
            )
        } else {
            ("Fork a conversation on the linked server?", "\nCreate one conversation on that server with completed text through this reply. The agent can follow up under the same operator grant.".to_string())
        };
        let action = Action {
            project: request.owner.project.clone(),
            title: title.into(),
            details: format!(
                "{}\nProject  {project}\nSource thread  {thread}\nThrough run  {run}\nRetry ID  {client}\n{effect} No files move and no turn starts.",
                peer.review()
            ),
        };
        active()?;
        let answer = desktop::private(
            parent,
            key,
            Some(request.socket),
            DesktopAction::PeerLink(action),
            Duration::from_secs(300),
        )?;
        active()?;
        if !matches!(answer, Reply::Tool(Value::Bool(true))) {
            return Ok(Reply::Tool(json!({"status":"declined"})));
        }
    }
    let mut result = peer.transfer(args, project, active)?;
    result["environmentId"] = json!(peer.id);
    Ok(Reply::Tool(result))
}
