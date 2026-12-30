//! Derive the widget colors once per palette change, never per glyph or frame.
use super::{
    Theme,
    appearance::{Color, Colors, Tone},
};
use gpui::{Rgba, rgb};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Role {
    Strong,
    Text,
    Muted,
    Faint,
    Card,
    Sunken,
    Raised,
    OnAccent,
    Bubble,
    Danger,
    Warning,
    Good,
    Added,
    Removed,
    FoundHere,
    Floating,
    Link,
    CodeWord,
    CodeText,
    CodeNumber,
    CodeType,
    CodeCall,
    SideMuted,
    Sidebar,
    SideSelected,
    Count,
}

pub(crate) struct Paint {
    pub tone: Tone,
    pub source: Colors,
    pub accent: Rgba,
    colors: [Rgba; Role::Count as usize],
}

impl Paint {
    pub fn get(&self, role: Role) -> Rgba {
        self.colors[role as usize]
    }

    pub fn new(tone: Tone, source: Colors, project: Theme, contrast: bool) -> Self {
        use Role::*;
        let light = tone == Tone::Light;
        let pair = |day, night| rgb(if light { day } else { night });
        let ink = pair(0, 0xffffff);
        let paper = pair(0xffffff, 0);
        // Selection on top of a surface can be as dark (or light) as the ink.
        let selection = ink.opacity(if contrast { 0.225 } else { 0.15 });
        let least = if contrast { 5.1 } else { 4.6 };
        let surface = |color| adjust(color, paper, |bg| ratio(bg.blend(selection), ink) >= least);
        let canvas = surface(rgb(source.canvas.0));
        let accent = source
            .accent
            .map(|c| rgb(c.0))
            .unwrap_or_else(|| project.accent(tone));
        let tint = |amount| surface(canvas.blend(ink.opacity(amount)));
        let ground = |custom: Option<Color>, fallback: Rgba| {
            custom.map(|c| surface(rgb(c.0))).unwrap_or(fallback)
        };
        let sidebar = ground(source.sidebar, tint(0.035));
        let raised = ground(source.surface_raised, tint(0.045));
        let code = ground(source.code_background, tint(0.018));
        let floating = tint(0.065);
        let bubble = ground(
            source.message_surface,
            surface(canvas.blend(accent.opacity(0.10))),
        );
        let selected = surface(sidebar.blend(ink.opacity(0.08)));
        let surfaces = [sidebar, raised, code, floating, bubble, selected, canvas];
        let hardest = surfaces
            .into_iter()
            .min_by(|a, b| ratio(*a, ink).total_cmp(&ratio(*b, ink)))
            .unwrap_or(canvas)
            .blend(selection);
        let readable = |chosen: Option<Color>, fallback: Rgba| {
            let color = chosen.map(|c| rgb(c.0)).unwrap_or(fallback);
            adjust(color, ink, |fg| ratio(fg, hardest) >= least)
        };
        let mut colors = [canvas; Count as usize];
        colors[Sunken as usize] = code;
        colors[Raised as usize] = raised;
        colors[Sidebar as usize] = sidebar;
        colors[SideSelected as usize] = selected;
        colors[Floating as usize] = floating;
        colors[Bubble as usize] = bubble;
        colors[Strong as usize] = if contrast {
            ink
        } else {
            readable(source.text, pair(0x16161a, 0xf4f4f5))
        };
        colors[Text as usize] = readable(source.text, pair(0x27272a, 0xe2e2e5));
        colors[Muted as usize] = readable(source.text_muted, pair(0x565661, 0xbcbcc5));
        colors[SideMuted as usize] = colors[Muted as usize];
        colors[Faint as usize] = readable(source.text_muted, pair(0x626270, 0xa6a6ad));
        colors[Danger as usize] = readable(source.error, pair(0x9e2a23, 0xffafa8));
        colors[Warning as usize] = readable(source.warning, pair(0x7d4907, 0xf0ce84));
        colors[Good as usize] = readable(None, pair(0x116438, 0x9fe3bd));
        colors[Added as usize] = readable(None, pair(0x134e9b, 0x9cc4ff));
        colors[Removed as usize] = readable(None, pair(0x843807, 0xffb87a));
        colors[FoundHere as usize] = pair(0xffce67, 0x8a4b00);
        colors[Link as usize] = readable(source.accent, pair(0x184f9d, 0x8ebcff));
        colors[CodeWord as usize] = readable(source.syntax.keyword, pair(0x712f98, 0xc9adff));
        colors[CodeText as usize] = readable(source.syntax.string, pair(0x13613c, 0xa9d8a0));
        colors[CodeNumber as usize] = readable(source.syntax.number, pair(0x8f4009, 0xf2bd8b));
        colors[CodeType as usize] = readable(source.syntax.r#type, pair(0x00616b, 0x86d3e0));
        colors[CodeCall as usize] = readable(source.syntax.function, pair(0x1b4f97, 0x9fc3ff));
        colors[OnAccent as usize] = pair(0xffffff, 0);
        let accent = readable(None, accent);
        Self {
            tone,
            source,
            accent,
            colors,
        }
    }
}

fn ratio(a: Rgba, b: Rgba) -> f64 {
    let light = |color| Color(u32::from(color) >> 8).luminance();
    let (a, b) = (light(a), light(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

fn adjust(color: Rgba, towards: Rgba, readable: impl Fn(Rgba) -> bool) -> Rgba {
    if readable(color) {
        return color;
    }
    let (mut low, mut high) = (0., 1.);
    for _ in 0..8 {
        let mid = (low + high) / 2.;
        if readable(color.blend(towards.opacity(mid))) {
            high = mid;
        } else {
            low = mid;
        }
    }
    color.blend(towards.opacity(high))
}
