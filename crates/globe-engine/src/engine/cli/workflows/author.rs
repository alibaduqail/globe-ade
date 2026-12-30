use super::{
    Book, Definition, Engine, Entry, SOURCE_LIMIT, StartScope, Step, agent, definition, lock,
};
use crate::engine::{Rejection, Space};
use globe_core::{git::Stop, portable::shareable_text};
use jiff::Timestamp;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, sync::Mutex};
use uuid::Uuid;

const INVALID: Rejection = Rejection::Invalid("Invalid workflow draft request.");
const MAX_DRAFTS: usize = 16;
const MAX_RECEIPTS: usize = 128;
const MAX_RESULT: usize = 4096;

#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ProjectAuthor {
    Define {
        source: String,
        client_request_id: String,
    },
    Get {
        workflow: String,
        version: u32,
    },
    Delete {
        workflow: String,
        version: u32,
    },
    StartDraft {
        workflow: String,
        version: u32,
        client_request_id: String,
    },
}

// The gateway owns one collection per grant. Never put these definitions or
// their runs in Book, where desktop and thread lookups resolve by name.
#[derive(Default)]
pub struct ProjectDrafts(Mutex<Option<Catalog>>);

struct Catalog {
    project: String,
    writer: Uuid,
    definitions: HashMap<(String, u32), Option<Definition>>,
    receipts: HashMap<String, (Request, Value)>,
}

#[derive(PartialEq, Eq)]
enum Request {
    Define([u8; 32]),
    Start(String, u32),
}

impl Catalog {
    fn once(
        &mut self,
        id: String,
        request: Request,
        apply: impl FnOnce(&mut Self) -> Result<Value, Rejection>,
    ) -> Result<Value, Rejection> {
        if !definition::label(&id, 256) {
            return Err(INVALID);
        }
        if let Some((original, reply)) = self.receipts.get(&id) {
            return if *original == request {
                Ok(reply.clone())
            } else {
                Err(INVALID)
            };
        }
        if self.receipts.len() >= MAX_RECEIPTS {
            return Err(Rejection::Invalid(
                "This grant has reached its workflow request limit.",
            ));
        }
        let reply = apply(self)?;
        self.receipts.insert(id, (request, reply.clone()));
        Ok(reply)
    }

    fn get(&self, workflow: String, version: u32) -> Result<&Definition, Rejection> {
        self.definitions
            .get(&(workflow, version))
            .and_then(Option::as_ref)
            .ok_or(Rejection::NotFound)
    }
}

fn metadata(def: &Definition) -> Value {
    json!({"definition":{"name":def.name,"version":def.version,"steps":def.step_count()}})
}

fn parse(source: &str, project: &str) -> Result<Definition, Rejection> {
    let def = Definition::parse(source).map_err(|_| INVALID)?;
    if !def.allows_project_start()
        || !def.steps.iter().all(|step| {
            matches!(
                step,
                Step::Value { .. } | Step::Control { .. } | Step::Stop { .. }
            )
        })
        || !shareable_text(&def.name)
        || def
            .program
            .as_ref()
            .is_some_and(|p| p.check_input(&agent::empty_input(), Some(project)).is_err())
    {
        return Err(INVALID);
    }
    Ok(def)
}

fn start(project: &str, def: &Definition) -> Result<Value, Rejection> {
    // Give the evaluator no desktop definitions, receipts or shared data.
    let entry = Entry::new(
        &Book::empty(),
        def,
        StartScope::Project(Some(project.to_owned())),
        None,
        None,
        agent::empty_input(),
        Timestamp::now(),
    )
    .map_err(|_| INVALID)?;
    let run = entry.summary(true);
    if !run.status.ended() {
        return Err(INVALID);
    }
    let result = run.result.filter(|value| {
        let text = value.to_string();
        text.len() <= MAX_RESULT && shareable_text(&text)
    });
    Ok(
        json!({"run":{"runId":run.run_id,"workflow":run.workflow,"version":run.version,
        "status":run.status,"result":result}}),
    )
}

impl Engine {
    pub fn author_project_workflow(
        &self,
        space: &Space,
        writer: Uuid,
        drafts: &ProjectDrafts,
        action: ProjectAuthor,
        stop: &Stop,
    ) -> Result<Value, Rejection> {
        let project = space.id();
        let store = self.workflow_store().map_err(|_| Rejection::NotFound)?;
        let workflows_enabled = || {
            let registry = lock(store);
            if registry.closed
                || registry
                    .hook_project
                    .as_ref()
                    .is_some_and(|id| id != &project)
                || !self.current_workflow_project(space, &project, stop)
            {
                return Err(Rejection::NotFound);
            }
            Ok(registry.book.enabled)
        };
        let mut session = lock(&drafts.0);
        let enabled = workflows_enabled()?;
        if writer.is_nil() {
            return Err(Rejection::NotFound);
        }
        let catalog = session.get_or_insert_with(|| Catalog {
            project: project.clone(),
            writer,
            definitions: HashMap::new(),
            receipts: HashMap::new(),
        });
        if catalog.project != project || catalog.writer != writer {
            return Err(Rejection::NotFound);
        }
        match action {
            ProjectAuthor::Define {
                source,
                client_request_id,
            } => {
                if source.len() > SOURCE_LIMIT {
                    return Err(INVALID);
                }
                catalog.once(
                    client_request_id,
                    Request::Define(Sha256::digest(source.as_bytes()).into()),
                    |catalog| {
                        let def = parse(&source, &project)?;
                        let key = (def.name.clone(), def.version);
                        if catalog.definitions.contains_key(&key)
                            || catalog.definitions.values().flatten().count() >= MAX_DRAFTS
                        {
                            return Err(INVALID);
                        }
                        let reply = metadata(&def);
                        workflows_enabled()?;
                        catalog.definitions.insert(key, Some(def));
                        Ok(reply)
                    },
                )
            }
            ProjectAuthor::Get { workflow, version } => {
                Ok(metadata(catalog.get(workflow, version)?))
            }
            ProjectAuthor::Delete { workflow, version } => {
                // Retain the version so an old deletion can never remove a replacement.
                let draft = catalog
                    .definitions
                    .get_mut(&(workflow, version))
                    .ok_or(Rejection::NotFound)?;
                *draft = None;
                Ok(json!({"deleted":true}))
            }
            ProjectAuthor::StartDraft {
                workflow,
                version,
                client_request_id,
            } => catalog.once(
                client_request_id,
                Request::Start(workflow.clone(), version),
                |catalog| {
                    if !enabled {
                        return Err(INVALID);
                    }
                    let run = start(&project, catalog.get(workflow, version)?)?;
                    if !workflows_enabled()? {
                        return Err(INVALID);
                    }
                    Ok(run)
                },
            ),
        }
    }
}
