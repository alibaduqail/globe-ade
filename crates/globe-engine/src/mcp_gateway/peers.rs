//! A link belongs to the live provider gateway. The private desktop review
//! authorizes one turn, one native environment ID and one existing OAuth grant.
use super::{Grant, Result, Target, endpoint, messages, wire};
use globe_core::policy::{self, Capability};
use jiff::Timestamp;
use jsonschema::formats::{is_valid_datetime, is_valid_uuid};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
    time::Duration,
};
use ureq::{Agent, http::HeaderValue};
use uuid::Uuid;
use zeroize::Zeroizing;

const WRONG: &str = "That server did not answer as the approved native Globe environment.";
const UNAVAILABLE: &str =
    "The linked server could not complete this read. Check the connection and project sign-in.";
const SIGNED: &str =
    "Choose an enabled, signed-in Globe MCP server from this project's current session.";
const EXPIRED: &str =
    "The peer permission expired. Check sign-in in Tools and skills and request a new link.";
const MAX_LINKS: usize = 4;
pub(super) const IMPORT: &str = "t3_thread_import";
const TRANSFER: &str = "t3_thread_transfer";

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(try_from = "String")]
pub struct PeerId(String);

impl TryFrom<String> for PeerId {
    type Error = &'static str;
    fn try_from(id: String) -> std::result::Result<Self, Self::Error> {
        if id
            .strip_prefix("orbit-")
            .and_then(|text| Uuid::try_parse(text).ok())
            .is_some_and(|uuid| {
                uuid.get_version_num() == 4
                    && uuid.get_variant() == uuid::Variant::RFC4122
                    && format!("orbit-{uuid}") == id
            })
        {
            Ok(Self(id))
        } else {
            Err(WRONG)
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ReadTool {
    Environment,
    ProjectList,
    ProjectRead,
    ThreadList,
    ThreadRead,
}

impl ReadTool {
    fn name(self) -> &'static str {
        match self {
            Self::Environment => "t3_environment_read",
            Self::ProjectList => "t3_project_list",
            Self::ProjectRead => "t3_project_read",
            Self::ThreadList => "t3_thread_list",
            Self::ThreadRead => "t3_thread_read",
        }
    }

    fn check(self, args: &Value) -> Result<()> {
        let id = |s: &Value| {
            s.as_str().is_some_and(|id| {
                !id.trim().is_empty() && id.len() <= 256 && !id.chars().any(char::is_control)
            })
        };
        let bounded = |field: &str, max| {
            args.get(field)
                .is_none_or(|v| v.as_u64().is_some_and(|n| (1..=max).contains(&n)))
        };
        let ok = match self {
            Self::Environment => true,
            Self::ProjectList => bounded("limit", 100),
            Self::ProjectRead => id(&args["projectId"]),
            Self::ThreadList => {
                bounded("limit", 100)
                    && (args["allProjects"] == true && args.get("projectId").is_none()
                        || args["allProjects"] != true && id(&args["projectId"]))
            }
            Self::ThreadRead => {
                id(&args["threadId"])
                    && args.get("turn").is_none()
                    && bounded("limit", 100)
                    && bounded("runLimit", 50)
                    && bounded("maxCharsPerItem", 20_000)
                    && args.get("afterPosition").is_none_or(|pos| {
                        pos.as_i64().is_some_and(|n| n >= -1)
                            && args.get("beforePosition").is_none()
                    })
                    && match args.get("itemId") {
                        Some(item) => {
                            id(item)
                                && args.get("beforePosition").is_none()
                                && args.get("afterPosition").is_none()
                        }
                        None => args.get("textOffset").is_none(),
                    }
            }
        };
        if !ok {
            return Err("Unsupported linked read options. Choose one project or allProjects for a list, or a positive page size for a read.".into());
        }
        Ok(())
    }

    fn accepts(self, args: &Value, reply: &Value) -> bool {
        let valid = match self {
            Self::Environment => {
                reply["environmentId"] == args["environmentId"] && reply["label"].is_string()
            }
            Self::ProjectList => reply["projects"].is_array(),
            Self::ProjectRead => reply["id"] == args["projectId"],
            Self::ThreadList => reply["threads"].is_array(),
            Self::ThreadRead => {
                reply["thread"]["threadId"] == args["threadId"] && reply["items"].is_array()
            }
        };
        valid
            && reply
                .get("environmentId")
                .is_none_or(|id| id == &args["environmentId"])
            && reply.get("png").is_none()
    }
}

pub(crate) struct Peers {
    servers: BTreeMap<String, Server>,
    pub(crate) links: Mutex<Vec<Arc<Peer>>>,
}

#[derive(Clone)]
pub(crate) struct Server {
    target: Target,
    acp: bool,
}

pub(crate) struct Peer {
    server: Server,
    pub(crate) id: PeerId,
    pub(crate) turn: usize,
    pub(crate) expires: Timestamp,
}

enum Operation {
    Read(ReadTool),
    Import,
    TransferStatus,
    Fork,
    MergeBack,
}

fn transfer_uuid(id: &str) -> bool {
    Uuid::try_parse(id).is_ok_and(|uuid| !uuid.is_nil() && uuid.to_string() == id)
}

fn run_point(point: &Value, thread: &str) -> bool {
    if point.as_object().is_none_or(|fields| fields.len() != 2) || point["type"] != "run" {
        return false;
    }
    let Some(run) = point["runId"].as_str() else {
        return false;
    };
    let Some((_, number)) = run.rsplit_once(':') else {
        return false;
    };
    let (turn, revision) = match number.split_once('.') {
        Some((turn, revision)) => (turn, revision.parse().ok()),
        None => (number, None),
    };
    turn.parse()
        .is_ok_and(|turn| crate::thread::questions::run_at(thread, turn, revision) == run)
}

fn transfer_status(requested: &Value, data: &Value) -> bool {
    if data.as_object().is_none_or(|fields| fields.len() != 1) {
        return false;
    }
    let Some(rows) = data["transfers"].as_array() else {
        return false;
    };
    if rows.is_empty() {
        return true;
    }
    // Merge receipts can sort before their fork. Validate the family as a
    // whole, with exactly one parent and a fork receipt for each returning child.
    let mut parent = None;
    let mut children = BTreeSet::new();
    let mut returning = BTreeSet::new();
    let mut receipts = BTreeSet::new();
    for row in rows {
        let (Some(source), Some(target), Some(id)) = (
            row["sourceThreadId"].as_str(),
            row["targetThreadId"].as_str(),
            row["id"].as_str(),
        ) else {
            return false;
        };
        if row.as_object().is_none_or(|fields| fields.len() != 5)
            || target == source
            || !transfer_uuid(source)
            || !transfer_uuid(target)
            || !receipts.insert(id)
            || !run_point(&row["sourcePoint"], source)
        {
            return false;
        }
        let root = match row["status"].as_str() {
            Some("resolved_portable")
                if id.strip_prefix("orbit.transfer.outside.v1:") == Some(target) =>
            {
                children.insert(target);
                source
            }
            Some("pending" | "consumed" | "superseded" | "failed")
                if id
                    .strip_prefix("orbit.transfer.outside.merge.v1:")
                    .is_some_and(transfer_uuid) =>
            {
                returning.insert(source);
                target
            }
            _ => return false,
        };
        if parent.replace(root).is_some_and(|old| old != root) {
            return false;
        }
    }
    returning.is_subset(&children)
        && requested
            .as_str()
            .is_some_and(|id| Some(id) == parent || children.contains(id))
}

impl Operation {
    fn transfer(args: &Value) -> Result<Self> {
        const INVALID: &str = "Choose a linked project and thread. For a write, supply a clientRequestId and a run from that thread. Only merge_back takes a parent thread ID.";
        let thread = args["threadId"]
            .as_str()
            .filter(|id| transfer_uuid(id))
            .ok_or(INVALID)?;
        let fields = args.as_object().ok_or(INVALID)?;
        if args["action"] == "status" && fields.len() == 2 {
            return Ok(Self::TransferStatus);
        }
        if !args["clientRequestId"].as_str().is_some_and(|key| {
            !key.is_empty()
                && key.len() <= 256
                && key.trim() == key
                && !key.chars().any(char::is_control)
                && globe_core::portable::shareable_text(key)
        }) || !run_point(&args["sourcePoint"], thread)
        {
            return Err(INVALID.into());
        }
        match args["action"].as_str() {
            Some("fork") if fields.len() == 4 => Ok(Self::Fork),
            Some("merge_back")
                if fields.len() == 5
                    && args["targetThreadId"]
                        .as_str()
                        .is_some_and(|id| transfer_uuid(id) && id != thread) =>
            {
                Ok(Self::MergeBack)
            }
            _ => Err(INVALID.into()),
        }
    }

    fn accepts(&self, args: &Value, data: &Value) -> bool {
        match self {
            Self::Read(tool) => tool.accepts(args, data),
            Self::TransferStatus => transfer_status(&args["threadId"], data),
            Self::Fork | Self::MergeBack => {
                data.as_object().is_some_and(|fields| fields.len() == 2)
                    && data["sequence"].as_u64().is_some_and(|n| n > 0)
                    && data["targetThreadId"].as_str().is_some_and(transfer_uuid)
                    && data["targetThreadId"] != args["threadId"]
                    && (!matches!(self, Self::MergeBack)
                        || data["targetThreadId"] == args["targetThreadId"])
            }
            Self::Import => {
                data.as_object().is_some_and(|fields| fields.len() == 4)
                    && data["threadId"].as_str().is_some_and(is_valid_uuid)
                    && data["projectId"] == args["projectId"]
                    && data.get("runId") == Some(&Value::Null)
                    && data["created"].is_boolean()
            }
        }
    }
}

struct Connection<'a> {
    peer: &'a Peer,
    agent: Agent,
    grant: Grant,
    expires: Timestamp,
    active: &'a dyn Fn() -> Result<()>,
}

fn handoff_scope(args: &Value) -> Result<Value> {
    let source = &args["source"];
    let message = |m: &Value| {
        m.as_object().is_some_and(|fields| fields.len() == 3)
            && matches!(m["role"].as_str(), Some("user" | "assistant"))
            && m["text"].is_string()
            && m["createdAt"].as_str().is_some_and(is_valid_datetime)
    };
    let draft = args.get("continuationPrompt");
    let patch = args.get("gitPatch");
    let valid = args.as_object().is_some_and(|fields| {
        fields.len() == 4 + usize::from(draft.is_some()) + usize::from(patch.is_some())
    }) && patch.is_none_or(|v| {
        serde_json::from_value::<globe_core::portable::HandoffPatch>(v.clone())
            .ok()
            .and_then(|p| p.draft(draft.and_then(Value::as_str)))
            .as_deref()
            .is_some_and(crate::thread::Thread::valid_continuation)
    }) && draft.is_none_or(|value| {
        value
            .as_str()
            .is_some_and(crate::thread::Thread::valid_continuation)
    }) && source.as_object().is_some_and(|fields| fields.len() == 3)
        && PeerId::deserialize(&source["environmentId"]).is_ok()
        && source["threadId"].as_str().is_some_and(is_valid_uuid)
        && source["handoffId"].as_str().is_some_and(is_valid_uuid)
        && args["projectId"].as_str().is_some_and(is_valid_uuid)
        && args["title"].is_string()
        && args["messages"]
            .as_array()
            .is_some_and(|items| items.iter().all(message));
    if !valid {
        return Err("Invalid thread handoff. Review the source, destination and messages.".into());
    }
    Ok(json!({"sourceEnvironmentId":source["environmentId"],"projectId":args["projectId"]}))
}

impl Peers {
    pub(super) fn new(targets: impl Iterator<Item = Target>, acp: bool) -> Self {
        let servers = targets
            .map(|target| (target.name.clone(), Server { target, acp }))
            .collect();
        Self {
            servers,
            links: Mutex::default(),
        }
    }

