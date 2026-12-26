//! The steps between two pieces of a reply, such as commands and thinking, in
//! one line. While the agent works, it names the step at hand. Afterwards it
//! counts them. A click shows them all.

use super::{Details, Live, Section, globe};
use crate::{
    glyph,
    press::{Press, Serial},
    ui::{self, Shade},
};
use globe_core::{
    readable::{Went, Work, summary, tally, visible},
    session::{Item, ItemContent, ToolCallId, ToolInput},
};
use gpui::{prelude::*, *};
use std::{path::Path, sync::Arc};

/// The globe for thinking, or the mark of a kind of work. `turn` is how far the
/// globe has turned while the agent thinks, and nothing once it has thought.
fn icon(work: Option<Work>, turn: Option<f32>) -> AnyElement {
    let Some(work) = work else {
        let color = match turn {
            Some(_) => ui::ACCENT,
            None => ui::FAINT,
        };
        return globe::icon(turn.unwrap_or_default(), color.into()).into_any_element();
    };
    let mark = match work {
        Work::Command => glyph::TERMINAL,
        Work::Edit => glyph::EDIT,
        Work::Read => glyph::READ,
        Work::Search | Work::Web => glyph::SEARCH,
        Work::Question => glyph::QUESTION,
        Work::Plan => glyph::PLAN,
        Work::Agent | Work::Other => glyph::TOOL,
    };
    let mark = mark.draw(ui::pt(16.), ui::FAINT);
    // As wide as the globe, so that the words after them line up.
    let place = div().flex().flex_shrink_0().justify_center().w(ui::pt(16.));
    place.child(mark).into_any_element()
}

pub(super) fn is_step(item: &Item) -> bool {
    !matches!(item.content, ItemContent::Text(_)) && !asks(item)
}

/// What the agent asked the user, or proposed, is part of the conversation, not a step.
fn asks(item: &Item) -> bool {
    let ItemContent::ToolCall(call) = &item.content else {
        return false;
    };
    matches!(Work::of(&call.name), Work::Question | Work::Plan)
}

/// Text ends a run of steps. An agent can also open a block and leave it empty.
pub(super) fn speaks(item: &Item) -> bool {
    asks(item) || matches!(&item.content, ItemContent::Text(text) if !text.trim().is_empty())
}

/// What a subagent said and did, in the words the rows have for the same.
pub(super) fn told(work: &[Arc<Item>], folders: &[&Path], asking: &[ToolCallId]) -> String {
    let line = |item: &Arc<Item>| match &item.content {
        ItemContent::Text(text) => Some(text.trim().to_owned()),
        ItemContent::Thinking(_) => None,
        ItemContent::ToolCall(call) => {
            let went = match &call.result {
                _ if call.refused() => Went::Refused,
                Some(result) if result.is_error => Went::Failed,
                Some(_) => Went::Done,
                None if asking.contains(&call.call) => Went::Asking,
                None => Went::Underway,
            };
            let name = Work::of(&call.name).verb(went);
            let name = name.map_or_else(|| visible(&call.name), Into::into);
            let subject = match &call.input {
                ToolInput::Complete(input) => summary(input, folders),
                ToolInput::Partial(_) => String::new(),
            };
            let steps = told(&call.work, folders, asking);
            let steps = steps.lines().map(|line| format!("\n    {line}"));
            Some(format!("{name} {subject}") + &steps.collect::<String>())
        }
    };
    work.iter().filter_map(line).collect::<Vec<_>>().join("\n")
}

#[derive(Default)]
pub(super) struct Steps {
    /// How many there are. One alone shows itself, without a line above it.
    count: usize,
    /// How many sections after this one they take.
    span: usize,
    open: bool,
    line: Line,
}

/// What the closed line shows.
#[derive(Default, PartialEq)]
struct Line {
    work: Option<Work>,
    label: SharedString,
    /// What the step at hand works on. Empty once they are counted.
    subject: SharedString,
    live: bool,
    thinking: bool,
    failed: usize,
    declined: usize,
    /// How many still run in the background.
    background: usize,
}

impl Steps {
    pub(super) fn shown(&self) -> bool {
        self.count > 1
    }

    pub(super) fn folds(&self) -> bool {
        self.shown() && !self.open
    }

    pub(super) fn span(&self) -> usize {
        self.span
    }

    pub(super) fn color(&self) -> u32 {
        match (self.line.failed, self.line.declined) {
            (0, 0) => 0x87dcbd,
            (0, _) => 0xffbf9f,
            _ => 0xffafbc,
        }
    }

