use super::Shortcut;
use gpui::{Action, App, KeyBinding, KeyContext, Modifiers};
use serde::Serialize;

#[derive(Clone, Copy, PartialEq, Eq, Action, Serialize)]
#[action(no_json)]
#[serde(rename_all = "camelCase")]
pub(in crate::shell) enum BrowserCommand {
    Toggle,
    Refresh,
    FocusUrl,
    ZoomIn,
    ZoomOut,
    ResetZoom,
    Find,
}

impl BrowserCommand {
    pub(in crate::shell) const ALL: [Self; 7] = [
        Self::Toggle,
        Self::Refresh,
        Self::FocusUrl,
        Self::ZoomIn,
        Self::ZoomOut,
        Self::ResetZoom,
        Self::Find,
    ];

    fn definition(self) -> (&'static str, &'static str, &'static [&'static str]) {
        match self {
            Self::Toggle => (
                "preview.toggle",
                "Show or hide browser preview",
                &["secondary-shift-j"],
            ),
            Self::Refresh => (
                "preview.refresh",
                "Refresh browser preview",
                &["secondary-r"],
            ),
            Self::FocusUrl => (
                "preview.focusUrl",
                "Focus browser address",
                &["secondary-l"],
            ),
            Self::ZoomIn => (
                "preview.zoomIn",
                "Zoom in on browser preview",
                &["secondary-=", "secondary-+"],
            ),
            Self::ZoomOut => (
                "preview.zoomOut",
                "Zoom out of browser preview",
                &["secondary--"],
            ),
            Self::ResetZoom => ("preview.resetZoom", "Reset browser zoom", &["secondary-0"]),
            Self::Find => ("preview.find", "Find on browser page", &["secondary-f"]),
        }
    }

    pub(in crate::shell) fn label(self) -> &'static str {
        self.definition().1
    }
}

pub(super) fn extend(commands: &mut Vec<Shortcut>) {
    commands.extend(BrowserCommand::ALL.map(|action| {
        let (command, what, keys) = action.definition();
        Shortcut {
            command,
            what,
            section: "Tools",
            keys: keys.to_vec(),
            action: Box::new(action),
        }
    }));
}

#[derive(Serialize)]
pub(in crate::shell) struct BrowserBinding {
    command: BrowserCommand,
    key: String,
    #[serde(flatten)]
    modifiers: Modifiers,
}

fn active(binding: &KeyBinding) -> bool {
    binding.predicate().is_none_or(|predicate| {
        let focus = KeyContext::parse("BrowserPreview").expect("static browser focus context");
        predicate.depth_of(&[focus]).is_some()
    })
}

// Only Toggle belongs in both the GPUI window and the separate WebKit window.
pub(super) fn overlap(a: &KeyBinding, b: &KeyBinding) -> Option<bool> {
    let first = a.action().as_any().downcast_ref::<BrowserCommand>();
    let second = b.action().as_any().downcast_ref::<BrowserCommand>();
    if [first, second]
        .into_iter()
        .flatten()
        .any(|action| *action != BrowserCommand::Toggle)
    {
        Some(first.is_some() && second.is_some() && active(a) && active(b))
    } else {
        None
    }
}

pub(in crate::shell) fn bindings(cx: &App) -> Vec<BrowserBinding> {
    cx.key_bindings()
        .borrow()
        .bindings()
        .rev()
        .filter_map(|binding| {
            let command = *binding.action().as_any().downcast_ref::<BrowserCommand>()?;
            let key = binding.keystrokes().first()?;
            active(binding).then(|| BrowserBinding {
                command,
                key: key.key().to_owned(),
                modifiers: *key.modifiers(),
            })
        })
        .collect()
}
