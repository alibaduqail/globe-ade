//! Only the description of a request crosses the desktop link.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::Path,
    time::{Duration, Instant},
};
use uuid::Uuid;
use zeroize::Zeroizing;

mod files;
pub use files::cleanup;
#[cfg(test)]
mod tests;

pub const MAX_SECRET_BYTES: usize = 64 * 1024;
const LIFETIME: Duration = Duration::from_secs(600);

pub struct Secret(Zeroizing<Vec<u8>>);

impl Secret {
    pub fn new(bytes: Vec<u8>) -> Result<Self, &'static str> {
        let value = Self(Zeroizing::new(bytes));
        if value.0.is_empty() || value.0.len() > MAX_SECRET_BYTES || value.0.contains(&0) {
            return Err("Enter a nonempty value up to 64 KiB.");
        }
        Ok(value)
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Scope {
    pub project: String,
    pub thread: String,
    pub agent: u64,
    pub turn: usize,
}

pub struct Grant {
    scope: Scope,
    expires: Instant,
    access: Access,
    receipt: Option<(Request, Value)>,
}

enum Access {
    Pairing { token: String, code: Option<Secret> },
    Files { _files: files::Files },
}

impl Grant {
    pub fn scope(&self) -> &Scope {
        &self.scope
    }

    pub fn expires(&self) -> Instant {
        self.expires
    }

    pub fn is_file(&self) -> bool {
        matches!(self.access, Access::Files { .. })
    }

    /// Only a retry of the same live request can reuse its original receipt.
    pub fn retry(
        &self,
        scope: &Scope,
        request: &Request,
        now: Instant,
    ) -> Option<Result<Value, String>> {
        let (approved, reply) = self.receipt.as_ref()?;
        if &self.scope != scope
            || now >= self.expires
            || approved.client_request_id != request.client_request_id
        {
            return None;
        }
        Some(if approved == request {
            Ok(reply.clone())
        } else {
            Err("Use a new clientRequestId for a different private request.".into())
        })
    }

    pub fn take_pairing(&mut self, scope: &Scope, reference: &str, now: Instant) -> Option<Secret> {
        if &self.scope != scope || now >= self.expires {
            return None;
        }
        match &mut self.access {
            Access::Pairing { token, code } if token == reference => {
                self.receipt = None;
                code.take()
            }
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Delivery {
    SecretRef,
    File,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Field {
    pub name: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secret: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub optional: Option<bool>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Request {
    pub label: String,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivery: Option<Delivery>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<Field>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_request_id: Option<String>,
}

impl Request {
    pub fn approve(
        &self,
        scope: Scope,
        mut values: Vec<Option<Secret>>,
        file_consent: Option<&Path>,
    ) -> Result<(Grant, Value), String> {
        self.validate()?;
        if values.len() != self.fields.as_ref().map_or(1, Vec::len)
            || values.iter().all(Option::is_none)
            || values.iter().enumerate().any(|(index, value)| {
                value.is_none()
                    && !self
                        .fields
                        .as_ref()
                        .and_then(|fields| fields.get(index))
                        .is_some_and(|field| field.optional == Some(true))
            })
        {
            return Err("Fill in all required fields before saving.".into());
        }
        let (access, reply) = match self.delivery() {
            Delivery::SecretRef => {
                let code = values.pop().flatten().ok_or("Enter a pairing code.")?;
                if code.as_bytes().len() != 6 || !code.as_bytes().iter().all(u8::is_ascii_digit) {
                    return Err("Enter the six digits shown by Android wireless debugging.".into());
                }
                let token = Uuid::new_v4().to_string();
                let reply = json!({"status":"saved","secretRef":token});
                (
                    Access::Pairing {
                        token,
                        code: Some(code),
                    },
                    reply,
                )
            }
            Delivery::File => {
                let root = file_consent.ok_or("Allow file access first.")?;
                let (files, reply) = files::save(root, self.fields.as_deref(), values).map_err(
                    |_| "Globe could not write private files. Check your profile permissions.",
                )?;
                (Access::Files { _files: files }, reply)
            }
        };
        Ok((
            Grant {
                scope,
                expires: Instant::now() + LIFETIME,
                access,
                receipt: self
                    .client_request_id
                    .as_ref()
                    .map(|_| (self.clone(), reply.clone())),
            },
            reply,
        ))
    }

    pub fn timeout(&self) -> Duration {
        Duration::from_millis(self.timeout_ms.unwrap_or(600_000))
    }

    pub fn delivery(&self) -> Delivery {
        self.delivery.unwrap_or(if self.fields.is_some() {
            Delivery::File
        } else {
            Delivery::SecretRef
        })
    }

    pub fn validate(&self) -> Result<(), String> {
        if !plain(&self.label, 160)
            || !plain(&self.reason, 1024)
            || self.placeholder.as_ref().is_some_and(|s| !plain(s, 160))
            || self
                .client_request_id
                .as_ref()
                .is_some_and(|s| !plain(s, 256))
            || self
                .url
                .as_ref()
                .is_some_and(|s| !plain(s, 2048) || self.page_origin().is_none())
            || self
                .timeout_ms
                .is_some_and(|ms| !(1_000..=3_600_000).contains(&ms))
        {
            return Err("Provide a short label, reason, optional HTTP(S) page and a timeout of 1 second to 1 hour.".into());
        }
        if let Some(fields) = &self.fields {
            let mut names = std::collections::HashSet::new();
            if self.delivery() != Delivery::File
                || !(1..=8).contains(&fields.len())
                || fields.iter().any(|f| {
                    f.name.len() > 32
                        || !f.name.starts_with(|c: char| c.is_ascii_alphabetic())
                        || !f
                            .name
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                        || !names.insert(&f.name)
                        || !plain(&f.label, 160)
                        || f.placeholder.as_ref().is_some_and(|s| !plain(s, 160))
                })
            {
                return Err("Use 1–8 uniquely named fields with file delivery.".into());
            }
        }
        Ok(())
    }

    pub fn page_origin(&self) -> Option<String> {
        let page = url::Url::parse(self.url.as_deref()?).ok()?;
        (matches!(page.scheme(), "http" | "https")
            && page.has_host()
            && page.username().is_empty()
            && page.password().is_none())
        .then(|| page.origin().ascii_serialization())
    }
}

fn plain(text: &str, max: usize) -> bool {
    !text.trim().is_empty()
        && text.chars().count() <= max
        && !text.contains(['\n', '\t'])
        && globe_core::readable::visible(text) == text
}
