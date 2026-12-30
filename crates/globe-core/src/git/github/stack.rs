use super::{Stage, merge, stage};
use serde_json::Value;
use std::collections::BTreeSet;

pub(super) const MAX_LAYERS: usize = 30;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Layer {
    id: String,
    pub number: u64,
    pub title: String,
    pub branch: String,
    pub head: String,
    pub base: String,
    pub base_oid: String,
    pub stage: Stage,
    pub ready: bool,
    pub(super) blocked: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Stack {
    id: String,
    pub number: u64,
    pub base: String,
    pub layers: Vec<Layer>,
    pub position: usize,
}

pub(super) fn revision(value: &Value) -> Option<String> {
    let sha = value.as_str()?;
    (matches!(sha.len(), 40 | 64) && sha.bytes().all(|c| c.is_ascii_hexdigit()))
        .then(|| sha.to_owned())
}

impl Stack {
    pub fn read(pr: &Value, repo: &str) -> Option<Self> {
        let stack = &pr["stack"];
        let entries = &stack["entries"];
        let rows = entries["nodes"].as_array()?;
        if entries["pageInfo"]["hasNextPage"] != false
            || stack["size"] != rows.len()
            || !(1..=MAX_LAYERS).contains(&rows.len())
        {
            return None;
        }
        let mut ids = BTreeSet::new();
        let mut numbers = BTreeSet::new();
        let mut layers = Vec::new();
        let mut position = None;
        for (index, entry) in rows.iter().enumerate() {
            let item = &entry["pullRequest"];
            let number = item["number"]
                .as_u64()
                .filter(|n| (1..=i32::MAX as u64).contains(n))?;
            let id = item["id"].as_str()?;
            if entry["position"] != index + 1
                || !item["repository"]["nameWithOwner"]
                    .as_str()?
                    .eq_ignore_ascii_case(repo)
                || !ids.insert(id)
                || !numbers.insert(number)
            {
                return None;
            }
            if number == pr["number"] {
                if [
                    "id",
                    "headRefName",
                    "headRefOid",
                    "baseRefName",
                    "baseRefOid",
                    "state",
                    "isDraft",
                ]
                .iter()
                .any(|key| item[*key] != pr[*key])
                {
                    return None;
                }
                position = Some(index + 1);
            }
            layers.push(Layer {
                number,
                id: id.to_owned(),
                title: item["title"].as_str()?.into(),
                branch: item["headRefName"].as_str()?.into(),
                head: revision(&item["headRefOid"])?,
                base: item["baseRefName"].as_str()?.into(),
                base_oid: revision(&item["baseRefOid"])?,
                stage: stage(item).ok()?,
                ready: merge::ready(item),
                blocked: item["mergeable"] == "CONFLICTING"
                    || item["mergeStateStatus"] == "DIRTY"
                    || item["isInMergeQueue"] != false
                    || item["isMergeQueueEnabled"] != false
                    || !item["autoMergeRequest"].is_null(),
            });
        }
        Some(Self {
            id: stack["id"].as_str()?.into(),
            number: stack["number"].as_u64().filter(|n| *n > 0)?,
            base: stack["baseRefName"].as_str()?.into(),
            layers,
            position: position?,
        })
    }

    pub fn affected(&self) -> impl Iterator<Item = &Layer> {
        self.layers
            .iter()
            .take(self.position)
            .filter(|layer| layer.stage != Stage::Merged)
    }
}
