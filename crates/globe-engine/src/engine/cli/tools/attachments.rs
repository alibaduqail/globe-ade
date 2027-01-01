//! A pending upload belongs to one live agent turn. Only the host can turn
//! its opaque ID into bytes, and only a send can move them into a thread.
use super::{Engine, Reply, Thread, ThreadHandle, independent, is_plan, lock, upload_http};
use crate::engine::{
    ImageReceipt, Inner, Pending, Rejection, SupervisedId, SupervisedImage, upload_dimensions,
};
use globe_core::session::attachments::{AnswerAttachment, Budget, MAX_BYTES, Media, valid_id};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant, SystemTime},
};
use uuid::Uuid;

const LIMIT: usize = 8;
const LIFETIME: Duration = Duration::from_secs(5 * 60);
const STALE: &str = "This upload is unavailable in the current session.";
const INVALID: &str = "Invalid attachment name, type or size.";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Prepare {
    upload: Upload,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Upload {
    #[serde(rename = "type", default = "image")]
    kind: String,
    name: String,
    mime_type: String,
    size_bytes: usize,
}

fn image() -> String {
    "image".into()
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Discard {
    attachment_id: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SendAttachments {
    thread_id: String,
    client_request_id: Option<String>,
    #[serde(default)]
    message: String,
    attachments: Vec<Reference>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Reference {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    name: String,
    mime_type: String,
    size_bytes: usize,
}

#[derive(PartialEq, Eq)]
struct Caller {
    thread: String,
    project: String,
    key: String,
    turn: usize,
}

fn live_turn(thread: &Thread, key: &str) -> Option<usize> {
    let record = thread.record();
    (thread.permits_tools(key)
        && thread.open()
        && !thread.held()
        && !thread.stopping()
        && !thread.session_lost()
        && !is_plan(thread)
        && record.session.turn_open()
        && record.origin.is_none()
        && record.board_agent().is_none()
        && thread.agent_modes() == Some((record.permissions, record.interaction))
        && globe_core::policy::current()
            .check_mode(record.permissions)
            .is_ok())
    .then(|| record.turn_count())
}

impl Caller {
    fn current(parent: &ThreadHandle, key: &str) -> Result<Self, String> {
        if !parent.engine.service_ready(&parent.slot.space) {
            return Err(STALE.into());
        }
        let turn = parent
            .read_open(|thread| live_turn(thread, key))
            .flatten()
            .ok_or(STALE)?;
        Ok(Self {
            thread: parent.id().to_owned(),
            project: parent.slot.space.clone(),
            key: key.to_owned(),
            turn,
        })
    }

    fn live(&self, engine: &Engine) -> bool {
        engine.service_ready(&self.project)
            && engine.thread(&self.thread).is_some_and(|parent| {
                parent.slot.space == self.project
                    && parent.read_open(|thread| live_turn(thread, &self.key))
                        == Some(Some(self.turn))
            })
    }
}

// Staging has finished and the target lock is held. Never block on the
// caller's lock or allow revocation between this check and enqueueing.
pub(super) fn guard<'a>(
    parent: &'a ThreadHandle,
    key: &str,
    turn: usize,
) -> Result<MutexGuard<'a, Inner>, Rejection> {
    let guard = parent.slot.inner.try_lock().map_err(|_| Rejection::Busy)?;
    validate_caller(&guard, key, turn)?;
    Ok(guard)
}

pub(super) fn validate_caller(guard: &Inner, key: &str, turn: usize) -> Result<(), Rejection> {
    if guard.closed || live_turn(&guard.thread, key) != Some(turn) {
        return Err(Rejection::NotFound);
    }
    Ok(())
}

struct Reservation {
    caller: Caller,
    receipt: ImageReceipt,
    expires: Instant,
    uploaded: Option<SupervisedImage>,
}

#[derive(Default)]
pub(super) struct Uploads(Mutex<Vec<Reservation>>);

impl Uploads {
    fn pending(&self) -> MutexGuard<'_, Vec<Reservation>> {
        let mut pending = lock(&self.0);
        let now = Instant::now();
        pending.retain(|item| item.expires > now);
        pending
    }

    fn reserve(
        &self,
        engine: &Engine,
        caller: Caller,
        receipt: ImageReceipt,
    ) -> Result<(), String> {
        let mut pending = self.pending();
        pending.retain(|item| item.caller.live(engine));
        let bytes = pending
            .iter()
            .map(|item| item.receipt.size_bytes)
            .sum::<usize>();
        if pending.len() >= LIMIT || receipt.size_bytes > MAX_BYTES - bytes {
            return Err("Send or discard pending uploads before preparing more.".into());
        }
        pending.push(Reservation {
            caller,
            receipt,
            expires: Instant::now() + LIFETIME,
            uploaded: None,
        });
        Ok(())
    }
}

impl ImageReceipt {
    pub fn into_native_upload(mut self) -> Self {
        if self.kind == "file" {
            self.mime_type = Media::File.mime().to_owned();
        }
        self
    }

    pub fn agent_upload(input: serde_json::Value) -> Result<Self, String> {
        let upload: Upload = serde_json::from_value(input).map_err(|_| INVALID)?;
        upload.receipt()
    }
}

fn check(file: &ImageReceipt, budget: &mut Budget) -> Result<(), String> {
    let mime = file.mime_type.as_str();
    let image = match file.kind.as_str() {
        "image" if matches!(mime, "image/png" | "image/jpeg") => true,
        "file"
            if (1..=100).contains(&mime.len())
                && mime.trim() == mime
                && !mime.chars().any(char::is_control) =>
        {
            false
        }
        _ => return Err(INVALID.into()),
    };
    if !AnswerAttachment::valid_name(&file.name) || !budget.add(image, file.size_bytes) {
        return Err(INVALID.into());
    }
    Ok(())
}

impl Upload {
    fn receipt(self) -> Result<ImageReceipt, String> {
        let Upload {
            kind,
            name,
            mime_type,
            size_bytes,
        } = self;
        let receipt = ImageReceipt {
            kind,
            id: Uuid::new_v4().to_string(),
            name,
            mime_type,
            size_bytes,
        };
        check(&receipt, &mut Budget::default())?;
        Ok(receipt)
    }
}

impl Prepare {
    pub(super) fn run(self, parent: &ThreadHandle, key: &str) -> Result<Reply, String> {
        let caller = Caller::current(parent, key)?;
        let receipt = self.upload.receipt()?;
        let id = receipt.id.clone();
        let size_bytes = receipt.size_bytes;
        let expires = crate::history::millis(SystemTime::now() + LIFETIME);
        let uploads = &parent.engine.0.tools.uploads;
        uploads.reserve(&parent.engine, caller, receipt.clone())?;

        let weak = Arc::downgrade(&parent.engine.0);
        let ticket = id.clone();
        let valid = move || {
            let Some(engine) = weak.upgrade().map(Engine) else {
                return false;
            };
            engine.0.tools.uploads.pending().iter().any(|item| {
                item.receipt.id == ticket && item.uploaded.is_none() && item.caller.live(&engine)
            })
        };
        let weak = Arc::downgrade(&parent.engine.0);
        let deliver = move |bytes: Vec<u8>| {
            if bytes.len() != size_bytes {
                return Err(INVALID.into());
            }
            let receipt = receipt.into_native_upload();
            let (width, height) =
                upload_dimensions(&receipt.name, &receipt.mime_type, &bytes).ok_or(INVALID)?;
            let data = bytes.into();
            let engine = Engine(weak.upgrade().ok_or(STALE)?);
            let mut pending = engine.0.tools.uploads.pending();
            let item = pending
                .iter_mut()
                .find(|item| {
                    item.receipt.id == receipt.id
                        && item.uploaded.is_none()
                        && item.caller.live(&engine)
                })
                .ok_or(STALE)?;
            item.uploaded = Some(SupervisedImage {
                receipt,
                width,
                height,
                data,
            });
            Ok(())
        };
        let url = upload_http::listen(size_bytes, valid, deliver).inspect_err(|_| {
            uploads.pending().retain(|item| item.receipt.id != id);
        })?;
        let relative = url::Url::parse(&url).map_err(|_| STALE)?;
        Ok(Reply::Tool(json!({"attachmentId":id, "expiresAt":expires,
            "relativeUrl":relative.path(), "uploadUrl":url})))
    }
}

impl Discard {
    pub(super) fn run(self, parent: &ThreadHandle, key: &str) -> Result<Reply, String> {
        let _sending = lock(&parent.slot.starting_child);
        let caller = Caller::current(parent, key)?;
        let mut pending = parent.engine.0.tools.uploads.pending();
        let index = pending
            .iter()
            .position(|item| item.receipt.id == self.attachment_id && item.caller == caller)
            .ok_or(STALE)?;
        pending.swap_remove(index);
        Ok(Reply::Tool(json!({})))
    }
}

impl SendAttachments {
    pub(super) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
        change: &str,
    ) -> Result<Reply, String> {
        Caller::current(parent, key)?;
        if !self.message.is_empty() {
            independent::prompt(&self.message)?;
        }
        if self.message.encode_utf16().count() > 120_000 {
            return Err("Use at most 120,000 characters per message.".into());
        }
        if !(1..=LIMIT).contains(&self.attachments.len()) {
            return Err("Choose 1 to 8 pending attachments.".into());
        }
        let mut budget = Budget::default();
        let mut requested = Vec::with_capacity(self.attachments.len());
        for file in self.attachments {
            if !valid_id(&file.id) || requested.iter().any(|r: &ImageReceipt| r.id == file.id) {
                return Err(STALE.into());
            }
            let receipt = ImageReceipt {
                kind: file.kind,
                id: file.id,
                name: file.name,
                mime_type: file.mime_type,
                size_bytes: file.size_bytes,
            };
            check(&receipt, &mut budget)?;
            requested.push(receipt);
        }
        let mut receipt = independent::receipt(
            parent,
            self.client_request_id.as_deref().unwrap_or(change),
            false,
            &(&self.thread_id, &self.message, &requested),
        )?;
        receipt.command = receipt
            .command
            .replacen("orbit.send.", "orbit.send.attachments.", 1);
        receipt.message = Some(format!("{}.message", receipt.command));
        receipt.images = requested
            .iter()
            .cloned()
            .map(ImageReceipt::into_native_upload)
            .collect();
        independent::FollowUp::attached(self.thread_id, self.message)
            .deliver(parent, key, receipt, &requested)
    }
}

