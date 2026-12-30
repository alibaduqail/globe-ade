use super::{Checkout, Fault, Stop, Tracked, Value, active, json, relative};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashSet},
    path::PathBuf,
};

const LIST_LIMIT: usize = 1024;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Directory,
    File,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Search {
    cwd: String,
    query: String,
    limit: usize,
    kind: Option<Kind>,
    #[serde(default)]
    image_only: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct List {
    cwd: String,
    directory_path: Option<String>,
}

pub(super) struct Entries {
    directory: Option<PathBuf>,
    query: String,
    limit: usize,
    kind: Option<Kind>,
    image_only: bool,
}

impl Entries {
    pub(super) fn list(payload: Value) -> Result<(String, Self), Fault> {
        let List {
            cwd,
            directory_path,
        } = serde_json::from_value(payload).map_err(|_| Fault::Invalid)?;
        if directory_path
            .as_ref()
            .is_some_and(|dir| !dir.is_empty() && !relative(dir))
        {
            return Err(Fault::Invalid);
        }
        Ok((
            cwd,
            Self {
                directory: directory_path.map(PathBuf::from),
                query: String::new(),
                limit: LIST_LIMIT,
                kind: None,
                image_only: false,
            },
        ))
    }

    pub(super) fn search(payload: Value) -> Result<(String, Self), Fault> {
        let input: Search = serde_json::from_value(payload).map_err(|_| Fault::Invalid)?;
        if !(1..=200).contains(&input.limit) || input.query.encode_utf16().count() > 256 {
            return Err(Fault::Invalid);
        }
        Ok((
            input.cwd,
            Self {
                directory: None,
                query: input.query.trim().trim_start_matches("./").to_lowercase(),
                limit: input.limit,
                kind: input.kind,
                image_only: input.image_only,
            },
        ))
    }

    pub(super) fn within(&self) -> &[PathBuf] {
        match &self.directory {
            Some(dir) if !dir.as_os_str().is_empty() => std::slice::from_ref(dir),
            _ => &[],
        }
    }

    pub(super) fn collect(
        &self,
        checkout: &Checkout,
        tracked: &Tracked,
        stop: &Stop,
    ) -> Result<Value, Fault> {
        // Derive folders from readable descendants. A directory containing
        // only untracked files, links or submodules must stay invisible.
        let links: HashSet<_> = tracked.links.iter().chain(&tracked.repositories).collect();
        let mut results = BTreeSet::new();
        let mut truncated = false;
        'files: for path in &tracked.files {
            active(stop)?;
            let Some(name) = path.to_str() else { continue };
            if !relative(name) || links.contains(path) || (self.image_only && !is_image(name)) {
                continue;
            }
            let mut verified = false;
            for candidate in path.ancestors() {
                let Some(parent) = candidate.parent() else {
                    break;
                };
                let kind = if candidate == path {
                    Kind::File
                } else {
                    Kind::Directory
                };
                if self.kind.is_some_and(|filter| filter != kind)
                    || (self.image_only && kind != Kind::File)
                    || self.directory.as_deref().is_some_and(|dir| parent != dir)
                {
                    continue;
                }
                let Some(pathname) = candidate.to_str() else {
                    continue;
                };
                if results.contains(&(kind, pathname))
                    || (!self.query.is_empty() && !pathname.to_lowercase().contains(&self.query))
                {
                    continue;
                }
                if !verified {
                    if checkout.regular(path).is_err() {
                        continue 'files;
                    }
                    verified = true;
                }
                if results.len() == self.limit {
                    truncated = true;
                    break 'files;
                }
                results.insert((kind, pathname));
            }
        }
        let entries: Vec<_> = results
            .into_iter()
            .map(|(kind, path)| json!({"kind":kind,"path":path}))
            .collect();
        Ok(json!({"entries":entries,"truncated":truncated}))
    }
}

// packages/shared/src/projectFavicon.ts filters names only.
fn is_image(name: &str) -> bool {
    let Some((_, extension)) = name.rsplit_once('.') else {
        return false;
    };
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "apng"
            | "avif"
            | "bmp"
            | "gif"
            | "ico"
            | "heic"
            | "heif"
            | "jfif"
            | "jpeg"
            | "jpg"
            | "png"
            | "svg"
            | "tif"
            | "tiff"
            | "webp"
            | "icns"
    )
}
