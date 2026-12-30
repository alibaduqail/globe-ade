//! Device preferences are independent of the gradients saved with projects.
use super::{Id, Layout};
use serde::{Deserialize, Serialize};

mod description;
mod file;
pub use file::read_bytes;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    System,
    Light,
    #[default]
    Dark,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tone {
    Light,
    #[default]
    Dark,
}

impl Mode {
    pub fn next(self) -> Self {
        match self {
            Self::System => Self::Light,
            Self::Light => Self::Dark,
            Self::Dark => Self::System,
        }
    }

    pub fn resolve(self, system: Tone) -> Tone {
        match self {
            Self::System => system,
            Self::Light => Tone::Light,
            Self::Dark => Tone::Dark,
        }
    }
}

impl Tone {
    pub fn other(self) -> Self {
        match self {
            Self::Dark => Self::Light,
            Self::Light => Self::Dark,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Color(pub u32);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Syntax {
    pub keyword: Option<Color>,
    pub string: Option<Color>,
    pub number: Option<Color>,
    pub r#type: Option<Color>,
    pub function: Option<Color>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Colors {
    pub canvas: Color,
    pub accent: Option<Color>,
    pub text: Option<Color>,
    pub text_muted: Option<Color>,
    pub error: Option<Color>,
    pub warning: Option<Color>,
    pub surface_raised: Option<Color>,
    pub sidebar: Option<Color>,
    pub message_surface: Option<Color>,
    pub code_background: Option<Color>,
    #[serde(default)]
    pub syntax: Syntax,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Design {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Id>,
    pub name: String,
    pub appearance: Tone,
    pub colors: Colors,
    pub alternate: Option<Colors>,
}

impl Design {
    pub fn key(&self) -> String {
        self.id.as_ref().map(|id| id.0.clone()).unwrap_or_else(|| {
            let id = uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, self.name.as_bytes());
            format!("local-{id}")
        })
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        if self.name.trim().is_empty()
            || self.name.encode_utf16().count() > 48
            || self.name.chars().any(char::is_control)
        {
            return Err("Give the theme a name of up to 48 characters.");
        }
        for tone in [Tone::Light, Tone::Dark] {
            if let Some(colors) = self.for_tone(tone)
                && (colors.canvas.luminance() < 0.179) != (tone == Tone::Dark)
            {
                return Err("Choose a canvas that matches the light or dark appearance.");
            }
        }
        Ok(())
    }

    pub fn for_tone(&self, tone: Tone) -> Option<Colors> {
        if self.appearance == tone {
            Some(self.colors)
        } else {
            self.alternate
        }
    }
}

pub const ORBIT: &str = "Globe";

pub fn built_in_id(name: &str) -> String {
    if name == ORBIT {
        "t3-code".to_owned()
    } else {
        name.to_ascii_lowercase().replace(' ', "-")
    }
}

// Canvas and accent from the corresponding light and dark T3 palettes.
pub const BUILT_INS: [(&str, Colors, Colors); 6] = [
    (ORBIT, globe(0xfcfcfc), globe(0x0c0c0e)),
    (
        "T3 Chat",
        colors(0xfdf7fd, 0xdb2777),
        colors(0x1f1a24, 0xa3004c),
    ),
    (
        "Grove",
        colors(0xf3f7f4, 0x1b7d50),
        colors(0x1b2821, 0x69d69a),
    ),
    (
        "Ocean",
        colors(0xf5f7f8, 0x2672af),
        colors(0x17212b, 0x70b9ee),
    ),
    (
        "Ember",
        colors(0xf9f7f5, 0xae552a),
        colors(0x291e1a, 0xf09a64),
    ),
    (
        "Iris",
        colors(0xf8f7f9, 0x7253b9),
        colors(0x1d1929, 0x9d7df2),
    ),
];

const fn colors(canvas: u32, accent: u32) -> Colors {
    Colors {
        accent: Some(Color(accent)),
        ..globe(canvas)
    }
}

const fn globe(canvas: u32) -> Colors {
    Colors {
        canvas: Color(canvas),
        accent: None,
        text: None,
        text_muted: None,
        error: None,
        warning: None,
        surface_raised: None,
        sidebar: None,
        message_surface: None,
        code_background: None,
        syntax: Syntax {
            keyword: None,
            string: None,
            number: None,
            r#type: None,
            function: None,
        },
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub mode: Mode,
    #[serde(rename = "sidebarRowLayout", skip_serializing_if = "Layout::is_stock")]
    pub rows: Layout,
    light: String,
    dark: String,
    pub custom: Vec<Design>,
    pub text_font: Option<String>,
    pub code_font: Option<String>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            mode: Mode::default(),
            rows: Layout::default(),
            light: ORBIT.into(),
            dark: ORBIT.into(),
            custom: vec![],
            text_font: None,
            code_font: None,
        }
    }
}

impl Preferences {
    pub fn install(
        &mut self,
        mut design: Design,
        replaces: Option<&str>,
    ) -> Result<(), &'static str> {
        design.validate()?;
        if let Some(old) = replaces
            && let Some(previous) = self.custom.iter().find(|c| c.name == old)
            && design.id.is_none()
        {
            design.id = Some(Id(previous.key()));
        }
        let id = design.key();
        if BUILT_INS
            .iter()
            .any(|(name, _, _)| name.eq_ignore_ascii_case(&design.name) || built_in_id(name) == id)
            || self.custom.iter().any(|c| {
                Some(c.name.as_str()) != replaces
                    && (c.name.eq_ignore_ascii_case(&design.name) || c.key() == id)
            })
        {
            return Err("That name is in use. Choose another name.");
        }
        if let Some(old) = replaces {
            let Some(entry) = self.custom.iter_mut().find(|c| c.name == old) else {
                return Err("That theme was removed.");
            };
            for name in [&mut self.light, &mut self.dark] {
                if name == old {
                    name.clone_from(&design.name);
                }
            }
            *entry = design;
        } else if self.custom.len() < 64 {
            self.custom.push(design);
        } else {
            return Err("Remove an unused theme before adding another.");
        }
        Ok(())
    }

    pub fn remove(&mut self, name: &str) {
        self.custom.retain(|theme| theme.name != name);
        for selected in [&mut self.light, &mut self.dark] {
            if selected == name {
                *selected = ORBIT.to_owned();
            }
        }
    }

    pub fn select(&mut self, tone: Tone, name: &str) {
        match tone {
            Tone::Light => self.light = name.to_owned(),
            Tone::Dark => self.dark = name.to_owned(),
        }
        if self.mode != Mode::System {
            self.mode = match tone {
                Tone::Light => Mode::Light,
                Tone::Dark => Mode::Dark,
            };
        }
    }

    pub fn selected(&self, tone: Tone) -> &str {
        match tone {
            Tone::Light => &self.light,
            Tone::Dark => &self.dark,
        }
    }

    pub fn current(&self, system: Tone) -> Colors {
        self.colors_for(self.mode.resolve(system))
    }

    pub fn colors_for(&self, tone: Tone) -> Colors {
        let selected = self.selected(tone);
        if let Some(colors) = self
            .custom
            .iter()
            .find(|c| c.name == selected)
            .and_then(|c| c.for_tone(tone))
        {
            return colors;
        }
        let (_, light, dark) = BUILT_INS
            .iter()
            .find(|(name, _, _)| *name == selected)
            .unwrap_or(&BUILT_INS[0]);
        match tone {
            Tone::Light => *light,
            Tone::Dark => *dark,
        }
    }
}
