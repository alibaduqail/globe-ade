use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Action {
    Status,
    List,
    Snapshot,
    Screenshot,
    Back,
    Forward,
    Reload,
    Close {},
    Dialog {
        dialog_id: String,
        accept: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        prompt_text: Option<String>,
    },
    RecordingStart,
    RecordingStop,
    Open {
        url: String,
        reuse_existing_tab: Option<bool>,
    },
    Navigate {
        url: String,
    },
    Click {
        r#ref: String,
    },
    Fill {
        r#ref: String,
        text: String,
    },
    SetAppearance {
        color_scheme: String,
    },
    Resize(Size),
    Act(Interaction),
    Evaluate {
        expression: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        await_promise: Option<bool>,
    },
    WaitFor {
        #[serde(skip_serializing_if = "Option::is_none")]
        locator: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        url_includes: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        timeout_ms: Option<u16>,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "lowercase", deny_unknown_fields)]
pub enum Size {
    Fill,
    Freeform {
        width: u16,
        height: u16,
    },
    Preset {
        preset: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        orientation: Option<String>,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Gesture {
    Click,
    Type,
    Hover,
    Select,
    Press,
    Drag,
    Scroll,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Interaction {
    action: Gesture,
    #[serde(skip_serializing_if = "Option::is_none")]
    locator: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    x: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    y: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    clear: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    modifiers: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    values: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    delta_x: Option<i16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    delta_y: Option<i16>,
}

fn reference(id: &str) -> bool {
    (1..=80).contains(&id.len()) && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
}

fn locator(id: &str) -> bool {
    reference(id.strip_prefix("aria-ref=").unwrap_or(id))
}

impl Interaction {
    fn valid(&self) -> bool {
        if self.x.is_some() != self.y.is_some()
            || (self.x.is_some() && self.locator.is_some())
            || self.locator.as_deref().is_some_and(|id| !locator(id))
            || self.text.as_ref().is_some_and(|text| text.len() > 8192)
        {
            return false;
        }
        let targeted = self.locator.is_some() || self.x.is_some();
        match self.action {
            Gesture::Click | Gesture::Hover => targeted,
            Gesture::Type => self.text.is_some(),
            Gesture::Press => {
                matches!(
                    self.key.as_deref(),
                    Some(
                        "Enter"
                            | "Escape"
                            | "Tab"
                            | "Space"
                            | " "
                            | "ArrowDown"
                            | "ArrowUp"
                            | "ArrowLeft"
                            | "ArrowRight"
                            | "Home"
                            | "End"
                            | "Backspace"
                            | "Delete"
                    )
                ) && self
                    .modifiers
                    .as_ref()
                    .is_none_or(|mods| mods.is_empty() || mods == &["Shift"])
            }
            Gesture::Scroll => {
                self.delta_x.unwrap_or_default() != 0 || self.delta_y.unwrap_or_default() != 0
            }
            Gesture::Select => {
                targeted
                    && self.values.as_ref().is_some_and(|values| {
                        (1..=64).contains(&values.len()) && values.iter().all(|v| v.len() <= 512)
                    })
            }
            Gesture::Drag => {
                !targeted
                    && self.source.as_deref().is_some_and(locator)
                    && self.target.as_deref().is_some_and(locator)
            }
        }
    }
}

impl Action {
    /// The GTK companion grants a view of one document. It accepts scrolling
    /// the viewport, never targeting or editing an element in that document.
    #[cfg(any(target_os = "linux", test))]
    pub fn supported_on_linux(&self) -> bool {
        matches!(
            self,
            Self::Open { .. }
                | Self::Status
                | Self::List
                | Self::Snapshot
                | Self::Screenshot
                | Self::Resize(_)
                | Self::Act(Interaction {
                    action: Gesture::Scroll,
                    locator: None,
                    x: None,
                    y: None,
                    text: None,
                    clear: None,
                    key: None,
                    modifiers: None,
                    values: None,
                    source: None,
                    target: None,
                    delta_x: _,
                    delta_y: _,
                })
        )
    }

    pub(super) fn read_only(&self) -> bool {
        matches!(
            self,
            Self::Status | Self::List | Self::Snapshot | Self::Screenshot | Self::WaitFor { .. }
        )
    }

    pub fn parse(mut value: Value) -> Result<(Self, Option<String>), &'static str> {
        let tab = value.as_object_mut().and_then(|obj| obj.remove("tabId"));
        let tab = match tab {
            Some(Value::String(id)) => Some(
                Uuid::try_parse(&id)
                    .map_err(|_| "Choose a valid browser tab.")?
                    .to_string(),
            ),
            None | Some(Value::Null) => None,
            Some(_) => return Err("Choose a valid browser tab."),
        };
        let action =
            serde_json::from_value::<Self>(value).map_err(|_| "Unsupported browser action.")?;
        let target_valid = match action {
            Self::Open { .. } => tab.is_none(),
            Self::Close {} | Self::Dialog { .. } | Self::Evaluate { .. } => tab.is_some(),
            _ => true,
        };
        if !target_valid || !action.valid() {
            return Err("Invalid browser arguments.");
        }
        Ok((action, tab))
    }

    fn valid(&self) -> bool {
        match self {
            Self::Status
            | Self::List
            | Self::Snapshot
            | Self::Screenshot
            | Self::Back
            | Self::Forward
            | Self::Reload
            | Self::Close {}
            | Self::RecordingStart
            | Self::RecordingStop => true,
            Self::Dialog {
                dialog_id,
                accept,
                prompt_text,
            } => {
                dialog_id.len() == 36
                    && Uuid::try_parse(dialog_id).is_ok()
                    && prompt_text
                        .as_ref()
                        .is_none_or(|text| *accept && text.len() <= 8192)
            }
            Self::Open { url, .. } => {
                let host = url
                    .strip_prefix("https://")
                    .or_else(|| url.strip_prefix("http://"))
                    .and_then(|rest| rest.split(['/', '?', '#']).next());
                url.len() <= 2048
                    && url.bytes().all(|b| b.is_ascii_graphic() && b != b'\\')
                    && host.is_some_and(|host| !host.is_empty() && !host.contains('@'))
            }
            Self::Navigate { url } => {
                (1..=8192).contains(&url.len()) && !url.chars().any(char::is_control)
            }
            Self::Click { r#ref } => reference(r#ref),
            Self::Fill { r#ref, text } => reference(r#ref) && text.len() <= 8192,
            Self::SetAppearance { color_scheme } => {
                matches!(color_scheme.as_str(), "system" | "dark" | "light")
            }
            Self::Resize(Size::Fill) => true,
            Self::Resize(Size::Freeform { width, height }) => {
                (240..=4096).contains(width) && (240..=4096).contains(height)
            }
            Self::Resize(Size::Preset {
                preset,
                orientation,
            }) => {
                matches!(preset.as_str(), "phone" | "tablet")
                    && matches!(
                        orientation.as_deref(),
                        None | Some("portrait" | "landscape")
                    )
            }
            Self::Act(gesture) => gesture.valid(),
            Self::Evaluate { expression, .. } => {
                expression.len() <= 64_000
                    && !expression.trim().is_empty()
                    && !expression
                        .chars()
                        .any(|c| c != '\r' && globe_core::readable::hidden(c))
            }
            Self::WaitFor {
                locator: element,
                text,
                url_includes,
                timeout_ms,
            } => {
                let condition = |s: &String| !s.trim().is_empty() && s.len() <= 4096;
                (element.is_some() || text.is_some() || url_includes.is_some())
                    && element.as_deref().is_none_or(locator)
                    && text.as_ref().is_none_or(condition)
                    && url_includes.as_ref().is_none_or(condition)
                    && timeout_ms.is_none_or(|ms| (1..=9000).contains(&ms))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn linux_grants_allow_viewport_changes_but_no_page_edits_or_targeted_gestures() {
        let allowed = |value| Action::parse(value).unwrap().0.supported_on_linux();
        for value in [
            json!({"kind":"open","url":"https://example.test"}),
            json!({"kind":"status"}),
            json!({"kind":"list"}),
            json!({"kind":"snapshot"}),
            json!({"kind":"screenshot"}),
            json!({"kind":"resize","mode":"preset","preset":"phone"}),
            json!({"kind":"act","action":"scroll","deltaY":140}),
        ] {
            assert!(allowed(value));
        }
        for value in [
            json!({"kind":"act","action":"scroll","deltaY":50,"locator":"A"}),
            json!({"kind":"act","action":"scroll","deltaX":10,"x":1,"y":2}),
            json!({"kind":"act","action":"scroll","deltaY":10,"text":"hidden"}),
            json!({"kind":"act","action":"press","key":"Enter"}),
            json!({"kind":"evaluate","tabId":Uuid::new_v4(),"expression":"document.title"}),
            json!({"kind":"navigate","url":"https://example.test"}),
            json!({"kind":"recording_start"}),
            json!({"kind":"close","tabId":Uuid::new_v4()}),
        ] {
            assert!(!allowed(value));
        }
    }

    #[test]
    fn preview_evaluation_binds_the_exact_expression_and_requires_a_tab_and_write_access() {
        let id = "ad04ac0c-32e5-41aa-8f26-70e71ea4175d";
        let input = json!({"kind":"evaluate","tabId":id,
            "expression":"\n  document.title\n", "awaitPromise":false});
        let (action, tab) = Action::parse(input.clone()).unwrap();
        assert!(!action.read_only());
        assert_eq!(tab.as_deref(), Some(id));
        let saved = serde_json::to_value(action).unwrap();
        assert_eq!(saved["expression"], input["expression"]);
        assert_eq!(saved["awaitPromise"], false);
        for invalid in [
            json!({"kind":"evaluate","expression":"1"}),
            json!({"kind":"evaluate","tabId":id,"expression":"\n \t"}),
            json!({"kind":"evaluate","tabId":id,"expression":"\u{202e}true"}),
            json!({"kind":"evaluate","tabId":id,"expression":"1","approved":true}),
            json!({"kind":"evaluate","tabId":id,"expression":"é".repeat(32_001)}),
        ] {
            assert!(Action::parse(invalid).is_err());
        }
    }
}