    /// Takes a new number of steps. A step that the user opened while it was
    /// alone stays in view.
    pub(super) fn grow(&mut self, count: usize, first_is_open: bool) -> bool {
        let changed = self.count != count;
        self.open |= self.count == 1 && count > 1 && first_is_open;
        self.count = count;
        changed
    }
}

impl Details {
    fn thinks(&self) -> bool {
        self.work.is_none() && !(self.finished || self.over)
    }

    fn went(&self) -> Went {
        if self.background {
            Went::Underway
        } else if self.asking {
            Went::Asking
        } else if self.refused {
            Went::Refused
        } else if self.finished && !self.error {
            Went::Done
        } else if self.finished || self.over {
            Went::Failed
        } else {
            Went::Underway
        }
    }

    /// The words before what this step works on.
    fn label(&self) -> SharedString {
        match self.work {
            None if self.thinks() => "Thinking".into(),
            None => "Thought".into(),
            Some(work) => match work.verb(self.went()) {
                Some(verb) => verb.into(),
                None => self.title.clone(),
            },
        }
    }
}

impl Live {
    /// Writes the line of the steps at `at`, whose sections end before `end`.
    /// Returns whether it changed. `live` is while the agent is still at them.
    pub(super) fn sum_up(&mut self, at: usize, end: usize, live: bool, touched: bool) -> bool {
        let (head, rest) = self.sections.split_at_mut(at + 1);
        let Some(steps) = &mut head[at].steps else {
            return false;
        };
        steps.span = end - at - 1;
        if !(live || touched || steps.line.live) {
            return false;
        }
        let run = &mut rest[..steps.span];
        // While the agent is at work, so can be the last step, and every call that
        // has no result yet: an agent makes several at once.
        let mut last = live;
        for step in run.iter_mut().rev().filter_map(|s| s.details.as_mut()) {
            let called = live && step.work.is_some();
            step.over |= !std::mem::take(&mut last) && !called;
        }
        let run = &*run;
        let all = || run.iter().filter_map(|section| section.details.as_ref());
        let line = if live {
            // The first one that waits is the one on the request's card.
            let asks = all().find(|step| step.asking);
            let now = asks.or_else(|| all().next_back());
            Line {
                work: now.and_then(|step| step.work),
                label: now.map(Details::label).unwrap_or_default(),
                subject: now.map(|step| step.summary.clone()).unwrap_or_default(),
                live,
                thinking: live && all().next_back().is_some_and(Details::thinks),
                failed: all().filter(|step| step.error).count(),
                declined: all().filter(|step| step.declined).count(),
                background: all().filter(|step| step.background).count(),
            }
        } else {
            let calls = || all().filter_map(|step| Some((step.work?, step)));
            let done = || calls().filter(|(work, step)| work.counts(step.went()));
            let label = tally(done().map(|(work, step)| (work, &step.files[..])));
            // With nothing done, the last thing that was tried says more than a count.
            let tried = calls().next_back().filter(|_| label.is_empty());
            Line {
                work: match tried {
                    Some((work, _)) => Some(work),
                    None => done().map(|(work, _)| work).min(),
                },
                label: match tried {
                    Some((_, step)) => step.label(),
                    None if label.is_empty() => "Thought".into(),
                    None => label.into(),
                },
                subject: tried.map_or_else(Default::default, |(_, step)| step.summary.clone()),
                live,
                thinking: live && all().next_back().is_some_and(Details::thinks),
                failed: all().filter(|step| step.error).count(),
                declined: all().filter(|step| step.declined).count(),
                background: all().filter(|step| step.background).count(),
            }
        };
        let changed = steps.line != line;
        steps.line = line;
        changed
    }

    /// Opens or closes the steps at `index`.
    pub(super) fn fold(&mut self, index: usize) {
        let Some(steps) = &mut self.sections[index].steps else {
            return;
        };
        steps.open = !steps.open;
        let (folds, last) = (steps.folds(), index + steps.span);
        for section in &mut self.sections[index + 1..=last] {
            section.folded = folds;
        }
    }
}

