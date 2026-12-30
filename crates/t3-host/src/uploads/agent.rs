//! The one-use URL authorizes just the byte transfer. The original OAuth
//! grant and supervised destination must still be live at every step.
use super::{LIFETIME, Store};
use crate::{Fault, Shared, auth, connection::Uploading, outside::Grant, token_digest};
use async_channel::{Receiver, Sender};
use globe_engine::engine::{ImageReceipt, Space, SupervisedImage};
use serde_json::{Value, json};
use std::{sync::Arc, time::Instant};
use subtle::ConstantTimeEq;

pub(crate) const PATH: &str = "/api/attachments/upload/";
pub(crate) const LIMIT: usize = 8;

pub(super) struct Reservation {
    grant: Grant,
    space: Space,
    thread: String,
    expires: auth::Expiry,
    pub(super) receipt: ImageReceipt,
    state: State,
}

enum State {
    Waiting {
        digest: [u8; 32],
        cancellation: (Sender<()>, Receiver<()>),
    },
    Uploaded(SupervisedImage),
}

impl Reservation {
    pub(super) fn live(&self) -> bool {
        self.expires.live() && self.grant.live()
    }

    fn owned(&self, grant: &Grant, space: &Space) -> bool {
        Arc::ptr_eq(&self.grant.session, &grant.session) && self.space == *space
    }

    fn watch(&self, token: &[u8; 32]) -> Option<&Receiver<()>> {
        match &self.state {
            State::Waiting {
                digest,
                cancellation,
            } if bool::from(digest.ct_eq(token)) => Some(&cancellation.1),
            _ => None,
        }
    }
}

impl Grant {
    pub(crate) fn allows_attachments(&self) -> bool {
        self.operate && self.session.import_from.is_none() && self.live()
    }

    pub(crate) fn permits_target(&self, shared: &Shared, space: &Space, thread: &str) -> bool {
        self.allows_attachments()
            && shared.access.operate
            && !shared.guest
            && shared.space().as_ref() == Some(space)
            && shared.engine.thread(thread).is_some_and(|handle| {
                handle.permits_outside_changes(space, self.session.draft_owner())
            })
    }
}

impl Shared {
    pub(crate) fn attachment_grant(&self) -> Option<&Grant> {
        self.grant.as_ref().filter(|grant| {
            self.access.operate
                && !self.guest
                && grant.allows_attachments()
                && Arc::ptr_eq(&self.gateway, &grant.session)
                && self.engine.can_operate_project(&self.project)
        })
    }

    pub(crate) fn prepare_upload(
        &self,
        space: &Space,
        thread: &str,
        input: Value,
    ) -> Result<Value, Fault> {
        let grant = self.attachment_grant().ok_or(Fault::Denied)?;
        if !grant.permits_target(self, space, thread) {
            return Err(Fault::Denied);
        }
        let receipt = ImageReceipt::agent_upload(input).map_err(|_| Fault::Invalid)?;
        let ticket = auth::secret();
        let relative = format!("{PATH}{ticket}");
        let expires = auth::Expiry::after(LIFETIME).ok_or(Fault::Unavailable)?;
        let response = json!({
            "attachmentId":receipt.id, "relativeUrl":relative,
            "uploadUrl":format!("{}{relative}",self.mcp_origin()),
            "expiresAt":expires.at.min(grant.expiry.at).as_millisecond()
        });
        let mut entries = self.uploads.pending();
        if entries.agents.len() >= LIMIT {
            return Err(Fault::Busy);
        }
        entries.check_capacity(receipt.size_bytes)?;
        entries.agents.push(Reservation {
            grant: grant.clone(),
            space: space.clone(),
            thread: thread.to_owned(),
            receipt,
            expires,
            state: State::Waiting {
                digest: token_digest(&ticket).ok_or(Fault::Unavailable)?,
                cancellation: async_channel::bounded(1),
            },
        });
        Ok(response)
    }

