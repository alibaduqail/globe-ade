use super::{Reply, ThreadHandle, devices::Owner, lock, tools};
use crate::engine::serve;
use globe_core::{policy, portable::shareable_text};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{os::unix::net::UnixStream, sync::LazyLock};

const STALE: &str = "This widget request needs the original live thread in its local project.";
pub(in crate::engine) const PLACEMENT: &str = "Saved to this project. Connect a compatible T3 Code mobile app to this project’s host. In Settings → Home Screen widgets, choose this widget by title and add it to the Home Screen. Changes appear when the app syncs. Sending edits back requires permission to supervise agents.";

#[derive(Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Id(String);

pub fn id_schema() -> Value {
    json!({"type":"string","pattern":"^home-widget:[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$",
        "description":"A widget ID from t3_widget_list in this project."})
}

impl TryFrom<String> for Id {
    type Error = &'static str;

    fn try_from(id: String) -> Result<Self, Self::Error> {
        if !id
            .strip_prefix("home-widget:")
            .is_some_and(|uuid| uuid.len() == 36 && uuid::Uuid::try_parse(uuid).is_ok())
        {
            return Err("Choose a widget ID from t3_widget_list.");
        }
        Ok(Self(id))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(try_from = "Value")]
pub struct Set(Value);

fn object(fields: Value, required: &[&str]) -> Value {
    json!({"type":"object","additionalProperties":false,"properties":fields,"required":required})
}

fn text(limit: usize) -> Value {
    json!({"type":"string","minLength":1,"maxLength":limit,"pattern":r"\S"})
}

pub(in crate::engine) fn element_schema() -> Value {
    let tone = json!({"type":"string","enum":["primary","secondary","accent","success","warning","danger"]});
    let label = text(200);
    let paragraph = object(
        json!({
            "type":{"const":"text"}, "text":label, "tone":tone,
            "style":{"type":"string","enum":["title","body","caption","metric"]}
        }),
        &["type", "text"],
    );
    let gauge = object(
        json!({
            "type":{"const":"gauge"},"label":label,"tone":tone,
            "value":{"type":"number","minimum":0,"maximum":1},"valueText":label
        }),
        &["type", "label", "value"],
    );
    let item = object(
        json!({"text":label,"detail":label,"done":{"type":"boolean"}}),
        &["text"],
    );
    let list = object(
        json!({
            "type":{"const":"list"},"items":{"type":"array","maxItems":8,"items":item},
            "toggleable":{"type":"boolean"}
        }),
        &["type", "items"],
    );
    let url = object(
        json!({
            "type":{"const":"url"},
            "url":{"type":"string","maxLength":2000,"pattern":r"^https://[^\s/@?#\\][^\s@?#\\]*$",
                "description":"HTTPS only, without credentials, query or fragment."}
        }),
        &["type", "url"],
    );
    let prompt = object(
        json!({"type":{"const":"prompt"},"text":label}),
        &["type", "text"],
    );
    let task = object(
        json!({
            "type":{"const":"runTask"},"scheduledTaskId":{"type":"string","format":"uuid",
                "description":"An existing task ID in this project. A paired operator can run a supervised task from a visible widget. Tasks creating worktrees require the desktop."}
        }),
        &["type", "scheduledTaskId"],
    );
    let button = object(
        json!({
            "type":{"const":"button"},"label":text(40),"tone":tone,
            "action":{"anyOf":[url,prompt,task]}
        }),
        &["type", "label", "action"],
    );
    let counter = object(
        json!({
            "type":{"const":"counter"},"label":label,"tone":tone,
            "value":{"type":"integer","minimum":-9007199254740991_i64,"maximum":9007199254740991_i64},
            "step":{"type":"integer","minimum":1,"maximum":9007199254740991_i64}
        }),
        &["type", "label", "value"],
    );
    let row = object(
        json!({
            "type":{"const":"row"},"items":{"type":"array","minItems":1,"maxItems":4,
                "items":{"anyOf":[paragraph,gauge,button]}}
        }),
        &["type", "items"],
    );
    json!({"anyOf":[paragraph,gauge,list,row,button,counter]})
}

pub fn set_schema() -> Value {
    object(
        json!({
            "id":id_schema(),"title":text(60),
            "elements":{"type":"array","minItems":1,"maxItems":12,"items":element_schema()}
        }),
        &["title", "elements"],
    )
}

pub enum OutsideChange {
    Set {
        input: Value,
        expected_updated_at: Option<String>,
    },
    Delete {
        id: String,
        expected_updated_at: String,
    },
}

pub(in crate::engine) fn display_element(kind: &Value) -> bool {
    matches!(kind.as_str(), Some("text" | "gauge" | "list" | "counter"))
}

pub fn display_fields() -> Value {
    let mut fields = set_schema()["properties"].take();
    fields["elements"]["items"]["anyOf"]
        .as_array_mut()
        .expect("widget element alternatives")
        .retain(|rule| display_element(&rule["properties"]["type"]["const"]));
    fields
}

pub(in crate::engine) fn shareable(value: &Value) -> bool {
    match value {
        Value::Array(items) => items.iter().all(shareable),
        Value::Object(fields) => fields.iter().all(|(key, v)| match key.as_str() {
            "id" | "scheduledTaskId" => true,
            "url" => v.as_str().is_some_and(|s| {
                shareable_text(s) && url::Url::parse(s).is_ok_and(|url| url.has_host())
            }),
            _ => shareable(v),
        }),
        Value::String(text) => shareable_text(text),
        _ => true,
    }
}

impl TryFrom<Value> for Set {
    type Error = &'static str;