    // Looking at the picker must not contact each configured server.
    pub(crate) fn destinations(&self) -> Vec<(String, String)> {
        self.servers
            .iter()
            .filter_map(|(name, server)| {
                server.grant().ok()?;
                let url = endpoint(&server.target.url).ok()?;
                (url.path() == "/mcp" && url.as_str() == server.target.url)
                    .then(|| (name.clone(), format!("{name} · {url}")))
            })
            .collect()
    }

    pub(crate) fn server(&self, name: &str) -> Result<Server> {
        self.servers.get(name).cloned().ok_or_else(|| SIGNED.into())
    }

    pub(crate) fn insert(&self, peer: Arc<Peer>) -> Result<()> {
        let mut links = self.links.lock().map_err(|_| UNAVAILABLE)?;
        links.retain(|p| p.turn == peer.turn && p.expires > Timestamp::now());
        if links.len() >= MAX_LINKS
            || links
                .iter()
                .any(|p| p.id == peer.id || p.name() == peer.name())
        {
            return Err(
                "This turn already has that peer or four active links. Check t3_environment_links."
                    .into(),
            );
        }
        links.push(peer);
        Ok(())
    }
}

impl Server {
    fn grant(&self) -> Result<(Grant, Timestamp)> {
        self.target.authorized(self.acp)?;
        let grant = self.target.load()?;
        let origin = grant.resource.strip_suffix("/mcp").ok_or(SIGNED)?;
        if grant.issuer.trim_end_matches('/') != origin
            || grant.token_endpoint != format!("{origin}/oauth/mcp/token")
        {
            return Err(SIGNED.into());
        }
        let expires = grant
            .expires_at
            .and_then(|n| Timestamp::from_second(n).ok())
            .filter(|when| *when > Timestamp::now())
            .ok_or(EXPIRED)?;
        Ok((grant, expires))
    }

