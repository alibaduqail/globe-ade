//! Visuals are immutable, private attachments in the owning thread. Only an
//! explicit read loads a document. Listing reads the first line of each file.
use crate::saved_file;
use globe_core::workspace_files;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

const MAX_DOCUMENT: usize = 4 << 20;
const MAX_HEADER: u64 = 4096;
const MAX_COUNT: usize = 128;
const MAX_TOTAL: u64 = 64 << 20;
const MISSING: &str = "That visual is unavailable in this thread.";
const INVALID: &str = "Provide one self-contained HTML document up to 4 MiB.";
const STORAGE: &str = "Globe could not save the visual. Check available space and permissions.";
const BAD_PATH: &str = "Choose a regular .html file inside this thread’s checkout, without links.";

#[derive(Serialize, Deserialize)]
pub enum Action {
    List,
    Read(String),
    Delete(String),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Item {
    pub id: String,
    pub title: String,
    pub created_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
}

fn document(
    html: Option<String>,
    path: Option<PathBuf>,
    root: Option<&Path>,
) -> Result<String, String> {
    let text = match (html, path) {
        (Some(text), None) => text,
        (None, Some(path)) => {
            let root = root.ok_or(BAD_PATH)?;
            let relative = path.strip_prefix(root).map_err(|_| BAD_PATH)?;
            if !relative
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("html") || e.eq_ignore_ascii_case("htm"))
            {
                return Err(BAD_PATH.into());
            }
            let mut text = String::new();
            workspace_files::open_physical_root(root)
                .and_then(|dir| workspace_files::open_relative(&dir, relative))
                .and_then(|file| file.take(MAX_DOCUMENT as u64 + 1).read_to_string(&mut text))
                .map_err(|_| BAD_PATH)?;
            text
        }
        _ => return Err(INVALID.into()),
    };
    validate(&text)?;
    Ok(text)
}

fn validate(text: &str) -> Result<(), String> {
    if text.len() > MAX_DOCUMENT || text.trim().is_empty() || text.contains('\0') {
        return Err(INVALID.into());
    }
    Ok(())
}

fn valid_id(id: &str) -> bool {
    Uuid::try_parse(id).is_ok_and(|uuid| uuid.to_string() == id)
}

fn valid_title(title: &str) -> bool {
    !title.trim().is_empty() && title.chars().count() <= 200 && !title.chars().any(char::is_control)
}

fn load(dir: &Path, id: &str, body: bool) -> Result<Item, String> {
    if !valid_id(id) {
        return Err(MISSING.into());
    }
    let file = workspace_files::open_root(dir)
        .and_then(|dir| workspace_files::open_file(&dir, id.as_ref()))
        .map_err(|_| MISSING)?;
    let mut file = BufReader::new(file);
    let mut header = Vec::new();
    file.by_ref()
        .take(MAX_HEADER)
        .read_until(b'\n', &mut header)
        .map_err(|_| MISSING)?;
    let mut item: Item = serde_json::from_slice(&header).map_err(|_| MISSING)?;
    if !header.ends_with(b"\n") || item.id != id || !valid_title(&item.title) || item.html.is_some()
    {
        return Err(MISSING.into());
    }
    if body {
        let mut html = String::new();
        file.take(MAX_DOCUMENT as u64 + 1)
            .read_to_string(&mut html)
            .map_err(|_| MISSING)?;
        validate(&html)?;
        item.html = Some(html);
    }
    Ok(item)
}

fn entries(dir: &Path) -> Result<Vec<(String, u64)>, String> {
    let files = match dir.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Ok(m) if m.is_dir() => fs::read_dir(dir).map_err(|_| MISSING)?,
        _ => return Err(MISSING.into()),
    };
    let mut found = Vec::new();
    for file in files.take(MAX_COUNT * 4) {
        let file = file.map_err(|_| MISSING)?;
        let Ok(id) = file.file_name().into_string() else {
            continue;
        };
        if valid_id(&id)
            && let Ok(info) = file.metadata()
            && info.is_file()
        {
            found.push((id, info.len()));
        }
    }
    Ok(found)
}

fn list(dir: &Path) -> Result<Vec<Item>, String> {
    let mut items: Vec<Item> = entries(dir)?
        .into_iter()
        .filter_map(|(id, _)| load(dir, &id, false).ok())
        .collect();
    items.sort_unstable_by(|a, b| {
        b.created_ms
            .cmp(&a.created_ms)
            .then_with(|| b.id.cmp(&a.id))
    });
    Ok(items)
}

