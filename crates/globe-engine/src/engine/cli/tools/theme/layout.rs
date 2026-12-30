use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const ROW_ITEMS: [&str; 11] = [
    "title",
    "projectIcon",
    "projectName",
    "environment",
    "branch",
    "terminals",
    "pullRequest",
    "issues",
    "agents",
    "subagents",
    "time",
];

type Lines = BTreeMap<String, Vec<String>>;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Lines")]
pub struct Layout(Lines);

impl Layout {
    pub fn is_stock(&self) -> bool {
        self.0.is_empty()
    }

    pub fn keep(&self) -> bool {
        self.0.get("keep").is_some_and(|lines| !lines.is_empty())
    }

    pub fn line(&self, name: &str) -> impl Iterator<Item = (&str, &str)> {
        self.0
            .get(name)
            .into_iter()
            .flatten()
            .map(|item| item.split_once(':').unwrap_or((item.as_str(), "")))
    }

    pub fn shows(&self, name: &str) -> bool {
        !self.is_stock() && !self.line("hidden").any(|(id, _)| id == name)
    }
}

impl TryFrom<Lines> for Layout {
    type Error = &'static str;

    fn try_from(lines: Lines) -> Result<Self, Self::Error> {
        let layout = Self(lines);
        if layout.is_stock() {
            return Ok(layout);
        }
        let mut placed = BTreeSet::new();
        let mut spacers = 0;
        for (line, values) in &layout.0 {
            match line.as_str() {
                "keep" => {
                    if !values.is_empty()
                        && values != &["middle", "bottom"]
                        && values != &["bottom", "middle"]
                    {
                        return Err("Keep both middle and bottom lines, or neither.");
                    }
                    continue;
                }
                "top" | "middle" | "bottom" | "hidden" => {}
                _ => return Err("Unknown sidebar line."),
            }
            for value in values {
                let (item, form) = value
                    .split_once(':')
                    .map_or((value.as_str(), None), |(id, form)| (id, Some(form)));
                match (item, form) {
                    ("title", _) if line == "hidden" => return Err("Keep the title visible."),
                    ("spacer", None) if line != "hidden" && spacers < 6 => {
                        spacers += 1;
                        continue;
                    }
                    ("title", Some("truncate" | "wrap"))
                    | ("environment" | "branch", Some("compact" | "wide")) => {}
                    (_, None) if ROW_ITEMS.contains(&item) => {}
                    _ => return Err("Invalid sidebar item, form or spacer."),
                }
                if !placed.insert(item) {
                    return Err("Place each sidebar item once.");
                }
            }
        }
        if placed.len() != ROW_ITEMS.len() {
            return Err("Put every unused sidebar item in hidden.");
        }
        Ok(layout)
    }
}
