use super::{Origin, Screen, TerminalPane};
use crate::live::OpenFile;
use globe_core::readable::visible;
use gpui::{App, Pixels, Point, PromptLevel, WeakEntity, Window};
use std::sync::LazyLock;

#[derive(Clone)]
enum Destination {
    Web,
    File(WeakEntity<TerminalPane>, OpenFile),
}

#[derive(Clone)]
pub(super) struct Link {
    pub address: String,
    to: Destination,
    confirm: bool,
}

impl Screen {
    pub(super) fn link_at(&self, point: Point<Pixels>, cx: &App) -> Option<Link> {
        if matches!(self.origin, Origin::Remote(_)) {
            return None;
        }
        let (address, hidden) = self.terminal.read(cx).link_at(point)?;
        if address.contains(char::is_control) || visible(&address) != address {
            return None;
        }
        if let Some((scheme, rest)) = address.split_once("://")
            && (scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
        {
            let url = url::Url::parse(&address).ok()?;
            let host = rest.split(['/', '?', '#']).next()?;
            if host.is_empty() || !url.has_host() || address.contains('\\') {
                return None;
            }
            let confirm =
                hidden || !host.is_ascii() || host.contains(['@', '%']) || host.contains("xn--");
            return Some(Link {
                address,
                to: Destination::Web,
                confirm,
            });
        }
        let Origin::Tab(pane) = &self.origin else {
            return None;
        };
        let pane_ref = pane.upgrade()?;
        let tab = pane_ref
            .read(cx)
            .tabs()
            .find(|tab| tab.screen() == Some(&self.terminal))?;
        let file = OpenFile::from_link(&address, &tab.cwd)?;
        Some(Link {
            address,
            to: Destination::File(pane.clone(), file),
            confirm: hidden,
        })
    }
}

impl Link {
    fn follow(&self, cx: &mut App) {
        match &self.to {
            Destination::Web => cx.open_url(&self.address),
            Destination::File(pane, file) => {
                let _ = pane.update(cx, |_, cx| cx.emit(file.clone()));
            }
        }
    }

    pub(super) fn open(&self, window: &mut Window, cx: &mut App) {
        if !self.confirm {
            self.follow(cx);
            return;
        }
        let link = self.clone();
        let choice = window.prompt(
            PromptLevel::Warning,
            "Check where this link goes before you open it.",
            Some(&self.address),
            &["Open link", "Cancel"],
            cx,
        );
        cx.spawn(async move |cx| {
            if choice.await == Ok(0) {
                cx.update(|cx| link.follow(cx));
            }
        })
        .detach();
    }
}

pub(super) fn file_around(text: &str, end: usize) -> Option<String> {
    static TOKEN: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r#""([^"]+)"|'([^']+)'|`([^`]+)`|([^\s<>"'`|{}\\]+)"#)
            .expect("valid terminal file token pattern")
    });
    let hit = TOKEN.captures_iter(text).find_map(|groups| {
        let part = groups.iter().skip(1).flatten().next()?;
        (part.start() < end && end <= part.end()).then_some(part)
    })?;
    let path = hit
        .as_str()
        .trim_end_matches(['.', ',', ';', ':', '!', '?', '…']);
    let path = path
        .strip_prefix('(')
        .and_then(|p| p.strip_suffix(')'))
        .unwrap_or(path);
    let start =
        hit.start() + usize::from(path.len() < hit.as_str().len() && hit.as_str().starts_with('('));
    if end <= start || end > start + path.len() {
        return None;
    }
    let line = path
        .split_once([':', '#'])
        .is_some_and(|(name, _)| name.contains('.'));
    (path.contains('/') || line).then(|| path.to_owned())
}