    pub(crate) fn discard_upload(&self, space: &Space, id: &str) -> Result<Value, Fault> {
        let grant = self.attachment_grant().ok_or(Fault::Denied)?;
        let mut entries = self.uploads.pending();
        let index = entries
            .agents
            .iter()
            .position(|r| r.owned(grant, space) && r.receipt.id == id)
            .ok_or(Fault::Missing)?;
        if !grant.permits_target(self, space, &entries.agents[index].thread) {
            return Err(Fault::Denied);
        }
        entries.agents.swap_remove(index);
        Ok(json!({}))
    }

    pub(crate) fn upload_ticket(&self, token: &str, size: usize) -> Option<Ticket> {
        let digest = token_digest(token)?;
        let entries = self.uploads.pending();
        let (entry, discarded) = entries
            .agents
            .iter()
            .find_map(|r| Some((r, r.watch(&digest)?)))?;
        (entry.receipt.size_bytes == size
            && entry
                .grant
                .permits_target(self, &entry.space, &entry.thread))
        .then(|| Ticket {
            digest,
            discarded: discarded.clone(),
            revoked: entry.grant.revoked.clone(),
            deadline: entry.expires.deadline.min(entry.grant.expiry.deadline),
            receipt: entry.receipt.clone().into_native_upload(),
        })
    }
}

pub(crate) struct Ticket {
    digest: [u8; 32],
    pub(crate) discarded: Receiver<()>,
    pub(crate) revoked: Receiver<()>,
    pub(crate) deadline: Instant,
    receipt: ImageReceipt,
}

impl Ticket {
    pub(crate) async fn upload(
        self,
        shared: &Shared,
        bytes: Vec<u8>,
        permit: Uploading,
    ) -> Result<(), Fault> {
        let receipt = self.receipt;
        let (image, _permit) = shared
            .reads
            .perform(move |stop| {
                let (width, height) = globe_engine::engine::upload_dimensions(
                    &receipt.name,
                    &receipt.mime_type,
                    &bytes,
                )
                .ok_or(Fault::Invalid)?;
                if stop.stopped() {
                    return Err(Fault::Unavailable);
                }
                Ok((
                    SupervisedImage {
                        receipt,
                        width,
                        height,
                        data: bytes.into(),
                    },
                    permit,
                ))
            })
            .await?;
        let mut entries = shared.uploads.pending();
        let entry = entries
            .agents
            .iter_mut()
            .find(|r| r.watch(&self.digest).is_some())
            .ok_or(Fault::Missing)?;
        if !entry
            .grant
            .permits_target(shared, &entry.space, &entry.thread)
        {
            return Err(Fault::Denied);
        }
        entry.state = State::Uploaded(image);
        Ok(())
    }
}

impl Store {
    pub(crate) fn take_agent(
        &self,
        grant: &Grant,
        space: &Space,
        thread: &str,
        refs: &[Value],
    ) -> Result<Vec<SupervisedImage>, Fault> {
        if !grant.allows_attachments() || !(1..=LIMIT).contains(&refs.len()) {
            return Err(Fault::Denied);
        }
        let mut entries = self.pending();
        let mut images = Vec::with_capacity(refs.len());
        for reference in refs {
            let entry = entries
                .agents
                .iter()
                .find(|r| {
                    r.owned(grant, space) && r.thread == thread && json!(r.receipt) == *reference
                })
                .ok_or(Fault::Missing)?;
            let State::Uploaded(image) = &entry.state else {
                return Err(Fault::Missing);
            };
            if images
                .iter()
                .any(|i: &SupervisedImage| i.receipt.id == image.receipt.id)
            {
                return Err(Fault::Invalid);
            }
            images.push(image.clone());
        }
        entries
            .agents
            .retain(|r| !images.iter().any(|i| i.receipt.id == r.receipt.id));
        Ok(images)
    }
}