    fn identify(&self) -> Result<(Agent, PeerId)> {
        policy::current().require(Capability::LinkedEnvironments)?;
        policy::current().require(Capability::Remote)?;
        self.target.authorized(self.acp)?;
        let url = endpoint(&self.target.url)?;
        if url.path() != "/mcp" || url.as_str() != self.target.url {
            return Err(SIGNED.into());
        }
        let address = url.join("/.well-known/t3/environment").map_err(|_| WRONG)?;
        let agent = wire::client(&self.target.url)?;
        let mut reply = agent
            .get(address.as_str())
            .config()
            .timeout_global(Some(Duration::from_secs(4)))
            .build()
            .call()
            .map_err(|_| UNAVAILABLE)?;
        if reply.status().as_u16() != 200 {
            return Err(WRONG.into());
        }
        let data: Value = reply
            .body_mut()
            .with_config()
            .limit(64 * 1024)
            .read_json()
            .map_err(|_| WRONG)?;
        if data["orchestrationProtocolVersion"] != 2 {
            return Err(WRONG.into());
        }
        let id = serde_json::from_value(data["environmentId"].clone()).map_err(|_| WRONG)?;
        Ok((agent, id))
    }

    pub(crate) fn prepare(self, turn: usize, expected: Option<&PeerId>) -> Result<Peer> {
        let (_, expires) = self.grant()?;
        let (_, id) = self.identify()?;
        if expected.is_some_and(|expected| *expected != id) {
            return Err(WRONG.into());
        }
        Ok(Peer {
            server: self,
            turn,
            id,
            expires,
        })
    }
}

impl Peer {
    pub(crate) fn name(&self) -> &str {
        &self.server.target.name
    }

