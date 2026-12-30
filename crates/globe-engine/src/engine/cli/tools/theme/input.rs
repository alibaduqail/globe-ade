use super::Layout;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};

pub const ROLES: [&str; 10] = [
    "canvas",
    "accent",
    "text",
    "textMuted",
    "error",
    "warning",
    "surfaceRaised",
    "sidebar",
    "messageSurface",
    "codeBackground",
];
pub const TOKENS: [&str; 5] = ["keyword", "string", "number", "type", "function"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Id(pub String);

impl TryFrom<String> for Id {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.is_empty()
            || value.len() > 48
            || value.starts_with('-')
            || matches!(value.as_str(), "light" | "dark" | "system")
            || !value
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err("Use a theme ID from t3_theme_read or a new lowercase slug.");
        }
        Ok(Self(value))
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase", try_from = "String")]
pub enum Appearance {
    System,
    Light,
    Dark,
}

impl TryFrom<String> for Appearance {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        match value.as_str() {
            "system" => Ok(Self::System),
            "light" => Ok(Self::Light),
            "dark" => Ok(Self::Dark),
            _ => Err("Choose system, light or dark."),
        }
    }
}

type Arguments = Map<String, Value>;

fn take<T: DeserializeOwned>(args: &mut Arguments, key: &str) -> Result<Option<T>, &'static str> {
    args.remove(key)
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| "Invalid theme argument. See t3_theme_read.")
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", try_from = "Arguments")]
pub struct Read {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme_id: Option<Id>,
}

impl TryFrom<Arguments> for Read {
    type Error = &'static str;