    fn try_from(input: Value) -> Result<Self, Self::Error> {
        static SCHEMA: LazyLock<jsonschema::Validator> = LazyLock::new(|| {
            jsonschema::options()
                .should_validate_formats(true)
                .build(&set_schema())
                .expect("Home Screen widget schema")
        });
        if !SCHEMA.is_valid(&input) || !shareable(&input) {
            return Err("Use valid Home Screen widget content without credentials.");
        }
        Ok(Self(input))
    }
}

pub(super) enum Action {
    List,
    Set(Set),
    Delete(Id),
}

impl Action {
    pub(super) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
        peer: Option<&UnixStream>,
    ) -> Result<Reply, String> {
        let engine = &parent.engine;
        let write = !matches!(self, Self::List);
        let caller = || {
            if !peer.is_some_and(serve::there) {
                return Err(STALE.to_owned());
            }
            parent
                .read_open(|thread| {
                    let record = thread.record();
                    let owner = Owner::current(thread).ok_or(STALE)?;
                    let running = thread.agent_modes().ok_or(STALE)?;
                    if !thread.permits_tools(key)
                        || thread.stopping()
                        || owner.project != parent.slot.space
                        || record.side_chat_parent().is_some()
                        || (write
                            && (tools::is_plan(thread)
                                || thread.held()
                                || record.origin.is_some()
                                || running != (record.permissions, record.interaction)))
                    {
                        return Err(STALE.to_owned());
                    }
                    let policy = policy::current();
                    policy.check_mode(record.permissions)?;
                    policy.check_mode(running.0)?;
                    engine.catalog().check_policy(thread.active_choice())?;
                    let lists = lock(&engine.0.lists);
                    if lists.damaged.contains(&record.project)
                        || !lists
                            .spaces
                            .iter()
                            .any(|s| thread.visible_in(s) && parent.in_project(&lists, s))
                    {
                        return Err(STALE.to_owned());
                    }
                    Ok((owner, running))
                })
                .ok_or(STALE)?
        };
        let (owner, mode) = caller()?;
        let current = || caller().is_ok_and(|(now, running)| now == owner && running == mode);
        let result = match self {
            Self::List => {
                let result = engine.home_widgets(&owner.project)?;
                if !current() {
                    return Err(STALE.into());
                }
                result
            }
            Self::Set(input) => {
                let widget =
                    engine.set_home_widget_if(&owner.project, &owner.thread, input.0, current)?;
                json!({"widget":widget, "placement":PLACEMENT})
            }
            Self::Delete(id) => engine.delete_home_widget_if(&owner.project, &id.0, current)?,
        };
        Ok(Reply::Tool(result))
    }
}