    pub(crate) fn review(&self) -> String {
        format!(
            "MCP server  {}\nAddress  {}\nEnvironment  {}",
            self.name(),
            self.server.target.url,
            self.id.0
        )
    }

    pub(crate) fn read(
        &self,
        tool: ReadTool,
        args: Value,
        active: impl Fn() -> Result<()>,
    ) -> Result<Value> {
        tool.check(&args)?;
        self.connect(&active)?.call(Operation::Read(tool), args)
    }

    pub(crate) fn check_draft_support(
        environment: &Value,
        patch: bool,
        multiple: bool,
    ) -> Result<()> {
        if multiple && environment["handoffRepositories"] != "draft" {
            return Err("The destination cannot receive changes from multiple repositories. Nothing was sent.".into());
        }
        if patch && environment["handoffPatch"] != "draft" {
            return Err(
                "The destination needs explicit permission to receive patches. Nothing was sent."
                    .into(),
            );
        }
        if environment["handoffContinuation"] != "draft" {
            return Err(
                "The destination does not support unsent handoff drafts. Nothing was copied."
                    .into(),
            );
        }
        Ok(())
    }

    pub(crate) fn handoff(&self, args: Value, active: impl Fn() -> Result<()>) -> Result<Value> {
        let scope = handoff_scope(&args)?;
        let connection = self.connect(&active)?;
        let environment = connection.call(Operation::Read(ReadTool::Environment), json!({}))?;
        if environment["handoff"] != scope {
            return Err("The linked server has not approved handoffs from this environment to that project.".into());
        }
        let patch = args.get("gitPatch").is_some();
        if args.get("continuationPrompt").is_some() || patch {
            Self::check_draft_support(
                &environment,
                patch,
                args["gitPatch"].get("repositories").is_some(),
            )?;
        }
        // A parallel tool can renew or revoke the bearer without changing the profile.
        let (current, _) = self.server.grant()?;
        if current.access_token != connection.grant.access_token
            || current.expires_at != connection.grant.expires_at
        {
            return Err(EXPIRED.into());
        }
        connection.call(Operation::Import, args)
    }

