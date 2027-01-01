use super::{
    Actor, Book, Entry, Snapshot, definition::label, machine::valid_input, source::Access,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

const MAX_KEYS: usize = 256;
const MAX_BYTES: usize = 1 << 20;
const FULL: &str = "The shared store is full. Remove a key or use a smaller value.";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Shared {
    pub(super) revision: u64,
    values: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    conversations: Vec<Partition>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Partition {
    actor: Actor,
    values: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stored {
    pub key: String,
    pub value: Value,
}

impl Shared {
    pub(super) fn count(&self) -> usize {
        self.values.len()
    }

    pub(super) fn valid(&self) -> bool {
        let mut owners = std::collections::HashSet::new();
        self.conversations.len() <= MAX_KEYS
            && self
                .conversations
                .iter()
                .all(|p| p.actor.valid() && owners.insert(&p.actor) && !p.values.is_empty())
            && self
                .all()
                .flatten()
                .all(|(key, value)| label(key, 256) && valid_input(value))
            && self.fits()
    }

    fn all(&self) -> impl Iterator<Item = &BTreeMap<String, Value>> {
        std::iter::once(&self.values).chain(self.conversations.iter().map(|p| &p.values))
    }

    fn fits(&self) -> bool {
        self.all().map(BTreeMap::len).sum::<usize>() <= MAX_KEYS
            && self
                .all()
                .map(|map| serde_json::to_vec(map).map_or(MAX_BYTES + 1, |v| v.len()))
                .sum::<usize>()
                <= MAX_BYTES
    }

    fn get(&self, actor: Option<&Actor>) -> Option<&BTreeMap<String, Value>> {
        match actor {
            Some(actor) => self
                .conversations
                .iter()
                .find(|p| &p.actor == actor)
                .map(|p| &p.values),
            None => Some(&self.values),
        }
    }

    fn edit(&mut self, actor: Option<&Actor>) -> &mut BTreeMap<String, Value> {
        let Some(actor) = actor else {
            return &mut self.values;
        };
        let index = self
            .conversations
            .iter()
            .position(|p| &p.actor == actor)
            .unwrap_or_else(|| {
                self.conversations.push(Partition {
                    actor: actor.clone(),
                    values: BTreeMap::new(),
                });
                self.conversations.len() - 1
            });
        &mut self.conversations[index].values
    }

    pub(super) fn entries(&self, actor: Option<&Actor>, prefix: &str) -> Vec<Stored> {
        self.get(actor)
            .into_iter()
            .flatten()
            .filter(|(key, _)| key.starts_with(prefix))
            .map(|(key, value)| Stored {
                key: key.clone(),
                value: value.clone(),
            })
            .collect()
    }

    pub(super) fn update(
        &mut self,
        actor: Option<&Actor>,
        key: String,
        value: Option<Value>,
        expected: Option<u64>,
    ) -> Result<(), String> {
        if expected.is_some_and(|revision| revision != self.revision) {
            return Err("The shared store changed. Refresh it before saving.".into());
        }
        let revision = self.revision.checked_add(1).ok_or(FULL)?;
        if !label(&key, 256) {
            return Err("Use a single-line store key of up to 256 bytes.".into());
        }
        if let Some(value) = value {
            if !valid_input(&value) {
                return Err("Use up to 64 KiB of JSON with at most 16 levels of nesting.".into());
            }
            let previous = self.edit(actor).insert(key.clone(), value);
            if !self.fits() {
                if let Some(previous) = previous {
                    self.edit(actor).insert(key, previous);
                } else {
                    self.edit(actor).remove(&key);
                    self.conversations.retain(|p| !p.values.is_empty());
                }
                return Err(FULL.into());
            }
        } else {
            let removed = self.edit(actor).remove(&key);
            self.conversations.retain(|p| !p.values.is_empty());
            removed.ok_or("No such store key.")?;
        }
        self.revision = revision;
        Ok(())
    }

    // Check the step's result before the store changes, so a step that fails
    // leaves no write behind for its retry.
    pub(super) fn access(
        &mut self,
        run: &Entry,
        key: &str,
        access: &Access,
        check: impl FnOnce(&Value) -> Result<(), String>,
    ) -> Result<Value, String> {
        let actor = run.actor.as_ref();
        let current = self.get(actor).and_then(|map| map.get(key));
        match access {
            Access::Get { schema, absent } => {
                let value = match current {
                    Some(value) => {
                        schema.check(value, key)?;
                        value.clone()
                    }
                    None => absent.optional(run)?.unwrap_or(Value::Null),
                };
                check(&value)?;
                Ok(value)
            }
            Access::Set { schema, value } => {
                let value = value.value(run)?;
                schema.check(&value, key)?;
                check(&Value::Null)?;
                self.update(actor, key.into(), Some(value), None)?;
                Ok(Value::Null)
            }
            Access::Delete => {
                check(&Value::Null)?;
                if current.is_some() {
                    self.update(actor, key.into(), None, None)?;
                }
                Ok(Value::Null)
            }
            Access::Update {
                schema,
                next,
                absent,
            } => {
                if let Some(value) = current {
                    schema.check(value, key)?;
                }
                let existed = current.is_some();
                let next = next.updated(run, current)?;
                if let Some(value) = &next {
                    schema.check(value, key)?;
                }
                let output = match (absent, &next) {
                    (None, _) => Value::Null,
                    (Some(_), Some(value)) => value.clone(),
                    (Some(absent), None) => absent.optional(run)?.unwrap_or(Value::Null),
                };
                check(&output)?;
                if next.is_some() || existed {
                    self.update(actor, key.into(), next, None)?;
                }
                Ok(output)
            }
        }
    }

    pub(super) fn step(
        &mut self,
        run: &Entry,
        key: &str,
        from: Option<&str>,
    ) -> Result<Value, String> {
        match from {
            Some(name) => {
                let value = run.previous(name)?.clone();
                self.update(run.actor.as_ref(), key.into(), Some(value.clone()), None)?;
                Ok(value)
            }
            None => self
                .get(run.actor.as_ref())
                .and_then(|map| map.get(key))
                .cloned()
                .ok_or_else(|| format!("Set {key} in the shared store before retrying this step.")),
        }
    }
}

impl Book {
    pub(super) fn stored(&self, prefix: &str) -> Box<Snapshot> {
        let mut snapshot = self.snapshot();
        snapshot.entries = self.shared.entries(None, prefix);
        snapshot
    }
}
