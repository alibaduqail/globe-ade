//! The listener owns these files until a matching launch or dispatch claims
//! the complete batch. Only receipts cross back to a client.
pub(crate) mod agent;
#[cfg(test)]
mod tests;

use crate::{Fault, Shared, operations, projection};
use base64::prelude::{BASE64_STANDARD, Engine as _};
use globe_core::{
    git::Stop,
    session::attachments::{
        AnswerAttachment, AnswerFile, MAX_BYTES as CAPACITY, MAX_FILES,
        MAX_IMAGE_BYTES as MAX_BYTES, MAX_IMAGES, Media,
    },
};
use globe_engine::engine::{ImageReceipt, Space, SupervisedImage};
use serde::{
    Deserialize, Deserializer,
    de::{Error as _, SeqAccess, Visitor},
};
use serde_json::{Value, json, value::RawValue};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fmt,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};
use uuid::{Uuid, Variant};

const MAX_PENDING: usize = 64;
const LIFETIME: Duration = Duration::from_secs(5 * 60);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Request {
    thread_id: String,
    message_id: String,
    request_id: Option<String>,
    #[serde(deserialize_with = "attachments")]
    attachments: Vec<Upload>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Upload {
    #[serde(rename = "type")]
    kind: String,
    name: String,
    mime_type: String,
    size_bytes: usize,
    data_url: String,
    question_id: Option<String>,
}

// Keep the smaller raw image budget even when the upload also
// contains a large file. Only that explicit file type can use the larger limit.
fn attachments<'de, D: Deserializer<'de>>(input: D) -> Result<Vec<Upload>, D::Error> {
    struct Images;
    impl<'de> Visitor<'de> for Images {
        type Value = Vec<Upload>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("an image list")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut images = Vec::new();
            let mut remaining = CAPACITY;
            let mut image_count = 0;
            while let Some(raw) = seq.next_element::<&RawValue>()? {
                let item = raw.get();
                #[derive(Deserialize)]
                struct Kind<'a> {
                    #[serde(rename = "type")]
                    kind: &'a str,
                }
                if images.len() == MAX_FILES
                    || item.len() > remaining.div_ceil(3) * 4 + 4096
                    || !item.starts_with('{')
                    || (item.len() > MAX_BYTES.div_ceil(3) * 4 + 4096
                        && !serde_json::from_str::<Kind>(item)
                            .is_ok_and(|kind| kind.kind == "file"))
                {
                    return Err(A::Error::custom("invalid image list"));
                }
                let image: Upload =
                    serde_json::from_str(item).map_err(|_| A::Error::custom("invalid image"))?;
                image_count += usize::from(image.kind == "image");
                if image_count > MAX_IMAGES || !image.valid() || image.size_bytes > remaining {
                    return Err(A::Error::custom("invalid image"));
                }
                remaining -= image.size_bytes;
                images.push(image);
            }
            if images.is_empty() {
                return Err(A::Error::custom("empty image list"));
            }
            Ok(images)
        }
    }
    input.deserialize_seq(Images)
}

pub(crate) fn parse(bytes: &[u8]) -> Result<Request, Fault> {
    if bytes.len() > CAPACITY.div_ceil(3) * 4 + 64 * 1024
        || !bytes.trim_ascii_start().starts_with(b"{")
    {
        return Err(Fault::Invalid);
    }
    let request: Request = serde_json::from_slice(bytes).map_err(|_| Fault::Invalid)?;
    operations::check_message_id(&request.message_id)?;
    if operations::reserved(&request.message_id)
        || request
            .request_id
            .as_deref()
            .is_some_and(|id| id.is_empty() || id.len() > 256)
        || request
            .attachments
            .iter()
            .any(|file| match &request.request_id {
                None => file.question_id.is_some(),
                Some(_) => file.index().is_none(),
            })
    {
        return Err(Fault::Invalid);
    }
    let id = &request.thread_id;
    if id.is_empty() || id.len() > 256 || id.trim() != id || id.chars().any(char::is_control) {
        return Err(Fault::Invalid);
    }
    Ok(request)
}

fn launch_target(shared: &Shared, space: &Space, thread: &str) -> Result<bool, Fault> {
    if let Some(handle) = shared.engine.thread(thread) {
        projection::shell(&handle, space).ok_or(Fault::Missing)?;
        return Ok(false);
    }
    // The client needs a correlation ID before the host creates a real thread.
    let id = Uuid::parse_str(thread).map_err(|_| Fault::Invalid)?;
    if id.get_variant() != Variant::RFC4122 || id.get_version_num() != 4 || id.to_string() != thread
    {
        return Err(Fault::Invalid);
    }
    Ok(true)
}