    pub(crate) fn check_transfer(args: &Value) -> Result<()> {
        Operation::transfer(args).map(|_| ())
    }

    pub(crate) fn transfer_project(environment: &Value) -> Result<&str> {
        let scope = &environment["contextTransfers"];
        scope["projectId"]
            .as_str()
            .filter(|id| {
                transfer_uuid(id) && scope.as_object().is_some_and(|fields| fields.len() == 1)
            })
            .ok_or_else(|| {
                "The linked server needs a supervised context transfer grant for this project."
                    .into()
            })
    }

    pub(crate) fn transfer(
        &self,
        args: Value,
        project: &str,
        active: impl Fn() -> Result<()>,
    ) -> Result<Value> {
        let operation = Operation::transfer(&args)?;
        if !transfer_uuid(project) {
            return Err("Choose a project on the linked server.".into());
        }
        let connection = self.connect(&active)?;
        let environment = connection.call(Operation::Read(ReadTool::Environment), json!({}))?;
        let scope = json!({"projectId":project});
        if environment["contextTransfers"] != scope
            || (matches!(operation, Operation::MergeBack) && environment["contextMerge"] != scope)
        {
            return Err(
                "The linked server has not granted context transfers for this project.".into(),
            );
        }
        let (current, _) = self.server.grant()?;
        if current.access_token != connection.grant.access_token
            || current.expires_at != connection.grant.expires_at
        {
            return Err(EXPIRED.into());
        }
        connection.call(operation, args)
    }

