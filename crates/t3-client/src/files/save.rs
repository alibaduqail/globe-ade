//! A conditional write can only originate from a complete server read.
use super::{Checkout, Files, MAX_LINES, Preview, Text, relative};
use crate::{Error, Shell, projection::decode};
use globe_core::workspace_files::{packed, revision};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;
use uuid::Uuid;

const MAX_BYTES: usize = 512 * 1024;
const BOM: char = '\u{feff}';

#[derive(PartialEq, Eq)]
pub(super) struct Source {
    scope: Uuid,
    checkout: Checkout,
    path: String,
    revision: String,
    crlf: bool,
    bom: Bom,
}

#[derive(PartialEq, Eq)]
enum Bom {
    None,
    InText,
    OnServer,
}

impl Bom {
    fn extra_bytes(&self) -> usize {
        if *self == Self::OnServer {
            BOM.len_utf8()
        } else {
            0
        }
    }
}

fn git_metadata(path: &str) -> bool {
    path.split(['/', '\\']).any(|part| {
        let name = part
            .split(':')
            .next()
            .unwrap_or_default()
            .trim_end_matches(['.', ' ']);
        name.eq_ignore_ascii_case(".git") || name.eq_ignore_ascii_case("git~1")
    })
}

fn editable(text: &str, bom: &Bom) -> bool {
    if text.len() + bom.extra_bytes() > MAX_BYTES {
        return false;
    }
    let with_bom;
    let raw = if *bom == Bom::OnServer {
        with_bom = format!("{BOM}{text}");
        &with_bom
    } else {
        text
    };
    !packed(raw.as_bytes())
        && !raw
            .bytes()
            .any(|b| b.is_ascii_control() && !matches!(b, b'\t' | b'\r' | b'\n'))
}

impl Source {
    pub(super) fn from_read(file: &Text, checkout: &Checkout, scope: Uuid) -> Option<Arc<Self>> {
        let path = &file.relative_path;
        if file.truncated
            || file.read_only
            || !relative(path)
            || path.contains(['\\', ':'])
            || path.chars().any(char::is_control)
            || git_metadata(path)
            || checkout.cwd.trim() != checkout.cwd
            || checkout.cwd.chars().any(char::is_control)
            || git_metadata(&checkout.cwd)
        {
            return None;
        }
        let raw = &file.contents;
        // T3's TextDecoder consumes one BOM, counts its bytes and restores it on save.
        // Globe returns that same mark in the wire text. Hash exactly what came back.
        let bom = match (
            file.byte_length.checked_sub(raw.len() as u64)?,
            raw.starts_with(BOM),
        ) {
            (0, false) => Bom::None,
            (0, true) if !raw[BOM.len_utf8()..].starts_with(BOM) => Bom::InText,
            (3, false) => Bom::OnServer,
            _ => return None,
        };
        let crlf = raw.contains('\r');
        if !editable(raw, &bom) || crlf && raw.replace("\r\n", "").contains(['\r', '\n']) {
            return None;
        }
        Some(Arc::new(Self {
            scope,
            checkout: checkout.clone(),
            path: path.clone(),
            revision: revision(raw),
            crlf,
            bom,
        }))
    }
}

impl Preview {
    fn origin(&self) -> Option<&Arc<Source>> {
        self.source.as_ref().filter(|source| {
            !self.truncated
                && self.path == source.path
                && self.bytes == (self.contents.len() + source.bom.extra_bytes()) as u64
        })
    }

    /// Return complete, LF-normalized text without the file's byte order mark.
    pub fn edit_text(&self) -> Option<String> {
        let source = self.origin()?;
        let text = self.contents.strip_prefix(BOM).unwrap_or(&self.contents);
        Some(if source.crlf {
            text.replace("\r\n", "\n")
        } else {
            text.to_owned()
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct FileSave {
    source: Arc<Source>,
    contents: Arc<str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Write<'a> {
    cwd: &'a str,
    relative_path: &'a str,
    contents: &'a str,
    if_revisions: [&'a str; 1],
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Written {
    relative_path: String,
}

impl FileSave {
    pub fn new(checkout: &Checkout, original: &Preview, editor_text: &str) -> Result<Self, Error> {
        let source = original.origin().ok_or(Error::InvalidFile)?;
        if checkout != &source.checkout {
            return Err(Error::StaleSelection);
        }
        if editor_text.len() > MAX_BYTES
            || editor_text.starts_with(BOM)
            || editor_text.contains('\r')
            || editor_text.split_inclusive('\n').count() > MAX_LINES
        {
            return Err(Error::InvalidFile);
        }
        let mut contents = String::with_capacity(editor_text.len());
        if source.bom == Bom::InText {
            contents.push(BOM);
        }
        if source.crlf {
            contents.push_str(&editor_text.replace('\n', "\r\n"));
        } else {
            contents.push_str(editor_text);
        }
        if !editable(&contents, &source.bom) {
            return Err(Error::InvalidFile);
        }
        Ok(Self {
            source: source.clone(),
            contents: contents.into(),
        })
    }

    pub(crate) fn current(&self, scope: Uuid, shell: &Shell, selected: Option<&str>) -> bool {
        self.source.scope == scope && self.source.checkout.current(shell, selected)
    }

    pub(crate) fn payload(&self) -> Result<Value, Error> {
        serde_json::to_value(Write {
            cwd: &self.source.checkout.cwd,
            relative_path: &self.source.path,
            contents: &self.contents,
            if_revisions: [&self.source.revision],
        })
        .map_err(|_| Error::InvalidFile)
    }

    pub(crate) fn result(&self, value: Value, scope: Uuid) -> Result<Files, Error> {
        let reply: Written = decode(value)?;
        if reply.relative_path != self.source.path {
            return Err(Error::Protocol);
        }
        let file = Text {
            relative_path: reply.relative_path,
            contents: self.contents.to_string(),
            byte_length: (self.contents.len() + self.source.bom.extra_bytes()) as u64,
            truncated: false,
            exists: Some(true),
            read_only: false,
        };
        Ok(file.preview(&self.source.checkout, scope))
    }
}