pub(crate) async fn persist(shared: &Shared, payload: Request) -> Result<Value, Fault> {
    if !shared.access.operate {
        return Err(Fault::Denied);
    }
    let space = shared.space().ok_or(Fault::Denied)?;
    let Request {
        thread_id,
        message_id,
        request_id,
        attachments,
    } = payload;
    let question = request_id.map(|request| Binding {
        request,
        indices: attachments.iter().filter_map(Upload::index).collect(),
    });
    let check = || match &question {
        Some(binding) => {
            operations::upload_target(
                &shared.engine,
                &space,
                &thread_id,
                &binding.request,
                &binding.indices,
            )?;
            Ok(false)
        }
        None => launch_target(shared, &space, &thread_id),
    };
    let launch = check()?;
    let mut batch = shared
        .reads
        .perform(move |stop| decode(attachments, stop))
        .await?;
    if shared.space().as_ref() != Some(&space) || check()? != launch {
        return Err(Fault::Stale);
    }
    batch.question = question;
    shared
        .uploads
        .register(thread_id, message_id, launch, batch)
}

impl Upload {
    fn index(&self) -> Option<usize> {
        let id = self.question_id.as_deref()?;
        id.parse::<usize>().ok().filter(|i| i.to_string() == id)
    }

    fn valid(&self) -> bool {
        let limit = match (self.kind.as_str(), self.mime_type.as_str()) {
            ("image", "image/png" | "image/jpeg") => MAX_BYTES,
            ("file", "application/octet-stream") => CAPACITY,
            _ => return false,
        };
        AnswerAttachment::valid_name(&self.name)
            && (1..=limit).contains(&self.size_bytes)
            && self.data_url.len()
                == "data:;base64,".len() + self.mime_type.len() + self.size_bytes.div_ceil(3) * 4
    }

    fn decode(self, stop: &Stop) -> Result<Decoded, Fault> {
        let prefix = format!("data:{};base64,", self.mime_type);
        let encoded = self.data_url.strip_prefix(&prefix).ok_or(Fault::Invalid)?;
        // STANDARD requires canonical padding and zero unused bits.
        let data = BASE64_STANDARD
            .decode(encoded)
            .map_err(|_| Fault::Invalid)?;
        if data.len() != self.size_bytes {
            return Err(Fault::Invalid);
        }
        if stop.stopped() {
            return Err(Fault::Unavailable);
        }
        let (width, height) =
            globe_engine::engine::upload_dimensions(&self.name, &self.mime_type, &data)
                .ok_or(Fault::Invalid)?;
        Ok(Decoded {
            receipt: ImageReceipt {
                kind: self.kind,
                id: Uuid::new_v4().to_string(),
                name: self.name,
                mime_type: self.mime_type,
                size_bytes: self.size_bytes,
            },
            width,
            height,
            data: data.into(),
        })
    }
}

#[derive(PartialEq, Eq)]
struct Binding {
    request: String,
    indices: Vec<usize>,
}

struct Decoded {
    receipt: ImageReceipt,
    width: u32,
    height: u32,
    data: Arc<[u8]>,
}

struct Batch {
    fingerprint: [u8; 32],
    images: Vec<Decoded>,
    question: Option<Binding>,
}

fn decode(uploads: Vec<Upload>, stop: &Stop) -> Result<Batch, Fault> {
    let mut hash = Sha256::new();
    let mut images = Vec::with_capacity(uploads.len());
    for image in uploads {
        if stop.stopped() {
            return Err(Fault::Unavailable);
        }
        // Names and canonical data URLs cannot contain NUL. The URL binds
        // both the MIME and the byte count. Keep big comparisons off the peer.
        hash.update(image.name.as_bytes());
        hash.update([0]);
        hash.update(image.data_url.as_bytes());
        hash.update([0]);
        images.push(image.decode(stop)?);
    }
    if stop.stopped() {
        return Err(Fault::Unavailable);
    }
    Ok(Batch {
        fingerprint: hash.finalize().into(),
        images,
        question: None,
    })
}

impl Batch {
    fn response(&self) -> Value {
        let receipts: Vec<_> = self.images.iter().map(|image| &image.receipt).collect();
        json!({ "attachments": receipts })
    }
}

struct Pending {
    owner: Uuid,
    thread: String,
    message: String,
    launch: bool,
    expires: Instant,
    batch: Batch,
}

#[derive(Default)]
struct Entries {
    batches: Vec<Pending>,
    agents: Vec<agent::Reservation>,
}

impl Entries {
    fn check_capacity(&self, additional: usize) -> Result<(), Fault> {
        let bytes = self
            .batches
            .iter()
            .flat_map(|p| &p.batch.images)
            .map(|i| i.data.len())
            .chain(self.agents.iter().map(|r| r.receipt.size_bytes))
            .sum::<usize>();
        if self.batches.len() + self.agents.len() >= MAX_PENDING || additional > CAPACITY - bytes {
            return Err(Fault::Busy);
        }
        Ok(())
    }
}

