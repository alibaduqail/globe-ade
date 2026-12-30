use super::Secret;
use globe_core::credentials::{self, Config};
use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

const CHANGED: &str = "This 1Password account changed. Choose the provider again.";

pub(super) fn read(
    provider: Option<(&Path, &str, &str)>,
    reference: &str,
    stopped: &AtomicBool,
    timeout: Duration,
) -> Result<Secret, &'static str> {
    let current = || {
        provider.is_none_or(|(root, name, account)| {
            Config::read(root).is_ok_and(|profile| {
                profile
                    .providers()
                    .get(name)
                    .is_some_and(|known| known == account)
            })
        })
    };
    if !current() {
        return Err(CHANGED);
    }
    let mut value = credentials::read(
        provider.map(|(_, _, account)| account),
        reference,
        timeout,
        || stopped.load(Ordering::Acquire),
    )?;
    if !current() || stopped.load(Ordering::Acquire) {
        return Err(CHANGED);
    }
    Secret::new(std::mem::take(&mut *value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_removed_account_cannot_fall_back_to_another_signed_in_account() {
        let root = tempfile::tempdir().unwrap();
        let error = read(
            Some((root.path(), "Work", "work.example")),
            "op://vault/item/field",
            &AtomicBool::new(false),
            Duration::from_secs(1),
        )
        .err()
        .unwrap();
        assert_eq!(error, CHANGED);
    }
}
