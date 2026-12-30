//! Only the archive worker writes snapshots. Never persist account identifiers or credentials.
use crate::{accounts::Provider, saved_file};
use globe_core::usage::Limits;
use serde::{Deserialize, Serialize};
use std::{fs, io, path::Path};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub checked_at_ms: i64,
    pub limits: Limits,
}

fn file(provider: Provider) -> Option<&'static str> {
    globe_core::policy::current()
        .driver(provider.driver()?)
        .ok()?;
    match provider {
        Provider::Claude => Some("usage-limits-claude.json"),
        Provider::Codex => Some("usage-limits-codex.json"),
        Provider::Acp => None,
    }
}

pub fn read(root: &Path, provider: Provider) -> io::Result<Option<Snapshot>> {
    let Some(name) = file(provider) else {
        return Ok(None);
    };
    let bytes = match fs::read(root.join(name)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let snapshot: Snapshot = serde_json::from_slice(&bytes)?;
    if jiff::Timestamp::from_millisecond(snapshot.checked_at_ms).is_err()
        || snapshot.limits.0.iter().any(|window| {
            window.used > 100
                || window
                    .resets
                    .is_some_and(|at| jiff::Timestamp::from_second(at).is_err())
        })
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some(snapshot))
}

pub(crate) fn remember(
    root: &Path,
    provider: Provider,
    update: Limits,
    full: bool,
) -> io::Result<()> {
    let Some(name) = file(provider) else {
        return Ok(());
    };
    let limits = if full {
        update
    } else {
        let mut known = read(root, provider)
            .ok()
            .flatten()
            .map(|record| record.limits)
            .unwrap_or_default();
        known.merge(update);
        known
    };
    let snapshot = Snapshot {
        checked_at_ms: jiff::Timestamp::now().as_millisecond(),
        limits,
    };
    saved_file::prepare(root, |out| Ok(serde_json::to_writer(out, &snapshot)?))?
        .persist(root.join(name))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use globe_core::usage::Limit;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn full_checks_replace_stale_plans_and_turn_reports_merge_windows() {
        let dir = tempfile::tempdir().unwrap();
        let provider = Provider::Codex;
        let quota = |key: &str, used| Limit {
            key: key.to_owned(),
            name: key.to_owned(),
            used,
            resets: Some(1_000),
            model: None,
        };
        let save = |full, limits| remember(dir.path(), provider, Limits(limits), full).unwrap();
        save(true, vec![quota("five_hour", 45), quota("weekly", 80)]);
        save(false, vec![quota("five_hour", 65)]);
        let plan = read(dir.path(), provider).unwrap().unwrap();
        assert_eq!(plan.limits.0, [quota("five_hour", 65), quota("weekly", 80)]);
        assert!(plan.checked_at_ms > 0);
        let metadata = std::fs::metadata(dir.path().join(file(provider).unwrap())).unwrap();
        assert_eq!(metadata.permissions().mode() & 0o077, 0);
        assert!(read(dir.path(), Provider::Claude).unwrap().is_none());
        save(true, vec![]);
        assert!(
            read(dir.path(), provider)
                .unwrap()
                .unwrap()
                .limits
                .0
                .is_empty()
        );
    }
}