fn save(dir: &Path, title: &str, html: &str) -> Result<Item, String> {
    validate(html)?;
    if !valid_title(title) {
        return Err("Give the visual a one-line title of up to 200 characters.".into());
    }
    let files = entries(dir)?;
    let size = files
        .iter()
        .fold(0u64, |total, (_, len)| total.saturating_add(*len));
    if files.len() >= MAX_COUNT || size.saturating_add(MAX_HEADER + html.len() as u64) > MAX_TOTAL {
        return Err(
            "This thread has reached its storage limit. Remove an old visual first.".into(),
        );
    }
    let item = Item {
        id: Uuid::new_v4().to_string(),
        title: title.trim().to_owned(),
        created_ms: jiff::Timestamp::now().as_millisecond().max(0) as u64,
        html: None,
    };
    let file = saved_file::prepare(dir, |writer| {
        serde_json::to_writer(&mut *writer, &item)?;
        writer.write_all(b"\n")?;
        writer.write_all(html.as_bytes())
    })
    .map_err(|_| STORAGE)?;
    file.as_file().sync_all().map_err(|_| STORAGE)?;
    file.persist_noclobber(dir.join(&item.id))
        .map_err(|_| STORAGE)?;
    Ok(item)
}

fn run(dir: &Path, action: Action) -> Result<Vec<Item>, String> {
    match action {
        Action::Read(id) => Ok(vec![load(dir, &id, true)?]),
        Action::Delete(id) => {
            load(dir, &id, false)?;
            fs::remove_file(dir.join(id)).map_err(|_| "Could not remove that visual.")?;
            list(dir)
        }
        Action::List => list(dir),
    }
}

#[derive(Serialize, Deserialize)]
pub struct Preview {
    pub document: String,
    pub width: u16,
    pub appearance: Option<String>,
}

use super::{ThreadHandle, lock};

pub(super) fn saved(
    data: &Path,
    spaces: &[super::Space],
    id: &str,
    action: Action,
) -> Result<Vec<Item>, String> {
    if !valid_id(id) || matches!(action, Action::Delete(_)) {
        return Err(MISSING.into());
    }
    let history = crate::history::History::new(data.to_owned());
    for space in spaces {
        if history.has(&space.root, id) {
            let listing = history.list(&space.root)?;
            if let Some(record) = listing.records.iter().find(|r| r.id == id) {
                return run(
                    &history.pictures_folder(record).with_file_name("visuals"),
                    action,
                );
            }
        }
    }
    Err(MISSING.into())
}

fn changed(thread: &ThreadHandle) {
    let id = thread.id();
    thread
        .engine
        .tell_linked(|| crate::engine::link::Down::Visuals {
            thread: id.to_owned(),
        });
    thread.engine.tell_desk(crate::engine::Feed::Visuals {
        thread: id.to_owned(),
    });
}

fn folder(thread: &ThreadHandle) -> Result<PathBuf, String> {
    thread
        .read(|t| {
            let (_, path) = t.archive()?.writable_pictures_folder(t.record())?;
            Some(path.with_file_name("visuals"))
        })
        .ok_or_else(|| MISSING.into())
}

pub(super) fn manage(thread: &ThreadHandle, action: Action) -> Result<Vec<Item>, String> {
    let dir = folder(thread)?;
    let _guard = lock(&thread.engine.0.tools.visuals);
    let removing = matches!(&action, Action::Delete(_));
    let items = run(&dir, action)?;
    drop(_guard);
    if removing {
        changed(thread);
    }
    Ok(items)
}

pub(super) fn prepare(
    thread: &ThreadHandle,
    html: Option<String>,
    path: Option<PathBuf>,
) -> Result<String, String> {
    let root = if path.is_some() {
        let checkout = thread.read(|t| t.workspace()).ok_or(BAD_PATH)?;
        Some(checkout.check().map_err(|_| BAD_PATH)?.into_path())
    } else {
        None
    };
    document(html, path, root.as_deref())
}

pub(super) fn publish(
    thread: &ThreadHandle,
    key: &str,
    title: &str,
    height: u16,
    html: &str,
) -> Result<super::Reply, String> {
    if !(80..=2000).contains(&height) {
        return Err("Choose a height of 80 to 2000 pixels.".into());
    }
    let dir = folder(thread)?;
    let _guard = lock(&thread.engine.0.tools.visuals);
    if !thread.read(|t| t.permits_tools(key)) {
        return Err("This tool session is no longer active.".into());
    }
    let item = save(&dir, title, html)?;
    drop(_guard);
    changed(thread);
    Ok(super::Reply::Tool(serde_json::json!({
        "htmlRender":{"attachmentId":item.id, "title":item.title, "height":height},
        "message":"Saved in this thread’s Visuals panel."
    })))
}

#[cfg(test)]
mod tests;
