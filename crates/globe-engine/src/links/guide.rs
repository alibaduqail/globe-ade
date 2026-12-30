//! A tour stores published paths and line numbers, never patch bodies or local paths.
use globe_core::git::github::Change;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cmp::Reverse;

pub enum Status<'a> {
    Running(&'a str),
    Failed { head: &'a str, detail: &'a str },
    Ready,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Run {
    pub head: String,
    pub base: String,
    pub started: String,
    pub id: uuid::Uuid,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Failure {
    pub head: String,
    pub failed: String,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Guide {
    pub head: String,
    pub base: String,
    pub generated: String,
    pub total: u64,
    pub stops: Vec<Stop>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
enum Focus {
    Contract,
    Implementation,
    Configuration,
    Test,
    Documentation,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stop {
    pub path: String,
    pub page: u64,
    focus: Focus,
    status: String,
    additions: u64,
    deletions: u64,
    anchor: Option<Anchor>,
    symbol: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Anchor {
    old: bool,
    line: u32,
}

fn hunk_symbol(patch: &str) -> Option<String> {
    let (_, context) = patch.lines().next()?.split_once(" @@ ")?;
    let mut words = context.split_whitespace();
    words.find(|word| {
        matches!(
            *word,
            "fn" | "def"
                | "function"
                | "class"
                | "struct"
                | "enum"
                | "trait"
                | "interface"
                | "impl"
        )
    })?;
    let name = words
        .next()?
        .split(|c: char| c != '_' && !c.is_ascii_alphanumeric())
        .next()?;
    (1..=80).contains(&name.len()).then(|| name.to_owned())
}

fn first_change(patch: &str) -> Option<Anchor> {
    let mut lines = patch.lines();
    let mut hunk = lines.next()?.strip_prefix("@@ -")?.split_whitespace();
    let mut old = hunk.next()?.split(',').next()?.parse::<u32>().ok()?;
    let mut new = hunk
        .next()?
        .strip_prefix('+')?
        .split(',')
        .next()?
        .parse::<u32>()
        .ok()?;
    if hunk.next()? != "@@" {
        return None;
    }
    let mut removed = None;
    for line in lines {
        match line.as_bytes().first()? {
            b' ' => {
                old = old.checked_add(1)?;
                new = new.checked_add(1)?;
            }
            b'-' if old > 0 => {
                removed.get_or_insert(Anchor {
                    old: true,
                    line: old,
                });
                old = old.checked_add(1)?;
            }
            b'+' if new > 0 => {
                return Some(Anchor {
                    old: false,
                    line: new,
                });
            }
            b'\\' => {}
            _ => break,
        }
    }
    removed
}

impl Stop {
    pub(crate) fn from_change(change: Change, page: u64) -> Option<Self> {
        let path = change.path;
        if path.is_empty()
            || path.len() > 512
            || path.chars().any(|c| {
                c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
            })
        {
            return None;
        }
        let lower = path.to_ascii_lowercase();
        let name = lower.rsplit('/').next()?;
        let focus = if lower
            .split('/')
            .any(|p| matches!(p, "tests" | "test" | "__tests__" | "spec"))
            || name.starts_with("test_")
            || name.starts_with("tests.")
            || name.contains(".test.")
            || name.contains(".spec.")
            || name.contains("_test.")
        {
            Focus::Test
        } else if lower
            .split('/')
            .any(|p| matches!(p, "contracts" | "schema" | "migrations"))
            || name.ends_with(".proto")
            || name.ends_with(".sql")
            || name.contains("schema.")
        {
            Focus::Contract
        } else if name.ends_with(".md") || lower.starts_with("docs/") {
            Focus::Documentation
        } else if matches!(
            name.rsplit('.').next(),
            Some("toml" | "yaml" | "yml" | "json" | "lock" | "ini")
        ) {
            Focus::Configuration
        } else {
            Focus::Implementation
        };
        let status = match change.status.as_str() {
            "added" | "removed" | "modified" | "renamed" | "copied" | "changed" => change.status,
            _ => "changed".into(),
        };
        Some(Self {
            path,
            page,
            focus,
            status,
            additions: change.additions,
            deletions: change.deletions,
            anchor: change.patch.as_deref().and_then(first_change),
            symbol: change.patch.as_deref().and_then(hunk_symbol),
        })
    }

    pub fn title(&self) -> &'static str {
        match self.focus {
            Focus::Contract => "Check compatibility",
            Focus::Implementation if self.status == "removed" => "Trace remaining callers",
            Focus::Implementation => "Trace the behavior change",
            Focus::Configuration => "Check the rollout",
            Focus::Test => "Verify regression coverage",
            Focus::Documentation => "Check the documented behavior",
        }
    }

    pub fn question(&self) -> &'static str {
        match self.focus {
            Focus::Contract => "Can existing clients and saved data still use this contract?",
            Focus::Implementation if self.status == "removed" => {
                "Where do callers get this behavior after the removal?"
            }
            Focus::Implementation if self.status == "renamed" => {
                "Did imports, build rules and callers follow the rename?"
            }
            Focus::Implementation => {
                "Which callers observe the change, including on the error path?"
            }
            Focus::Configuration => {
                "How do the new settings affect existing installations and fresh installs?"
            }
            Focus::Test if self.status == "removed" => {
                "Which test now covers the removed assertions?"
            }
            Focus::Test => "Would these assertions fail against the previous behavior?",
            Focus::Documentation => "Do the examples and defaults match the implementation?",
        }
    }

    pub fn summary(&self) -> String {
        let location = self
            .anchor
            .as_ref()
            .map(|a| format!(" · {} line {}", if a.old { "old" } else { "new" }, a.line))
            .unwrap_or_default();
        let symbol = self
            .symbol
            .as_ref()
            .map(|name| format!(" · near {name}"))
            .unwrap_or_default();
        format!(
            "{} · +{} −{}{location}{symbol}",
            self.status, self.additions, self.deletions
        )
    }

    fn wire(&self) -> Value {
        let excerpts: Vec<_> = self
            .anchor
            .iter()
            .map(|anchor| {
                json!({
                    "path":self.path,"side":if anchor.old {"old"} else {"new"},
                    "start":anchor.line,"end":anchor.line,"caption":self.title()
                })
            })
            .collect();
        json!({"title":self.title(),"summary":self.summary(),"attention":null,
            "excerpts":excerpts,"files":[{"path":self.path}],"notes":[],"questions":[self.question()]})
    }
}

impl Guide {
    pub(crate) fn build(run: &Run, total: u64, mut stops: Vec<Stop>) -> Result<Self, String> {
        if stops.is_empty() {
            return Err("No changed files could be included in this review tour.".into());
        }
        // Prioritize larger edits while reserving a stop for each kind of change.
        stops.sort_by_key(|s| Reverse(s.additions.saturating_add(s.deletions)));
        let mut seen = std::collections::BTreeSet::new();
        let (mut first, rest): (Vec<_>, Vec<_>) =
            stops.into_iter().partition(|s| seen.insert(s.focus));
        first.extend(rest);
        let mut stops = first;
        stops.truncate(12);
        stops.sort_by_key(|s| s.focus);
        let guide = Self {
            head: run.head.clone(),
            base: run.base.clone(),
            generated: jiff::Timestamp::now().to_string(),
            total,
            stops,
        };
        if serde_json::to_vec(&guide).map_or(true, |s| s.len() > 12 << 10) {
            return Err("This guide exceeds the storage limit.".into());
        }
        Ok(guide)
    }

    pub(crate) fn wire(&self) -> Value {
        let mut stops: Vec<_> = self.stops.iter().map(Stop::wire).collect();
        if !stops.is_empty() && (stops.len() as u64) < self.total {
            let coverage = format!(
                "Tour covers {} of {} changed files. Review the remaining files separately.",
                stops.len(),
                self.total
            );
            stops[0]["attention"] = json!({"kind":"risk","note":coverage});
        }
        json!({"headSha":self.head,"generatedAt":self.generated,
            "modelSelection":{"instanceId":"globe","model":"local-diff"},
            "stops":stops})
    }
}
