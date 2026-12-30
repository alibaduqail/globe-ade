//! Reviewed, text-only copies between two independent archives.
use serde::{Deserialize, Serialize};
use uuid::Uuid;

const MAX_BYTES: usize = 128 * 1024;
const MAX_TURNS: usize = 256;
const MAX_DIFF_BYTES: usize = 48 * 1024;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exchange {
    pub user: String,
    pub assistant: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThreadCopy {
    source: String,
    pub omitted: usize,
    pub turns: Vec<Exchange>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DraftPatch {
    pub base: String,
    pub diff: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepositoryPatch {
    pub repository: String,
    pub base: String,
    pub diff: String,
}

/// Both desktops use the same text for the review and the saved draft.
/// A receiver never interprets a path in the patch or applies the patch.
#[derive(Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum HandoffPatch {
    Single(DraftPatch),
    Multiple { repositories: Vec<RepositoryPatch> },
}

impl HandoffPatch {
    pub fn draft(&self, continuation: Option<&str>) -> Option<String> {
        let mut text = String::new();
        if let Some(prompt) = continuation {
            if !shareable_text(prompt) {
                return None;
            }
            text.push_str(prompt);
            text.push_str("\n\n");
        }
        match self {
            Self::Single(patch) => append_patch(&mut text, &patch.base, &patch.diff)?,
            Self::Multiple { repositories } => {
                if !(2..=4).contains(&repositories.len()) || repositories[0].repository != "primary"
                {
                    return None;
                }
                let mut remaining = MAX_DIFF_BYTES;
                for (i, patch) in repositories.iter().enumerate() {
                    let name = &patch.repository;
                    if !(1..=64).contains(&name.len())
                        || !name.as_bytes()[0].is_ascii_alphanumeric()
                        || !name
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                        || repositories[..i]
                            .iter()
                            .any(|other| other.repository.eq_ignore_ascii_case(name))
                    {
                        return None;
                    }
                    remaining = remaining.checked_sub(patch.diff.len())?;
                    if i > 0 {
                        text.push('\n');
                    }
                    text.push_str("=== Repository ");
                    text.push_str(name);
                    text.push_str(" ===\n");
                    append_patch(&mut text, &patch.base, &patch.diff)?;
                }
            }
        }
        (text.encode_utf16().count() <= 120_000 && shareable_text(&text)).then_some(text)
    }
}

fn append_patch(text: &mut String, base: &str, diff: &str) -> Option<()> {
    if base.len() != 12
        || !base
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        || diff.len() > MAX_DIFF_BYTES
        || !diff.starts_with("diff --git ")
        || !diff.ends_with('\n')
        || !diff.contains("\n@@ ")
        || !shareable_text(diff)
    {
        return None;
    }
    text.push_str("Proposed Git patch against ");
    text.push_str(base);
    text.push_str(" (not applied)\n\n");
    text.push_str(diff);
    Some(())
}

impl Exchange {
    fn size(&self) -> usize {
        self.user.len() + self.assistant.len()
    }

    fn shareable(&self) -> bool {
        self.size() <= MAX_BYTES && shareable_text(&self.user) && shareable_text(&self.assistant)
    }
}

/// Screen the complete message before shortening it for another conversation.
pub fn shareable_text(text: &str) -> bool {
    text.len() <= MAX_BYTES
        && !text.trim().is_empty()
        && !text.chars().any(|c| {
            (c.is_control() && !matches!(c, '\n' | '\t' | '\r'))
                || matches!(c, '\u{200b}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{e0000}'..='\u{e007f}')
        })
        && !sensitive(text)
}

impl ThreadCopy {
    /// Keep the original request and recent complete exchanges. Never cut
    /// an exchange in half or mistake an earlier answer for a newer one.
    pub fn select(
        id: &str,
        total: usize,
        turns: impl DoubleEndedIterator<Item = Exchange>,
    ) -> Option<Self> {
        let mut turns = turns.filter(Exchange::shareable);
        let first = turns.next()?;
        let mut left = MAX_BYTES - first.size();
        let mut kept = Vec::new();
        for turn in turns.rev().take(MAX_TURNS - 1) {
            if turn.size() > left {
                break;
            }
            left -= turn.size();
            kept.push(turn);
        }
        kept.push(first);
        kept.reverse();
        Some(Self {
            source: Uuid::new_v5(&Uuid::NAMESPACE_OID, id.as_bytes()).to_string(),
            omitted: total.saturating_sub(kept.len()),
            turns: kept,
        })
    }

    /// A retry after the listener restarts finds its copy even if that
    /// conversation has since continued. The sender cannot name a target.
    pub fn copy_id(&self, project: &str) -> Option<String> {
        let source = Uuid::try_parse(&self.source).ok()?;
        if source.get_version_num() != 5
            || source.to_string() != self.source
            || !(1..=MAX_TURNS).contains(&self.turns.len())
            || self.turns.iter().map(Exchange::size).sum::<usize>() > MAX_BYTES
            || !self.turns.iter().all(Exchange::shareable)
        {
            return None;
        }
        let namespace = Uuid::new_v5(&Uuid::NAMESPACE_URL, project.as_bytes());
        Some(Uuid::new_v5(&namespace, &serde_json::to_vec(self).ok()?).to_string())
    }
}

// Free-form messages may themselves contain credentials. Drop the whole
// exchange (including multiline secrets), then show the retained text.
fn sensitive(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if lower.contains("hooks") {
        let path = lower.replace('\\', "");
        if path.contains("/api/hooks/") || path.contains("/v1/hooks/") {
            return true;
        }
    }
    [
        "-----begin ",
        "-----end ",
        "private key",
        "ssh-rsa",
        "ssh-ed25519",
        "password",
        "passwd",
        "authorization",
        "bearer ",
        "credential",
        "cookie",
        "secret",
        "api key",
        "apikey",
        "api_key",
        "api-key",
        "access_key",
        "accesskey",
        "access token",
        "accesstoken",
        "_token",
        "token=",
        "token:",
        "token\":",
        "token =",
        "token ",
        "signature=",
        "ghp_",
        "gho_",
        "ghs_",
        "ghr_",
        "ghu_",
        "github_pat_",
        "xoxb-",
        "xoxp-",
        "x-amz-",
        "glpat-",
        "eyjh",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
        || lower
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
            .any(|word| {
                word.starts_with("sk-")
                    || word.len() >= 16
                        && ["akia", "asia", "aiza"]
                            .iter()
                            .any(|key| word.starts_with(key))
            })
        || lower.split_whitespace().any(|word| {
            word.contains("://") && (word.contains('?') || word.contains('@') || word.contains('#'))
        })
        || text
            .split(|c: char| {
                !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-' | '/' | '+' | '=')
            })
            .any(|word| {
                word.len() >= 32
                    && word.bytes().any(|b| b.is_ascii_digit())
                    && word.bytes().any(|b| b.is_ascii_alphabetic())
            })
}

#[cfg(test)]
mod tests {
    use super::{HandoffPatch, RepositoryPatch};
    use serde_json::json;

    const DIFF: &str = "diff --git a/f b/f\n@@ -1 +1 @@\n-old\n+new\n";

    #[test]
    fn handoff_patch_keeps_the_single_wire_format_and_draft() {
        let wire = json!({"base":"123456abcdef","diff":DIFF});
        let patch: HandoffPatch = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(&patch).unwrap(), wire);
        assert_eq!(
            patch.draft(Some("Review this.")).unwrap(),
            format!(
                "Review this.\n\nProposed Git patch against 123456abcdef (not applied)\n\n{DIFF}"
            )
        );
    }

    #[test]
    fn handoff_patch_checks_repository_names_and_count() {
        let draft = |names: &[&str]| {
            let repositories: Vec<_> = names
                .iter()
                .map(|name| json!({"repository":name,"base":"abcdef123456","diff":DIFF}))
                .collect();
            let wire = json!({"repositories":repositories});
            let patch: HandoffPatch = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(serde_json::to_value(&patch).unwrap(), wire);
            patch.draft(None)
        };
        assert!(draft(&["primary", "Web.Ui_2-rc", "7", &"a".repeat(64)]).is_some());
        for names in [
            &[][..],
            &["primary"],
            &["a", "primary"],
            &["primary", "primary"],
            &["primary", "api", "api"],
            &["primary", "Api", "api"],
            &["primary", "a", "b", "c", "d"],
        ] {
            assert!(draft(names).is_none(), "{names:?}");
        }
        for name in [
            "",
            ".git",
            "-api",
            "_web",
            "/tmp/repo",
            "a/b",
            "a\\b",
            "é",
            "a b",
            &"a".repeat(65),
        ] {
            assert!(draft(&["primary", name]).is_none(), "{name}");
        }
    }

    #[test]
    fn handoff_patch_shares_the_diff_and_continuation_budgets() {
        let patch = |extra: &str| HandoffPatch::Multiple {
            repositories: vec![
                RepositoryPatch {
                    repository: "primary".into(),
                    base: "123456abcdef".into(),
                    diff: DIFF.into(),
                },
                RepositoryPatch {
                    repository: "api".into(),
                    base: "abcdef123456".into(),
                    diff: format!("{DIFF}+{extra}\n"),
                },
            ],
        };
        let mut extra = "a".repeat(48 * 1024 - 2 * DIFF.len() - 2);
        assert!(patch(&extra).draft(None).is_some());
        extra.push('a');
        assert!(patch(&extra).draft(None).is_none());
        assert!(patch("Bearer private").draft(None).is_none());
        let small = patch("ok");
        let overhead = small.draft(Some("a")).unwrap().len() - 1;
        let mut prompt = "a".repeat(120_000 - overhead);
        assert!(small.draft(Some(&prompt)).is_some());
        prompt.push('a');
        assert!(small.draft(Some(&prompt)).is_none());
        assert!(small.draft(Some(&"é".repeat(65_536))).is_none());
    }
}
