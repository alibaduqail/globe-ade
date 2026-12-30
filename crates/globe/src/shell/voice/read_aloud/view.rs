use super::{Phase, Playback, Reply, Session, Shell, controller};
use crate::{
    live::shown::{Shown, Side},
    press::Serial,
    ui::{self, button},
};
use gpui::{prelude::*, *};
use gpui_base::TextSelection;
use gpui_component::{
    menu::{PopupMenu, PopupMenuItem},
    text::TextViewState,
};
use std::{ops::Range, path::Path, sync::Arc};

fn session(cx: &App) -> Option<&Session> {
    controller(cx)?.read(cx).voice.reader.session.as_ref()
}

fn toggle(reply: &Reply, cx: &mut App) {
    if let Some(shell) = controller(cx) {
        shell.update(cx, |s, cx| {
            if s.voice.reader.session.as_ref().is_some_and(|active| {
                active.reply == *reply && !matches!(active.playback, Playback::Error(_))
            }) {
                s.end_reading(cx);
            } else {
                s.start_reading(reply.clone(), None, cx);
            }
        });
    }
}

// A selection can cross several virtual rows. Keep only the mounted rows and
// ask their TextViews for the selected source endpoints when the menu opens.
#[derive(Default)]
pub(crate) struct Visible(Vec<Row>);

impl Visible {
    pub(crate) fn mount(
        id: impl Into<ElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> WeakEntity<Self> {
        let rows = window.use_keyed_state(id, cx, |_, _| Self::default());
        rows.update(cx, |rows, _| rows.0.clear());
        rows.downgrade()
    }
}

#[derive(Clone)]
pub(crate) struct Row {
    reply: Reply,
    visible: Option<WeakEntity<Visible>>,
    state: WeakEntity<TextViewState>,
    source: SharedString,
    folder: Option<Arc<Path>>,
    range: Range<usize>,
    repeated: usize,
    pub(crate) active: bool,
    pub(crate) mark: Option<Range<usize>>,
    pub(crate) following: bool,
}

impl Row {
    pub(crate) fn new(
        reply: Reply,
        state: &Entity<TextViewState>,
        source: SharedString,
        folder: Option<Arc<Path>>,
        range: Range<usize>,
        visible: &Option<WeakEntity<Visible>>,
        cx: &mut App,
    ) -> Self {
        let repeated = source.len() - range.len();
        let current =
            session(cx).filter(|s| s.reply == reply && !matches!(s.playback, Playback::Error(_)));
        let mark = current
            .and_then(|s| s.word.as_ref())
            .filter(|word| range.contains(&word.start))
            .map(|word| {
                (word.start - range.start + repeated)
                    ..(word.end.min(range.end) - range.start + repeated)
            });
        let row = Self {
            reply,
            visible: visible.clone(),
            state: state.downgrade(),
            source,
            folder,
            range,
            repeated,
            active: current.is_some(),
            mark,
            following: current.is_some_and(|s| s.follow),
        };
        if let Some(visible) = visible {
            let _ = visible.update(cx, |view, _| view.0.push(row.clone()));
        }
        row
    }

    fn label(&self) -> &'static str {
        if self.active {
            "Stop reading"
        } else {
            "Read aloud"
        }
    }

    pub(crate) fn button(&self) -> ui::Button {
        button("read-reply", self.label())
            .small()
            .quiet()
            .selected(self.active)
            .acts_on((self.reply.clone(), self.label()))
            .on_click(|(reply, _), _, cx| toggle(reply, cx))
    }

    pub(crate) fn linked_range(&self, word: Range<usize>, shown: &str) -> Range<usize> {
        if self.source.len() == shown.len() {
            return word;
        }
        let at = |byte| globe_core::readable::visible(&self.source[..byte]).len();
        at(word.start)..at(word.end)
    }