/// A row without a box: an icon, a few words, and what they are about.
fn plain(
    id: &'static str,
    index: usize,
    icon: AnyElement,
    label: SharedString,
    subject: SharedString,
    open: bool,
    code: SharedString,
) -> Stateful<Div> {
    let spoken = [label.as_ref(), subject.as_ref()].join(" ");
    div()
        .id((id, index))
        .debug_selector(move || format!("{id}-{index}"))
        .role(Role::Button)
        .aria_label(spoken.trim_end().to_owned())
        .flex()
        .items_center()
        .gap(px(8.))
        .h(ui::pt(26.))
        .w_full()
        .mx(px(-6.))
        .px(px(6.))
        .rounded(px(7.))
        .hover(|row| row.bg(ui::HOVER))
        .cursor_pointer()
        .text_size(ui::pt(13.))
        .text_color(ui::MUTED)
        .child(icon)
        .child(
            div()
                .flex_shrink_0()
                .max_w(relative(0.8))
                .truncate()
                .child(label),
        )
        .when(!subject.is_empty(), |row| {
            row.child(
                div()
                    .debug_selector(|| "live-summary".into())
                    .min_w_0()
                    .truncate()
                    .font_family(code)
                    .text_size(ui::pt(12.))
                    .text_color(ui::FAINT)
                    .child(subject),
            )
        })
        .child(if open { glyph::OPEN } else { glyph::CLOSED }.draw(ui::pt(14.), ui::FAINT))
}

fn outcome(name: &'static str, color: Shade, text: String) -> Div {
    div()
        .debug_selector(move || name.into())
        .flex_shrink_0()
        .text_size(ui::pt(12.))
        .text_color(color)
        .child(text)
}

impl Section {
    /// Whether the globe of this row turns.
    #[cfg(test)]
    pub(super) fn thinks(&self) -> bool {
        let line = self.steps.as_ref().is_some_and(|steps| steps.line.thinking);
        line || self.details.as_ref().is_some_and(Details::thinks)
    }

    #[cfg(test)]
    pub(super) fn spoken(&self) -> Option<String> {
        let (label, subject) = match (&self.steps, &self.details) {
            (Some(steps), _) => (steps.line.label.clone(), &steps.line.subject),
            (_, Some(details)) => (details.label(), &details.summary),
            _ => return None,
        };
        Some(format!("{label} {subject}").trim_end().to_owned())
    }

    /// The line that stands for all the steps under it.
    pub(super) fn steps_row(
        &self,
        index: usize,
        turn: f32,
        cx: &Context<Live>,
    ) -> impl IntoElement + use<> {
        let view = cx.entity();
        let steps = self.steps.as_ref().expect("a run of steps");
        let line = &steps.line;
        let label = line.label.clone();
        plain(
            "live-steps",
            index,
            icon(line.work, line.thinking.then_some(turn)),
            label,
            line.subject.clone(),
            steps.open,
            ui::code(cx),
        )
        .child(div().flex_1())
        .when(line.live, |row| {
            row.child(outcome(
                "live-count",
                ui::FAINT,
                format!("{} steps", steps.count),
            ))
        })
        .when(line.background > 0 && !line.live, |row| {
            let text = format!("{} in background", line.background);
            row.child(outcome("live-background", ui::FAINT, text))
        })
        .when(line.declined > 0, |row| {
            let text = format!("{} declined", line.declined);
            row.child(outcome("live-declined", ui::WARNING, text))
        })
        .when(line.failed > 0, |row| {
            let text = format!("{} failed", line.failed);
            row.child(outcome("live-failed", ui::DANGER, text))
        })
        .acts_on(Serial(index))
        .on_click(move |&Serial(index), _, cx| view.update(cx, |live, cx| live.toggle(index, cx)))
    }
}

impl Details {
    /// One step.
    pub(super) fn header(
        &self,
        index: usize,
        turn: f32,
        cx: &Context<Live>,
    ) -> impl IntoElement + use<> {
        let view = cx.entity();
        plain(
            "live-disclosure",
            index,
            icon(self.work, self.thinks().then_some(turn)),
            self.label(),
            self.summary.clone(),
            self.expanded,
            ui::code(cx),
        )
        .child(div().flex_1())
        .when(self.background, |row| {
            row.child(outcome(
                "live-background",
                ui::FAINT,
                "In background".into(),
            ))
        })
        // The words for a plan that was turned down say so by themselves.
        .when(self.declined && self.work != Some(Work::Plan), |row| {
            let said = match self.work {
                Some(Work::Question) => "Skipped",
                _ => "Declined",
            };
            row.child(outcome("live-declined", ui::WARNING, said.into()))
        })
        .when(self.error, |row| {
            row.child(outcome("live-failed", ui::DANGER, "Failed".into()))
        })
        .acts_on(Serial(index))
        .on_click(move |&Serial(index), _, cx| view.update(cx, |live, cx| live.toggle(index, cx)))
    }
}