pub(crate) struct Store {
    entries: Arc<Mutex<Entries>>,
    owner: Uuid,
    delivery: Mutex<()>,
}

impl Default for Store {
    fn default() -> Self {
        Self {
            entries: Default::default(),
            owner: Uuid::new_v4(),
            delivery: Mutex::new(()),
        }
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        self.pending().batches.retain(|p| p.owner != self.owner);
    }
}

impl Store {
    pub(crate) fn fork(&self) -> Self {
        Self {
            entries: self.entries.clone(),
            owner: Uuid::new_v4(),
            delivery: Mutex::new(()),
        }
    }

    pub(crate) fn delivery(&self) -> MutexGuard<'_, ()> {
        self.delivery.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn pending(&self) -> MutexGuard<'_, Entries> {
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        entries.batches.retain(|entry| entry.expires > now);
        entries.agents.retain(agent::Reservation::live);
        entries
    }

    fn register(
        &self,
        thread: String,
        message: String,
        launch: bool,
        batch: Batch,
    ) -> Result<Value, Fault> {
        let mut entries = self.pending();
        if let Some(prior) = entries
            .batches
            .iter()
            .find(|p| p.owner == self.owner && p.thread == thread && p.message == message)
        {
            if prior.launch != launch
                || prior.batch.question != batch.question
                || prior.batch.fingerprint != batch.fingerprint
            {
                return Err(Fault::Stale);
            }
            return Ok(prior.batch.response());
        }
        if batch.question.is_some() {
            // A second explicit submission supersedes this peer's abandoned
            // upload. Receipts from the old command cannot be reused.
            entries.batches.retain(|p| {
                p.owner != self.owner || p.thread != thread || p.batch.question.is_none()
            });
        }
        entries.check_capacity(batch.images.iter().map(|i| i.data.len()).sum())?;
        let response = batch.response();
        entries.batches.push(Pending {
            owner: self.owner,
            thread,
            message,
            launch,
            expires: Instant::now() + LIFETIME,
            batch,
        });
        Ok(response)
    }

    pub(crate) fn take(
        &self,
        thread: &str,
        message: &str,
        references: &[Value],
        launch: bool,
    ) -> Result<Vec<SupervisedImage>, Fault> {
        let mut entries = self.pending();
        let (index, pending) = entries
            .batches
            .iter()
            .enumerate()
            .find(|(_, p)| {
                p.owner == self.owner
                    && p.thread == thread
                    && p.message == message
                    && p.batch.question.is_none()
            })
            .ok_or(Fault::Missing)?;
        let images = &pending.batch.images;
        if pending.launch != launch
            || images.len() != references.len()
            || images
                .iter()
                .zip(references)
                .any(|(image, reference)| *reference != json!(image.receipt))
        {
            return Err(Fault::Invalid);
        }
        Ok(entries
            .batches
            .swap_remove(index)
            .batch
            .images
            .into_iter()
            .map(|image| SupervisedImage {
                receipt: image.receipt,
                width: image.width,
                height: image.height,
                data: image.data,
            })
            .collect())
    }

    pub(crate) fn take_answer(
        &self,
        thread: &str,
        command: &str,
        request: &str,
        references: &BTreeMap<String, Vec<Value>>,
    ) -> Result<Vec<AnswerFile>, Fault> {
        let batch = {
            let mut entries = self.pending();
            let index = entries
                .batches
                .iter()
                .position(|p| {
                    p.owner == self.owner
                        && p.thread == thread
                        && p.message == command
                        && !p.launch
                        && p.batch.question.is_some()
                })
                .ok_or(Fault::Missing)?;
            entries.batches.swap_remove(index).batch
        };
        let binding = batch.question.ok_or(Fault::Invalid)?;
        if binding.request != request || binding.indices.len() != batch.images.len() {
            return Err(Fault::Invalid);
        }
        let mut expected = BTreeMap::<String, Vec<Value>>::new();
        let mut files = Vec::with_capacity(binding.indices.len());
        for (question, upload) in binding.indices.into_iter().zip(batch.images) {
            let receipt = upload.receipt;
            expected
                .entry(question.to_string())
                .or_default()
                .push(json!(receipt));
            let media = match (receipt.kind.as_str(), receipt.mime_type.as_str()) {
                ("image", "image/png") => Media::Png,
                ("image", "image/jpeg") => Media::Jpeg,
                ("file", "application/octet-stream") => Media::File,
                _ => return Err(Fault::Invalid),
            };
            files.push(AnswerFile {
                info: AnswerAttachment {
                    question,
                    id: receipt.id,
                    name: receipt.name,
                    media,
                    size_bytes: receipt.size_bytes,
                },
                data: upload.data,
            });
        }
        if &expected != references || !AnswerFile::valid(&files) {
            return Err(Fault::Invalid);
        }
        Ok(files)
    }
}