    // The transcript inserts link markup and repeats a long table's header on
    // each virtual row. TextView's source coordinates include those additions.
    fn original(&self, shown: usize) -> usize {
        let mut lo = 0;
        let mut hi = self.source.len();
        if let Some(folder) = &self.folder {
            let mapping = Shown::new(self.source.clone(), folder);
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                if mapping.at(mid, Side::After) < shown {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
        } else {
            let (_, marks) = globe_core::readable::written_out(&self.source);
            let mut added = 0;
            for mark in marks {
                if mark.start >= shown {
                    break;
                }
                let source = mark.start - added;
                let Some(c) = self.source[source..].chars().next() else {
                    break;
                };
                added += mark.len() - c.len_utf8();
                if shown < mark.end {
                    return self.range.start + source.saturating_sub(self.repeated);
                }
            }
            lo = shown.saturating_sub(added).min(hi);
        }
        let raw = self.source.floor_char_boundary(lo);
        self.range.start + raw.saturating_sub(self.repeated)
    }

    fn read(&self, span: Range<usize>, cx: &mut App) {
        if let Some(shell) = controller(cx) {
            shell.update(cx, |s, cx| {
                s.start_reading(self.reply.clone(), Some(span), cx)
            });
        }
    }

    fn selected(&self, cx: &App) -> Option<Range<usize>> {
        let at = self.state.upgrade()?.read(cx).selected_source_range()?;
        let span = self.original(at.start)..self.original(at.end);
        (!span.is_empty()).then_some(span)
    }

    fn selection(&self, cx: &App) -> Option<Range<usize>> {
        let here = self.selected(cx)?;
        let visible = self.visible.as_ref()?.upgrade()?;
        Some(
            visible
                .read(cx)
                .0
                .iter()
                .filter(|row| row.reply == self.reply && row.range != self.range)
                .filter_map(|row| row.selected(cx))
                .fold(here, |all, at| all.start.min(at.start)..all.end.max(at.end)),
        )
    }

    pub(crate) fn menu(&self, mut menu: PopupMenu, selected: Option<&str>, cx: &App) -> PopupMenu {
        let reply = self.reply.clone();
        menu = menu
            .item(PopupMenuItem::new(self.label()).on_click(move |_, _, cx| toggle(&reply, cx)));
        let selection = self.selection(cx).or_else(|| {
            let text = selected?.trim();
            if text.is_empty() {
                return None;
            }
            let mut found = self.source[self.repeated..].match_indices(text);
            let begin = found.next()?.0 + self.range.start;
            if found.next().is_some() {
                return None;
            }
            Some(begin..begin + text.len())
        });
        if let Some(span) = selection.filter(|span| !span.is_empty()) {
            let row = self.clone();
            let start = span.start;
            menu = menu.item(
                PopupMenuItem::new("Read selection").on_click(move |_, _, cx| {
                    row.read(span.clone(), cx);
                }),
            );
            let row = self.clone();
            menu = menu.item(
                PopupMenuItem::new("Read from here").on_click(move |_, _, cx| {
                    row.read(start..usize::MAX, cx);
                }),
            );
        }
        menu
    }

    pub(crate) fn decorate(&self, row: Div) -> Div {
        let row = row.when(self.mark.is_some(), |row| {
            row.debug_selector(|| "reading-paragraph".into())
                .rounded(px(6.))
                .bg(ui::SELECTED)
        });
        if !self.active {
            return row;
        }
        let here = self.clone();
        row.on_mouse_up(MouseButton::Left, move |event, window, cx| {
            if event.click_count != 1
                || event.modifiers.modified()
                || TextSelection::has_selection(window, cx)
                || !TextSelection::is_selectable_at(event.position, window, cx)
            {
                return;
            }
            let Some(state) = here.state.upgrade() else {
                return;
            };
            let Some(hit) = state.read(cx).source_offset_for_point(event.position) else {
                return;
            };
            if hit.atom().is_some() {
                return;
            }
            let offset = here.original(hit.offset());
            let local = offset - here.range.start + here.repeated;
            let word = |c: char| c.is_alphanumeric() || c == '_';
            let before = here.source[..local].trim_end_matches(word);
            if before.len() == local && !here.source[local..].starts_with(word) {
                return;
            }
            let start = here.range.start + before.len().saturating_sub(here.repeated);
            here.read(start..usize::MAX, cx);
        })
    }
}

pub(crate) fn scroll_away(owner: EntityId, cx: &mut App) {
    if session(cx).is_some_and(|s| s.follow && s.reply.owner() == Some(owner))
        && let Some(shell) = controller(cx)
    {
        shell.update(cx, |s, cx| {
            if let Some(session) = &mut s.voice.reader.session {
                session.follow = false;
                session.reply.refresh(cx);
            }
        });
    }
}

pub(crate) fn player(owner: EntityId, cx: &App) -> Option<Div> {
    let shell = controller(cx)?;
    let voice = &shell.read(cx).voice;
    let reader = &voice.reader;
    let active = reader
        .session
        .as_ref()
        .filter(|s| s.reply.owner() == Some(owner))?;
    let serial = Serial(reader.serial);
    let (title, can_pause, paused, error) = match active.playback {
        Playback::Preparing | Playback::Active(_, Phase::Starting) => {
            ("Starting…", false, false, false)
        }
        Playback::Active(_, Phase::Paused) => ("Paused", true, true, false),
        Playback::Active(_, Phase::Playing) => ("Reading aloud", true, false, false),
        Playback::Active(_, Phase::Pausing) => ("Pausing…", false, false, false),
        Playback::Active(_, Phase::Resuming) => ("Resuming…", false, true, false),
        Playback::Error(error) => (error, false, false, true),
    };
    let act =
        |id: &'static str, name: &'static str, callback: fn(&mut Shell, &mut Context<Shell>)| {
            let shell = shell.downgrade();
            button(id, name)
                .small()
                .acts_on((serial, name))
                .on_click(move |(serial, _), _, cx| {
                    let _ = shell.update(cx, |s, cx| {
                        if s.voice.reader.serial == serial.0 {
                            callback(s, cx);
                        }
                    });
                })
        };
    let controls = div()
        .flex()
        .items_center()
        .gap(px(5.))
        .flex_wrap()
        .when(can_pause, |buttons| {
            if paused {
                buttons.child(act("reading-resume", "Resume", Shell::pause_read_aloud))
            } else {
                buttons.child(act("reading-pause", "Pause", Shell::pause_read_aloud))
            }
        })
        .when(can_pause, |buttons| {
            buttons.child(
                act(
                    "reading-speed",
                    voice.preferences.reading().label(),
                    Shell::cycle_reading_speed,
                )
                .tip("Change reading speed"),
            )
        })
        .when(
            !active.follow && active.word.is_some() && !error,
            |buttons| {
                buttons.child(
                    act("reading-follow", "Follow", |s, cx| {
                        if let Some(reading) = &mut s.voice.reader.session
                            && let Some(word) = &reading.word
                        {
                            reading.follow = true;
                            reading.reply.reveal(word.start, cx);
                            reading.reply.refresh(cx);
                        }
                    })
                    .tip("Return to the current word"),
                )
            },
        )
        .child(act(
            "reading-stop",
            if error { "Dismiss" } else { "Stop" },
            Shell::end_reading,
        ));
    Some(
        div()
            .w_full()
            .flex()
            .justify_center()
            .flex_shrink_0()
            .px(px(14.))
            .pb(px(8.))
            .child(
                div()
                    .id("reading-player")
                    .debug_selector(|| "reading-player".into())
                    .role(if error { Role::Alert } else { Role::Group })
                    .aria_label(title)
                    .w_full()
                    .max_w(ui::pt(crate::live::COLUMN))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .p(px(8.))
                    .pl(px(12.))
                    .rounded(px(12.))
                    .bg(ui::RAISED)
                    .border_1()
                    .border_color(ui::BORDER)
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .whitespace_normal()
                            .text_size(ui::pt(13.))
                            .text_color(if error { ui::WARNING } else { ui::STRONG })
                            .child(title),
                    )
                    .child(controls),
            ),
    )
}