    fn connect<'a>(&'a self, active: &'a dyn Fn() -> Result<()>) -> Result<Connection<'a>> {
        active()?;
        if self.expires <= Timestamp::now() {
            return Err(EXPIRED.into());
        }
        let (agent, id) = self.server.identify()?;
        if id != self.id {
            return Err(WRONG.into());
        }
        let (grant, expires) = self.server.grant()?;
        Ok(Connection {
            peer: self,
            agent,
            grant,
            expires: expires.min(self.expires),
            active,
        })
    }
}

impl Connection<'_> {
    fn check(&self) -> Result<()> {
        let server = &self.peer.server;
        server.target.authorized(server.acp)?;
        (self.active)()?;
        if self.expires <= Timestamp::now() {
            return Err(EXPIRED.into());
        }
        Ok(())
    }

    fn call(&self, operation: Operation, mut args: Value) -> Result<Value> {
        let unconfirmed;
        let (name, unavailable) = match operation {
            Operation::Read(tool) => (tool.name(), UNAVAILABLE),
            Operation::TransferStatus => (TRANSFER, UNAVAILABLE),
            Operation::MergeBack => {
                unconfirmed = format!(
                    "Globe could not confirm the merge. Check t3_thread_transfer {} before retrying with the same clientRequestId, parent and sourcePoint.",
                    json!({"environmentId":self.peer.id,"action":"status","threadId":args["threadId"]})
                );
                (TRANSFER, unconfirmed.as_str())
            }
            Operation::Fork => {
                unconfirmed = format!(
                    "Globe could not confirm whether the linked server created the fork. Check t3_thread_transfer {} before retrying. Reuse the same clientRequestId and sourcePoint to avoid another fork.",
                    json!({"environmentId":self.peer.id,"action":"status","threadId":args["threadId"]})
                );
                (TRANSFER, unconfirmed.as_str())
            }
            Operation::Import => {
                unconfirmed = format!(
                    "Globe could not confirm the handoff. Check for an existing copy with t3_thread_list {} before retrying. Changing the title, messages, continuation prompt or selected changes can create another copy.",
                    json!({"environmentId":self.peer.id,"projectId":args["projectId"]})
                );
                (IMPORT, unconfirmed.as_str())
            }
        };
        let grant = &self.grant;
        let mut auth =
            HeaderValue::from_str(&Zeroizing::new(format!("Bearer {}", grant.access_token)))
                .map_err(|_| unavailable)?;
        auth.set_sensitive(true);
        args["environmentId"] = json!(self.peer.id);
        let mut body = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":name}});
        body["params"]["arguments"] = args;
        self.check()?;
        let mut response = wire::post(&self.agent, &grant.resource, Some(Duration::from_secs(8)))
            .header("authorization", auth)
            .header("accept", "application/json, text/event-stream")
            .header("mcp-protocol-version", "2025-11-25")
            .send_json(&body)
            .map_err(|_| unavailable)?;
        if response.status().as_u16() != 200
            || response.headers().contains_key("mcp-session-id")
            || response
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.split(';').next())
                != Some("application/json")
        {
            return Err(unavailable.into());
        }
        let mut result = None;
        messages::decode(
            response.body_mut(),
            false,
            None,
            &[
                &grant.access_token,
                &grant.refresh_token,
                &grant.client_secret,
                &grant.resource,
                grant.issuer.trim_end_matches('/'),
                &grant.token_endpoint,
                &self.peer.server.target.reference,
            ],
            |frame| {
                let reply = &frame["result"];
                let data = &reply["structuredContent"];
                if frame["jsonrpc"] != "2.0"
                    || frame["id"] != 1
                    || frame.get("method").is_some()
                    || frame.get("error").is_some()
                    || reply.get("isError").is_some_and(|v| v != false)
                    || !operation.accepts(&body["params"]["arguments"], data)
                {
                    return Err(502);
                }
                result = Some(data.clone());
                Ok(())
            },
        )
        .map_err(|_| unavailable)?;
        self.check().map_err(|error| match operation {
            Operation::Read(_) | Operation::TransferStatus => error,
            Operation::Import | Operation::Fork | Operation::MergeBack => unavailable.to_owned(),
        })?;
        result.ok_or_else(|| unavailable.into())
    }
}

#[cfg(test)]
mod tests;