    fn try_from(mut args: Arguments) -> Result<Self, Self::Error> {
        let theme_id = take(&mut args, "themeId")?;
        if !args.is_empty() {
            return Err("Only themeId can be supplied to t3_theme_read.");
        }
        Ok(Self { theme_id })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", try_from = "Arguments")]
pub struct Set {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme_id: Option<Id>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<File>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub appearance: Option<Appearance>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sidebar_row_layout: Option<Layout>,
}

impl TryFrom<Arguments> for Set {
    type Error = &'static str;

    fn try_from(mut args: Arguments) -> Result<Self, Self::Error> {
        let request = Self {
            theme_id: take(&mut args, "themeId")?,
            theme: take(&mut args, "theme")?,
            appearance: take(&mut args, "appearance")?,
            sidebar_row_layout: take(&mut args, "sidebarRowLayout")?,
        };
        if !args.is_empty()
            || (request.theme_id.is_none()
                && (request.theme.is_some()
                    || (request.appearance.is_none() && request.sidebar_row_layout.is_none())))
        {
            return Err("Give themeId, appearance or sidebarRowLayout. A theme needs a themeId.");
        }
        Ok(request)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(try_from = "Value")]
pub struct File(pub Value);

fn color(value: &Value) -> bool {
    value
        .as_str()
        .and_then(|v| v.strip_prefix('#'))
        .is_some_and(|v| matches!(v.len(), 3 | 6) && v.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn colors(value: &Value) -> bool {
    value.as_object().is_some_and(|roles| {
        !roles.is_empty()
            && roles
                .iter()
                .all(|(role, v)| ROLES.contains(&role.as_str()) && color(v))
    })
}

fn syntax(value: &Value) -> bool {
    value.as_object().is_some_and(|tokens| {
        !tokens.is_empty()
            && tokens.iter().all(|(name, style)| {
                TOKENS.contains(&name.as_str())
                    && style
                        .as_object()
                        .is_some_and(|v| v.len() == 1 && color(&style["color"]))
            })
    })
}

impl TryFrom<Value> for File {
    type Error = &'static str;

    fn try_from(file: Value) -> Result<Self, Self::Error> {
        const INVALID: &str = "Use a named light or dark native theme with opaque hex colors.";
        let fields = file.as_object().ok_or(INVALID)?;
        let other = match file["appearance"].as_str() {
            Some("light") => "dark",
            Some("dark") => "light",
            _ => return Err(INVALID),
        };
        let valid = fields.iter().all(|(key, v)| match key.as_str() {
            "name" => v.as_str().is_some_and(|s| {
                !s.is_empty()
                    && s.trim() == s
                    && s.encode_utf16().count() <= 48
                    && !s.chars().any(|ch| {
                        ch.is_control()
                            || matches!(ch,
                    '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}')
                    })
            }),
            "appearance" => true,
            "version" => v == 1,
            "canvas" | "accent" => color(v),
            "colors" => colors(v),
            "variants" => v
                .as_object()
                .is_some_and(|map| map.len() == 1 && colors(&v[other])),
            "syntax" => v.as_object().is_some_and(|map| {
                !map.is_empty()
                    && map.iter().all(|(tone, styles)| {
                        (file["appearance"] == *tone
                            || (tone == other && fields.contains_key("variants")))
                            && syntax(styles)
                    })
            }),
            _ => false,
        });
        if !valid
            || !fields.contains_key("name")
            || !["canvas", "accent", "colors"]
                .iter()
                .any(|&k| fields.contains_key(k))
        {
            return Err(INVALID);
        }
        Ok(Self(file))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_row_change_places_each_item_once_or_resets_the_layout() {
        let rows = json!({
            "top":["projectIcon", "projectName", "spacer", "time"],
            "middle":["title:wrap"],
            "bottom":["branch:compact", "spacer", "pullRequest", "issues", "agents"],
            "hidden":["environment:wide", "terminals", "subagents"],
            "keep":["middle","bottom"]
        });
        for input in [
            json!({"sidebarRowLayout":{}}),
            json!({"sidebarRowLayout":rows}),
            json!({"themeId":"ocean","appearance":"system","sidebarRowLayout":rows}),
        ] {
            let request = serde_json::from_value::<Set>(input.clone()).unwrap();
            assert_eq!(serde_json::to_value(request).unwrap(), input);
        }
        for (line, replacement) in [
            ("extra", json!([])),
            ("top", json!(["projectIcon", "time"])),
            ("middle", json!(["title", "branch:wide"])),
            ("middle", json!(["title", "title:truncate"])),
            ("middle", json!(["title:compact"])),
            ("middle", json!(["title", "unknown"])),
            (
                "middle",
                json!(["title", "spacer", "spacer", "spacer", "spacer", "spacer"]),
            ),
            (
                "hidden",
                json!(["environment:wide", "terminals", "subagents", "spacer"]),
            ),
            ("keep", json!(["middle"])),
            ("keep", json!(["bottom", "bottom"])),
        ] {
            let mut bad = rows.clone();
            bad[line] = replacement;
            assert!(
                serde_json::from_value::<Set>(json!({"sidebarRowLayout":bad})).is_err(),
                "{bad}"
            );
        }
        let mut hidden = rows;
        hidden["middle"] = json!([]);
        hidden["hidden"]
            .as_array_mut()
            .unwrap()
            .push(json!("title"));
        assert!(serde_json::from_value::<Set>(json!({"sidebarRowLayout":hidden})).is_err());
    }

    #[test]
    fn only_native_palettes_and_the_current_thread_can_be_requested() {
        let legitimate = json!({
            "themeId":"late-night", "appearance":"system",
            "theme":{"name":"Late night","appearance":"dark","canvas":"#040904","accent":"#6f9",
                "variants":{"light":{"canvas":"#fbfffb"}},
                "syntax":{"dark":{"keyword":{"color":"#21cd57"}}}}
        });
        let request = serde_json::from_value::<Set>(legitimate.clone()).unwrap();
        assert_eq!(serde_json::to_value(request).unwrap(), legitimate);
        for extra in [
            json!({"threadId":"another"}),
            json!({"environmentId":"remote"}),
            json!({"approved":true}),
            json!({"reviewId":"pretend-this-was-reviewed"}),
            json!({"path":"/tmp/other"}),
        ] {
            assert!(serde_json::from_value::<Read>(extra.clone()).is_err());
            let mut input = legitimate.clone();
            input
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            assert!(serde_json::from_value::<Set>(input).is_err());
        }
        for invalid in [json!([]), json!(["grove"]), json!({"themeId":null})] {
            assert!(serde_json::from_value::<Read>(invalid).is_err());
        }
        for invalid in [
            json!({}),
            json!({"themeId":"../escape"}),
            json!({"themeId":"light"}),
            json!({"appearance":"auto"}),
            json!({"appearance":{"dark":null}}),
            json!({"themeId":"grove","appearance":{"light":null}}),
            json!({"theme":legitimate["theme"]}),
            json!({"themeId":"late-night","theme":null}),
        ] {
            assert!(
                serde_json::from_value::<Set>(invalid.clone()).is_err(),
                "{invalid}"
            );
        }
        for (path, value) in [
            ("/theme/css", json!("body{}")),
            ("/theme/background", json!("/tmp/image.png")),
            ("/theme/include", json!("file:///tmp/other")),
            (
                "/theme/variants/light/canvas",
                json!("url(https://example.invalid)"),
            ),
            ("/theme/syntax/dark/keyword/color", json!("<script>")),
            ("/theme/name", json!("Safe\u{202e}hidden")),
        ] {
            let mut input = legitimate.clone();
            let (parent, key) = path.rsplit_once('/').unwrap();
            input.pointer_mut(parent).unwrap()[key] = value;
            assert!(serde_json::from_value::<Set>(input).is_err(), "{path}");
        }
    }
}
