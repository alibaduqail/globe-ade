//! Resolve absolute paths against published checkouts before any filesystem I/O.
//! Missing, out-of-scope and unsupported entries share the same null result.
use super::{
    Checkout, Engine, Fault, Request, Space, Stop, Tracked, active, projection, read, relative,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
};

const MAX_ROOTS: usize = 4;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    paths: Vec<String>,
}

pub(super) fn batch(
    engine: &Engine,
    space: &Space,
    payload: Value,
    stop: &Stop,
) -> Result<Value, Fault> {
    let Batch { paths } = serde_json::from_value(payload).map_err(|_| Fault::Invalid)?;
    if !(1..=64).contains(&paths.len()) {
        return Err(Fault::Invalid);
    }
    let mut roots = vec![space.root.clone()];
    for handle in engine.project_threads(space) {
        active(stop)?;
        if let Some(Some(target)) = handle.read_open(|thread| {
            if projection::visible(thread, space) {
                thread.target()
            } else {
                None
            }
        }) {
            roots.push(target.root.join(target.tree.subdir));
        }
    }
    roots.sort_by_key(|path| std::cmp::Reverse(path.as_os_str().len()));
    roots.dedup();
    let mut groups: BTreeMap<&str, Vec<(usize, PathBuf)>> = BTreeMap::new();
    let mut entries = vec![Value::Null; paths.len()];
    for (index, path) in paths.iter().enumerate() {
        if !path.starts_with('/') || path.encode_utf16().count() > 4096 {
            continue;
        }
        for root in &roots {
            let Some(cwd) = root.to_str() else { continue };
            let name = if path == cwd {
                ""
            } else if let Some(name) = path
                .strip_prefix(cwd)
                .and_then(|rest| rest.strip_prefix('/'))
                .filter(|name| relative(name))
            {
                name
            } else {
                continue;
            };
            if groups.len() < MAX_ROOTS || groups.contains_key(cwd) {
                groups.entry(cwd).or_default().push((index, name.into()));
            }
            break;
        }
    }
    for (cwd, items) in groups {
        active(stop)?;
        let (indices, names): (Vec<_>, Vec<_>) = items.into_iter().unzip();
        if let Ok(Value::Array(values)) =
            read(engine, space, cwd, Request::Metadata(names), None, stop)
        {
            for (index, value) in indices.into_iter().zip(values) {
                entries[index] = value;
            }
        }
    }
    active(stop)?;
    Ok(json!({"entries":entries}))
}

pub(super) fn collect(
    checkout: &Checkout,
    tracked: &Tracked,
    paths: &[PathBuf],
    stop: &Stop,
) -> Result<Value, Fault> {
    let mut wanted: HashMap<&Path, Vec<usize>> = HashMap::new();
    let mut results = vec![Value::Null; paths.len()];
    for (index, path) in paths.iter().enumerate() {
        if path.as_os_str().is_empty() {
            results[index] = json!({"kind":"directory"});
        } else {
            wanted.entry(path).or_default().push(index);
        }
    }
    let links: HashSet<_> = tracked.links.iter().chain(&tracked.repositories).collect();
    for file in &tracked.files {
        active(stop)?;
        if wanted.is_empty() {
            break;
        }
        if links.contains(file) || !file.to_str().is_some_and(relative) {
            continue;
        }
        for path in file.ancestors() {
            if !wanted.contains_key(path) {
                continue;
            }
            let Ok((_, stat)) = checkout.regular(file) else {
                break;
            };
            let entry = if path == file {
                json!({"kind":"file","byteLength":stat.len()})
            } else {
                json!({"kind":"directory"})
            };
            if let Some(indices) = wanted.remove(path) {
                for index in indices {
                    results[index] = entry.clone();
                }
            }
        }
    }
    Ok(Value::Array(results))
}
