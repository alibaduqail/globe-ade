use super::{BUILT_INS, Design, Id, Mode, ORBIT, Preferences, Tone, built_in_id};
use serde_json::{Value, json};

impl Preferences {
    // Neither a local name nor a user-supplied slug is safe to send to another app.
    pub(in crate::engine::cli::tools::theme) fn describe_saved(
        mut self,
        id: Option<&str>,
    ) -> Option<Value> {
        let alias = |name: &str| {
            self.custom
                .iter()
                .position(|d| d.name == name)
                .map(|index| format!("Custom theme {}", index + 1))
                .or_else(|| {
                    BUILT_INS
                        .iter()
                        .find(|(n, ..)| *n == name)
                        .map(|(n, ..)| n.to_string())
                })
                .unwrap_or_else(|| ORBIT.to_owned())
        };
        self.light = alias(&self.light);
        self.dark = alias(&self.dark);
        for (number, design) in (1..).zip(&mut self.custom) {
            design.id = Some(Id(format!("custom-{number}")));
            design.name = format!("Custom theme {number}");
        }
        let tone = match self.mode {
            Mode::System => None,
            Mode::Dark => Some(Tone::Dark),
            Mode::Light => Some(Tone::Light),
        };
        self.summary(tone, id)
    }

    pub fn lookup(&self, id: &str) -> Option<Design> {
        if let Some((name, light, dark)) = BUILT_INS
            .into_iter()
            .find(|(name, ..)| built_in_id(name) == id)
        {
            return Some(Design {
                id: None,
                name: name.into(),
                appearance: Tone::Light,
                colors: light,
                alternate: Some(dark),
            });
        }
        self.custom.iter().find(|d| d.key() == id).cloned()
    }

    fn selected_id(&self, tone: Tone) -> String {
        let name = self.selected(tone);
        if let Some(d) = self
            .custom
            .iter()
            .find(|d| d.name == name && d.for_tone(tone).is_some())
        {
            return d.key();
        }
        let known = BUILT_INS.iter().any(|(n, ..)| *n == name);
        built_in_id(if known { name } else { ORBIT })
    }

    pub fn describe(&self, system: Tone, id: Option<&str>) -> Option<Value> {
        self.summary(Some(self.mode.resolve(system)), id)
    }

    fn summary(&self, tone: Option<Tone>, id: Option<&str>) -> Option<Value> {
        let light = self.selected_id(Tone::Light);
        let dark = self.selected_id(Tone::Dark);
        let current: &str = match tone {
            Some(Tone::Light) => &light,
            Some(Tone::Dark) => &dark,
            None if light == dark => &light,
            None => "",
        };
        let published = self
            .custom
            .iter()
            .map(|d| {
                json!({
                    "id": d.key(), "name": d.name, "appearance":d.appearance,
                    "paired":d.alternate.is_some(), "hasCss":false, "hasBackground":false,
                })
            })
            .collect::<Vec<_>>();
        let mut result = json!({
            "current":current,
            "appearance":self.mode, "resolvedAppearance":tone,
            "selection":{"light":light,"dark":dark},
            "builtIn":BUILT_INS.map(|(name, ..)| built_in_id(name)),
            "published":published,
            "sidebarRowLayout": if self.rows.is_stock() {
                json!({
                    "top":["projectIcon","projectName","spacer","time"],
                    "middle":["title"],
                    "bottom":["branch:wide","spacer","agents"],
                    "hidden":["environment:wide","terminals","subagents","pullRequest","issues"]
                })
            } else { json!(self.rows) },
            "usesDefaultSidebarRows":self.rows.is_stock(),
        });
        if let Some(id) = id {
            result["theme"] = self.lookup(id)?.export();
        }
        Some(result)
    }
}