// The caller holds starting_child through the engine's synchronous claim.
// A racing retry therefore sees either the uploads or the registered outcome.
pub(super) fn submit(
    parent: &ThreadHandle,
    key: &str,
    receipt: &SupervisedId,
    requested: &[ImageReceipt],
    send: impl FnOnce(Vec<SupervisedImage>, Option<usize>) -> (Pending, bool),
) -> Result<(Pending, bool), String> {
    if requested.is_empty() {
        return Ok(send(Vec::new(), None));
    }
    let caller = Caller::current(parent, key)?;
    if let Some(prior) = parent.engine.supervised_outcome(receipt) {
        return Ok((prior, false));
    }
    let uploads = &parent.engine.0.tools.uploads;
    let pending = uploads.pending();
    let mut images = Vec::with_capacity(requested.len());
    for file in requested {
        let uploaded = pending
            .iter()
            .find(|item| item.caller == caller && &item.receipt == file)
            .and_then(|item| item.uploaded.as_ref())
            .ok_or(STALE)?;
        images.push(uploaded.clone());
    }
    drop(pending);
    let (pending, fresh) = send(images, Some(caller.turn));
    if fresh {
        uploads
            .pending()
            .retain(|item| !requested.contains(&item.receipt));
    }
    Ok((pending, fresh))
}
