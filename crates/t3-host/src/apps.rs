//! A paired client chooses a project server, then a specific interactive tool.
//! The item ID refers only to that tool, on that thread and credential.
use crate::{Fault, Shared, projection};
use globe_core::git::Stop;
use globe_engine::{
    engine::{Space, ThreadHandle},
    mcp_gateway::apps::{Connection, Error, Server, Tool, servers},
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use uuid::Uuid;

const LIFETIME: Duration = Duration::from_secs(15 * 60);
const MAX_TOOLS: usize = 32;
const MAX_OPEN: usize = 4;

#[derive(Clone, Copy)]
pub(crate) enum Method {
    Servers,
    Tools,
    Call,
    Info,
    Read,
}

#[derive(Default)]
pub(crate) struct Session(Mutex<Catalog>);

#[derive(Default)]
struct Catalog {
    selections: VecDeque<(String, Vec<Server>)>,
    tools: VecDeque<Arc<Entry>>,
    pages: VecDeque<(Uuid, Arc<str>)>,
}

struct Entry {
    id: Uuid,
    thread: String,
    expires: Instant,
    server: Server,
    connection: Arc<Mutex<Connection>>,
    tool: Tool,
    called: std::sync::atomic::AtomicBool,
}

impl Catalog {
    fn remove_expired(&mut self) {
        let now = Instant::now();
        self.tools.retain(|entry| entry.expires > now);
        self.pages
            .retain(|(id, _)| self.tools.iter().any(|app| app.id == *id));
    }

    fn lookup(&self, id: Uuid) -> Result<Arc<Entry>, Fault> {
        self.tools
            .iter()
            .find(|entry| entry.id == id)
            .cloned()
            .ok_or(Fault::Stale)
    }
}

fn fault(error: Error) -> Fault {
    match error {
        Error::Denied => Fault::Denied,
        Error::Invalid => Fault::Invalid,
        Error::Unavailable => Fault::Unavailable,
        Error::Stale => Fault::Stale,
        Error::Uncertain => Fault::Unknown,
    }
}

struct Target {
    space: Space,
    handle: ThreadHandle,
    profile: PathBuf,
}

impl Target {
    fn new(shared: &Shared, thread: &str) -> Result<Self, Fault> {
        let space = shared.space().ok_or(Fault::Missing)?;
        let handle = shared.engine.thread(thread).ok_or(Fault::Missing)?;
        projection::shell(&handle, &space).ok_or(Fault::Missing)?;
        let profile = shared
            .engine
            .archive()
            .ok_or(Fault::Unavailable)?
            .root()
            .to_owned();
        Ok(Self {
            space,
            handle,
            profile,
        })
    }

    fn active(&self, current: &Shared, stop: &Stop) -> bool {
        !stop.stopped()
            && current.space().as_ref() == Some(&self.space)
            && projection::shell(&self.handle, &self.space).is_some()
            && current.engine.thread(self.handle.id()).is_some()
    }

    fn permits(&self, current: &Shared, server: &Server, stop: &Stop) -> bool {
        self.active(current, stop) && allowed(&self.profile, &current.project, server)
    }
}

fn allowed(root: &Path, project: &str, server: &Server) -> bool {
    servers(root, project).is_ok_and(|list| list.contains(server))
}

fn string<'a>(value: &'a Value, key: &str) -> Result<&'a str, Fault> {
    value[key]
        .as_str()
        .filter(|text| {
            !text.is_empty() && text.len() <= 1024 && !text.chars().any(char::is_control)
        })
        .ok_or(Fault::Invalid)
}

fn session(shared: &Shared) -> Result<Arc<Session>, Fault> {
    if !shared.access.operate || !shared.access.mcp_apps || shared.guest {
        return Err(Fault::Denied);
    }
    shared.apps.clone().ok_or(Fault::Denied)
}

pub(crate) async fn execute(
    shared: &Shared,
    method: Method,
    payload: Value,
) -> Result<Value, Fault> {
    let state = session(shared)?;
    let count = match method {
        Method::Servers => 2,
        Method::Call => 4,
        _ => 3,
    };
    if payload.as_object().is_none_or(|map| map.len() != count) {
        return Err(Fault::Invalid);
    }
    let thread = string(&payload, "threadId")?;
    let target = Target::new(shared, thread)?;
    let scope = shared.clone();
    let data = shared
        .reads
        .perform(move |stop| state.process(&target, &scope, method, payload, stop))
        .await?;
    Ok(data)
}

