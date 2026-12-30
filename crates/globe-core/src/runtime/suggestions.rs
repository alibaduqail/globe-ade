//! Provider predictions are transient text. Only an explicit profile choice permits sampling.
use rustix::fs::{Mode as FileMode, OFlags};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const FILE: &str = "prompt-suggestions.json";
const LIMIT: usize = 2048;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    Off,
    #[default]
    Provider,
    Generate,
}

impl Mode {
    pub fn read(root: &Path) -> Self {
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
        let file = match rustix::fs::open(root.join(FILE), flags, FileMode::empty()) {
            Ok(fd) => File::from(fd),
            Err(rustix::io::Errno::NOENT) => return Self::default(),
            Err(_) => return Self::Off,
        };
        if !file.metadata().is_ok_and(|m| m.is_file() && m.len() <= 128) {
            return Self::Off;
        }
        serde_json::from_reader(file.take(129)).unwrap_or(Self::Off)
    }

    pub fn save(self, root: &Path) -> io::Result<()> {
        std::fs::create_dir_all(root)?;
        let mut file = tempfile::NamedTempFile::new_in(root)?;
        file.write_all(&serde_json::to_vec(&self)?)?;
        file.as_file().sync_all()?;
        file.persist(root.join(FILE))?;
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Access {
    root: PathBuf,
    mode: Mode,
}

impl Access {
    pub fn local(root: &Path) -> Option<Self> {
        let mode = Mode::read(root);
        (mode != Mode::Off).then(|| Self {
            root: root.to_owned(),
            mode,
        })
    }

    pub(crate) fn enabled(&self) -> bool {
        Mode::read(&self.root) != Mode::Off
    }

    pub fn generate(&self) -> bool {
        self.mode == Mode::Generate && Mode::read(&self.root) == Mode::Generate
    }
}

pub fn offer<'a>(suggestion: &'a str, prompt: &str, attached: bool) -> Option<&'a str> {
    let text = suggestion.trim();
    if text.len() > LIMIT
        || text.starts_with(['/', '／'])
        || !text.chars().any(char::is_alphanumeric)
        || text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
        || text.starts_with("Delegated task")
    {
        return None;
    }
    let lower = text.to_lowercase();
    let body = lower
        .strip_prefix("ultrathink:")
        .unwrap_or(&lower)
        .trim_start();
    if body.starts_with("[user attached one or more files without additional text")
        || (attached && prompt.trim().to_lowercase() == lower)
        || lower
            .strip_prefix("update on pull request #")
            .is_some_and(|tail| {
                let suffix = tail.trim_start_matches(|c: char| c.is_ascii_digit());
                tail.len() != suffix.len()
                    && (suffix.starts_with(" (") || suffix.starts_with([',', ':']))
            })
    {
        return None;
    }
    Some(text)
}

pub(super) fn acp_text(update: &Value) -> Option<String> {
    update["suggestions"]
        .as_array()?
        .iter()
        .take(32)
        .find_map(|suggestion| {
            let parts = suggestion["prompt"].as_array()?;
            if parts.len() > 32 {
                return None;
            }
            let mut text = String::new();
            for part in parts {
                if part["type"] != "text" {
                    return None;
                }
                let block = part["text"].as_str()?;
                if text.len() + block.len() > LIMIT {
                    return None;
                }
                text.push_str(block);
            }
            Some(text)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn permission_cannot_be_granted_mid_turn_and_is_revoked_immediately() {
        let profile = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let passive = Access::local(profile.path()).unwrap();
        assert!(!passive.generate());
        Mode::Generate.save(profile.path()).unwrap();
        assert!(!passive.generate());
        let paid = Access::local(profile.path()).unwrap();
        assert!(paid.generate());
        Mode::Off.save(profile.path()).unwrap();
        assert!(!paid.generate() && !paid.enabled());
        assert!(Access::local(profile.path()).is_none());
        Mode::Generate.save(other.path()).unwrap();
        std::fs::remove_file(profile.path().join(FILE)).unwrap();
        std::os::unix::fs::symlink(other.path().join(FILE), profile.path().join(FILE)).unwrap();
        assert!(Access::local(profile.path()).is_none());
    }

    #[test]
    fn only_plain_next_messages_can_fill_the_composer() {
        assert_eq!(
            offer("  rerun tests\n", "add tests", false),
            Some("rerun tests")
        );
        for text in [
            "...",
            "—",
            "Delegated task done",
            "Update on pull request #32 (fix)",
            "Ultrathink: [User attached one or more files without additional text.",
            "/goal keep going",
            "hidden\u{0000}text",
        ] {
            assert_eq!(offer(text, "add", false), None, "{text}");
        }
        assert_eq!(offer("Please read this", " please read this ", true), None);
        assert_eq!(offer(&"a".repeat(2049), "", false), None);
        let update = json!({"suggestions":[
            {"prompt":[{"type":"text","text":"unsafe"},{"type":"resource_link","uri":"file:///tmp/a"}]},
            {"prompt":[{"type":"text","text":"Check "},{"type":"text","text":"the tests"}]}
        ]});
        assert_eq!(acp_text(&update).as_deref(), Some("Check the tests"));
        assert_eq!(acp_text(&json!({"suggestions":[]})), None);
    }
}
