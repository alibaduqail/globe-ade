//! The portable project script command grammar in packages/contracts/src/keybindings.ts.
const LIMIT: usize = 24;

pub(super) fn parse(command: &str) -> Option<&str> {
    let id = command.strip_prefix("script.")?.strip_suffix(".run")?;
    valid(id).then_some(id)
}

pub(super) fn valid(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= LIMIT
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn slug(name: &str) -> String {
    let mut id = String::new();
    for c in name.chars().flat_map(char::to_lowercase) {
        if id.len() == LIMIT {
            break;
        }
        if c.is_ascii_alphanumeric() {
            id.push(c);
        } else if !id.is_empty() && !id.ends_with('-') {
            id.push('-');
        }
    }
    if id.ends_with('-') {
        id.pop();
    }
    if id.is_empty() { "script".into() } else { id }
}

pub(super) fn next(name: &str, taken: &std::collections::HashSet<String>) -> Option<String> {
    let base = slug(name);
    if !taken.contains(&base) {
        return Some(base);
    }
    (2..10_000)
        .map(|n| {
            let suffix = format!("-{n}");
            format!("{}{suffix}", &base[..base.len().min(LIMIT - suffix.len())])
        })
        .find(|id| !taken.contains(id))
}

// A derived ID keeps older profiles and their exact automatic approvals untouched.
pub(super) fn legacy(root: &std::path::Path, name: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(root.as_os_str().as_encoded_bytes());
    hash.update([0]);
    hash.update(name.as_bytes());
    use std::fmt::Write as _;
    let base = slug(name);
    let mut id = format!("{}-", &base[..base.len().min(LIMIT - 13)]);
    for byte in &hash.finalize()[..6] {
        write!(id, "{byte:02x}").expect("writing to a string");
    }
    id
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_ids_fit_portable_commands_and_do_not_take_existing_shortcuts() {
        let taken = ["run-tests".to_string(), "run-tests-2".to_string()].into();
        assert_eq!(next("  Run / Tests! ", &taken).unwrap(), "run-tests-3");
        assert_eq!(next("⭐", &taken).unwrap(), "script");
        let long = "abcdefghijklmnopqrstuvwxyz";
        let first = next(long, &taken).unwrap();
        assert_eq!(first, "abcdefghijklmnopqrstuvwx");
        let second = next(long, &[first].into()).unwrap();
        assert_eq!(second, "abcdefghijklmnopqrstuv-2");
        assert_eq!(
            parse(&format!("script.{second}.run")),
            Some(second.as_str())
        );
    }

    #[test]
    fn older_profiles_have_stable_ids_across_reordering_and_project_switches() {
        use std::path::Path;
        let a = legacy(Path::new("/example/a"), "Build!");
        let b = legacy(Path::new("/example/b"), "Build!");
        assert!(valid(&a));
        assert_eq!(a, legacy(Path::new("/example/a"), "Build!"));
        assert_ne!(a, b);
        assert_ne!(a, legacy(Path::new("/example/a"), "Build"));
    }
}
