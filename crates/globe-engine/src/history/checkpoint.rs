//! Shared between a linked client's checkpoint projection and in-session tools.
use super::Record;
use base64::{Engine as _, prelude::BASE64_URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};

pub fn scope(thread: &str) -> String {
    format!("orbit:{thread}:checkpoint-scope")
}

// CheckpointService.scopeRef encodes the first 32 hex digits, not the digest bytes.
pub fn scope_key(scope: &str) -> String {
    const HEX: &[u8] = b"0123456789abcdef";
    let digest = Sha256::digest(scope.as_bytes());
    let mut hex = [0u8; 32];
    for (pair, byte) in hex
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .zip(digest.iter().copied())
    {
        pair[0] = HEX[usize::from(byte >> 4)];
        pair[1] = HEX[usize::from(byte & 15)];
    }
    BASE64_URL_SAFE_NO_PAD.encode(hex)
}

pub fn id(scope: &str, ordinal: usize, revision: Option<u64>) -> String {
    match revision {
        Some(revision) if ordinal != 0 => format!("{scope}:{ordinal}.{revision}"),
        _ => format!("{scope}:{ordinal}"),
    }
}

impl Record {
    pub(crate) fn checkpoint_id(&self, turn: usize) -> Option<String> {
        self.sources.get(&turn)?.checkpoints()?;
        Some(id(
            &scope(&self.id),
            turn + 1,
            self.session.turn_revision(turn),
        ))
    }

    pub(crate) fn turn_for_checkpoint(&self, key: &str) -> Option<usize> {
        let (requested, suffix) = key.rsplit_once(':')?;
        let ordinal = suffix.split('.').next()?.parse::<usize>().ok()?;
        let turn = ordinal.checked_sub(1)?;
        self.session.turns().get(turn)?;
        let (_, after) = self.sources.get(&turn)?.checkpoints()?;
        if id(requested, ordinal, self.session.turn_revision(turn)) != key {
            return None;
        }
        let root = scope(&self.id);
        if requested != root {
            let nested = requested.strip_prefix(&root)?.strip_prefix(':')?;
            if !after.repositories().any(|name| scope_key(name) == nested) {
                return None;
            }
        }
        Some(turn)
    }
}