impl Session {
    fn catalog(&self) -> Result<std::sync::MutexGuard<'_, Catalog>, Fault> {
        let mut guard = self.0.lock().map_err(|_| Fault::Unavailable)?;
        guard.remove_expired();
        Ok(guard)
    }

    fn process(
        &self,
        target: &Target,
        shared: &Shared,
        method: Method,
        mut payload: Value,
        stop: &Stop,
    ) -> Result<Value, Fault> {
        use std::sync::atomic::Ordering;
        let thread = target.handle.id();
        if !target.active(shared, stop) {
            return Err(Fault::Stale);
        }
        if matches!(method, Method::Servers | Method::Tools)
            && payload["projectId"] != shared.project
        {
            return Err(Fault::Denied);
        }
        match method {
            Method::Servers => {
                let mut list = servers(&target.profile, &shared.project).map_err(fault)?;
                list.truncate(100);
                let names: Vec<_> = list
                    .iter()
                    .map(|server| json!({"name":server.name,"origin":server.origin}))
                    .collect();
                let mut catalog = self.catalog()?;
                catalog.selections.retain(|(id, _)| id != thread);
                catalog.selections.push_front((thread.to_owned(), list));
                catalog.selections.truncate(8);
                return Ok(json!({"servers":names}));
            }
            Method::Tools => {
                let name = string(&payload, "server")?;
                let server = self
                    .catalog()?
                    .selections
                    .iter()
                    .find(|(id, _)| id == thread)
                    .and_then(|(_, list)| list.iter().find(|s| s.name == name))
                    .cloned()
                    .ok_or(Fault::Stale)?;
                let current = || target.permits(shared, &server, stop);
                let (client, tools) =
                    Connection::discover(server.clone(), current).map_err(fault)?;
                if !current() {
                    return Err(Fault::Stale);
                }
                let connection = Arc::new(Mutex::new(client));
                let mut catalog = self.catalog()?;
                let mut apps = Vec::new();
                for tool in tools {
                    let id = Uuid::new_v4();
                    apps.push(
                        json!({"itemId":id.to_string(),"name":tool.name,"title":tool.title,
                        "uri":tool.uri,"inputSchema":tool.schema,"readOnly":tool.read_only}),
                    );
                    catalog.tools.push_front(Arc::new(Entry {
                        id,
                        thread: thread.to_owned(),
                        expires: Instant::now() + LIFETIME,
                        server: server.clone(),
                        connection: connection.clone(),
                        tool,
                        called: false.into(),
                    }));
                }
                catalog.tools.truncate(MAX_TOOLS);
                return Ok(json!({"apps":apps}));
            }
            _ => {}
        }
        let id = Uuid::try_parse(string(&payload, "itemId")?).map_err(|_| Fault::Invalid)?;
        let entry = self.catalog()?.lookup(id)?;
        if entry.thread != thread {
            return Err(Fault::Denied);
        }
        let active = || {
            entry.expires > Instant::now()
                && target.permits(shared, &entry.server, stop)
                && self.catalog().is_ok_and(|book| book.lookup(id).is_ok())
        };
        if !active() {
            return Err(Fault::Stale);
        }
        let tool = &entry.tool;
        if matches!(method, Method::Read) {
            if payload["uri"] != tool.uri || !entry.called.load(Ordering::Acquire) {
                return Err(Fault::Denied);
            }
            let mut connection = entry.connection.try_lock().map_err(|_| Fault::Busy)?;
            let html = connection.document(tool, active).map_err(fault)?;
            if !active() {
                return Err(Fault::Stale);
            }
            let mut catalog = self.catalog()?;
            catalog.pages.retain(|(item, _)| *item != id);
            catalog.pages.push_front((id, Arc::from(html.as_str())));
            catalog.pages.truncate(MAX_OPEN);
            return Ok(
                json!({"contents":[{"uri":tool.uri,"mimeType":"text/html;profile=mcp-app","text":html}]}),
            );
        }
        if payload["name"] != tool.name {
            return Err(Fault::Denied);
        }
        if matches!(method, Method::Info) {
            return Ok(
                json!({"callable":true,"readOnly":tool.read_only,"title":tool.title,
                "tool":{"name":tool.name,"inputSchema":tool.schema,"_meta":{"ui":{"resourceUri":tool.uri}}}}),
            );
        }
        let mut connection = entry.connection.try_lock().map_err(|_| Fault::Busy)?;
        let result = connection
            .call(tool, payload["arguments"].take(), active)
            .map_err(fault)?;
        if !active() {
            return Err(Fault::Unknown);
        }
        if result["isError"] != true {
            entry.called.store(true, Ordering::Release);
        }
        Ok(result)
    }
}

pub(crate) async fn frame(shared: Shared, id: Uuid) -> Result<String, Fault> {
    let state = session(&shared)?;
    let (entry, html) = {
        let book = state.catalog()?;
        let entry = book.lookup(id)?;
        let (_, html) = book
            .pages
            .iter()
            .find(|(item, _)| *item == id)
            .ok_or(Fault::Missing)?;
        (entry, html.clone())
    };
    let target = Target::new(&shared, &entry.thread)?;
    let reads = shared.reads.clone();
    reads
        .perform(move |stop| {
            if target.permits(&shared, &entry.server, stop) && entry.expires > Instant::now() {
                Ok(html.to_string())
            } else {
                Err(Fault::Stale)
            }
        })
        .await
}
