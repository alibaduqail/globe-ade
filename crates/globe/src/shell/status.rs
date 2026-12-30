//! The marks that say what a thread or a space is doing.
use super::{NextWaiting, Shell, Space, shortcuts};
use crate::{
    chat::{Chat, State, Summary, color},
    history::Visibility,
    motion::reduce_motion,
    press::Fixed,
    ui::{self, button},
};
use globe_core::git::github::{Checks, Stage};
use gpui::{prelude::*, *};
use std::{collections::HashMap, time::Duration};

/// The first one wins when a space has several.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Mark {
    Waiting,
    Failed,
    CutOff,
    Done,
    Running,
    Stopped,
    /// Messages wait until the user resumes them.
    Paused,
    /// Goes on by itself at a time the user agreed to.
    Later,
    Draft,
}

/// How many threads of a space show each mark.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Tally([usize; Mark::ALL.len()]);

impl Tally {
    /// The most urgent mark, and how many threads need the user.
    pub fn first(&self) -> Option<Mark> {
        Mark::ALL
            .into_iter()
            .find(|&mark| self.0[mark as usize] > 0)
    }

    pub fn waiting(&self) -> usize {
        self.0[Mark::Waiting as usize]
    }

    /// Every mark in words, such as "2 need you, 1 running".
    pub fn words(&self) -> String {
        let counted = Mark::ALL.into_iter().filter_map(|mark| {
            let count = self.0[mark as usize];
            let word = match mark {
                Mark::Waiting => return (count > 0).then(|| need_you(count)),
                Mark::Failed => "failed",
                Mark::CutOff => "cut off",
                Mark::Done => "finished",
                Mark::Running => "running",
                Mark::Stopped => "stopped",
                Mark::Paused => "with paused messages",
                Mark::Later => "to continue later",
                Mark::Draft => "with unsent text",
            };
            (count > 0).then(|| format!("{count} {word}"))
        });
        counted.collect::<Vec<_>>().join(", ")
    }

    /// The first mark, or the number of threads that need the user when it is
    /// more than one.
    pub fn badge(&self, cx: &App) -> Option<Div> {
        let mark = self.first()?;
        let badge = div()
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .h(px(15.))
            .min_w(px(15.))
            .rounded_full();
        let count = self.waiting();
        Some(match count {
            0 | 1 => badge
                .bg(ui::SIDEBAR)
                .child(mark.icon(px(if count == 1 { 13. } else { 11. }), cx)),
            _ => badge
                .debug_selector(|| "needs-you-count".into())
                .px(px(3.))
                .bg(rgb(color(State::Waiting)))
                .text_color(ui::ON_ACCENT)
                .text_size(px(10.))
                .line_height(px(15.))
                .font_weight(FontWeight::BOLD)
                .child(count.to_string()),
        })
    }
}

fn need_you(count: usize) -> String {
    match count {
        1 => "1 needs you".into(),
        _ => format!("{count} need you"),
    }
}

/// How long ago something was, in one unit. An hour is the finest, because the
/// sidebar doesn't draw again just for this.
pub(super) fn age(then_ms: u64, now_ms: u64) -> Option<String> {
    if then_ms == 0 {
        return None;
    }
    let hours = now_ms.saturating_sub(then_ms) / (60 * 60 * 1000);
    let days = hours / 24;
    let (count, unit) = match (hours, days) {
        (0, _) => return Some("In the last hour".into()),
        (_, 0) => (hours, "hour"),
        (_, 1..7) => (days, "day"),
        (_, 7..60) => (days / 7, "week"),
        (_, 60..365) => (days / 30, "month"),
        _ => (days / 365, "year"),
    };
    let s = if count == 1 { "" } else { "s" };
    Some(format!("{count} {unit}{s} ago"))
}

/// Compact activity time. A status takes this slot while the agent needs attention.
pub(super) fn elapsed(then_ms: u64, now_ms: u64) -> String {
    if then_ms == 0 {
        return String::new();
    }
    let minutes = now_ms.saturating_sub(then_ms) / 60_000;
    match minutes {
        0 => "now".into(),
        1..60 => format!("{minutes}m"),
        60..1_440 => format!("{}h", minutes / 60),
        1_440..10_080 => format!("{}d", minutes / 1_440),
        10_080..86_400 => format!("{}w", minutes / 10_080),
        86_400..525_600 => format!("{}mo", minutes / 43_200),
        _ => format!("{}y", minutes / 525_600),
    }
}

/// About as much of a title as the sidebar shows.
const SHOWN: usize = 24;

/// The end of each title that begins like another one, because the sidebar cuts it. A
/// second try at something is often called like the first, with a word more.
fn ends<'a>(titles: impl Iterator<Item = &'a str>) -> Vec<(&'a str, String)> {
    let mut starts = HashMap::<String, Vec<&str>>::new();
    for title in titles {
        let start: String = title.chars().take(SHOWN).collect();
        starts.entry(start).or_default().push(title);
    }
    let mut ends = Vec::new();
    for mut alike in starts.into_values().filter(|alike| alike.len() > 1) {
        // Neighbours in order have the most in common.
        alike.sort_unstable();
        // Up to the word in which two of them differ. One can be the start of the other,
        // but "hour" isn't the start of "hours".
        let same = |a: &str, b: &str| {
            let common = a
                .char_indices()
                .zip(b.chars())
                .take_while(|((_, a), b)| a == b);
            let common = common.last().map_or(0, |((at, c), _)| at + c.len_utf8());
            let ends = |title: &str| {
                let next = title[common..].chars().next();
                next.is_none_or(|c| !c.is_alphanumeric())
            };
            let whole = ends(a) && ends(b);
            let word = a[..common].rfind(' ').map_or(0, |at| at + 1);
            if whole { common } else { word }
        };
        let common = alike.windows(2).map(|pair| same(pair[0], pair[1])).min();
        for title in alike {
            let end = title[common.unwrap_or_default()..].trim();
            let short: String = end.chars().take(SHOWN).collect();
            let more = if short.len() < end.len() { "…" } else { "" };
            match end {
                "" => {}
                _ if end.starts_with('(') => ends.push((title, short)),
                _ => ends.push((title, format!("… {short}{more}"))),
            }
        }
    }
    ends
}

/// What tells a thread apart from others with the same title, by its index.
pub(super) type Twins = HashMap<usize, String>;

/// The second line of a thread: what it is about now, or else when it was last
/// used and its branch. A branch that Globe named repeats the title, so only
/// the tooltip has it.
pub(super) fn line(chat: &Summary, twin: Option<&String>, now_ms: u64, cx: &App) -> String {
    let mut parts: Vec<String> = twin.cloned().into_iter().collect();
    if let Visibility::Snoozed { until_ms } = chat.visibility {
        parts.push(match until_ms {
            Some(at) => match crate::usage::when(at, cx) {
                Some(when) => format!("Wakes {when}"),
                None => "Wakes later".into(),
            },
            None => "Snoozed indefinitely".into(),
        });
        return parts.join(" · ");
    }
    if let Some(at) = later(chat, cx) {
        parts.push(at);
        return parts.join(" · ");
    }
    if let Some(note) = &chat.note {
        // It is no sentence beside its neighbours, which have no full stop.
        let note = Some(note.trim_end_matches('.').to_owned());
        // The end can be cut, and only a question is worth more than what waits.
        let both = match chat.state {
            State::Waiting => [note, queued(chat)],
            _ => [queued(chat), note],
        };
        parts.extend(both.into_iter().flatten());
        return parts.join(" · ");
    }
    if chat.drafted {
        parts.push("Not sent yet".into());
    }
    if chat.unsent {
        parts.push("Unsent text".into());
    }
    parts.extend(queued(chat));
    if chat.unsent || chat.queued > 0 {
        parts.extend(pull(chat).or_else(|| not_added(chat)));
    } else {
        parts.extend(pull(chat).or_else(|| not_added(chat)));
        parts.extend(age(chat.used_ms, now_ms));
        let branch = chat.branch.as_deref();
        parts.extend(branch.filter(|b| !b.starts_with("globe/")).map(Into::into));
    }
    if parts.is_empty() {
        parts.push("Nothing sent yet".into());
    }
    parts.join(" · ")
}

/// Whether a thread only waits until it goes on by itself. What came after the user
/// said so, such as another reply, is worth more words.
fn waits(chat: &Summary) -> bool {
    chat.goes_on_ms.is_some() && !chat.at_work && !chat.unread && chat.state != State::Error
}

fn later(chat: &Summary, cx: &App) -> Option<String> {
    crate::usage::continues(chat.goes_on_ms.filter(|_| waits(chat))?, cx)
}

/// The messages that wait behind a reply, or for the user.
fn queued(chat: &Summary) -> Option<String> {
    let goes = chat.busy || chat.at_work || chat.goes_on_ms.is_some();
    let word = match (chat.paused, goes) {
        (true, _) => "paused",
        (false, true) => "queued",
        // Only an open edit holds a message back then.
        (false, false) => "waiting for your edit",
    };
    (chat.queued > 0).then(|| format!("{} {word}", chat.queued))
}

/// The work of a thread that the project doesn't have.
fn not_added(chat: &Summary) -> Option<String> {
    match chat.outside {
        0 => None,
        1 => Some("1 file not added".into()),
        n => Some(format!("{n} files not added")),
    }
}

/// The pull request of a thread. One that was closed says nothing about its work.
fn pull(chat: &Summary) -> Option<String> {
    let pull = chat.pull.as_deref()?;
    let says = match (pull.stage, &pull.checks) {
        (Stage::Closed, _) => return None,
        (Stage::Merged, _) => "merged",
        (_, Checks::Failed(_)) => "checks failed",
        (_, Checks::Running) => "checks running",
        (Stage::Draft, _) => "is a draft",
        (Stage::Open, Checks::Passed) => "checks passed",
        (Stage::Open, Checks::None) => "open",
    };
    let more = match chat.beyond && pull.open() {
        true => ", more to push",
        false => "",
    };
    Some(format!("#{} {says}{more}", pull.number))
}

/// One word for a thread, the same one that a space and the command bar use.
pub(super) fn state(chat: &Summary) -> &'static str {
    match Mark::of(chat) {
        Some(Mark::Draft) if chat.unsent => "Unsent text",
        Some(mark) => mark.label(),
        None => chat.state.label(),
    }
}

/// Everything about a thread that its row has no room for.
pub(super) fn tip(chat: &Summary, now_ms: u64, cx: &App) -> String {
    let mut lines = vec![chat.title.to_string()];
    if let Some(group) = &chat.group {
        lines.push(format!(
            "Topic · {}",
            globe_core::readable::visible(&group.name)
        ));
    }
    lines.extend(later(chat, cx));
    lines.extend(chat.note.as_ref().map(ToString::to_string));
    let state = [Some(state(chat).to_owned()), age(chat.used_ms, now_ms)];
    lines.push(state.into_iter().flatten().collect::<Vec<_>>().join(" · "));
    lines.extend(pull(chat).map(|says| format!("Pull request {says}")));
    if chat.outside > 0 {
        let files = if chat.outside == 1 { "file" } else { "files" };
        lines.push(format!(
            "{} {files} of its copy not in your project",
            chat.outside
        ));
    }
    lines.push(crate::models::name(&chat.model, cx));
    lines.extend(chat.branch.as_ref().map(ToString::to_string));
    lines.join("\n")
}

impl Mark {
    const ALL: [Self; 9] = [
        Self::Waiting,
        Self::Failed,
        Self::CutOff,
        Self::Done,
        Self::Running,
        Self::Stopped,
        Self::Paused,
        Self::Later,
        Self::Draft,
    ];

    /// A thread whose last reply the user has seen has nothing to report.
    pub fn of(chat: &Summary) -> Option<Self> {
        // Why it stopped asks nothing of the user any more.
        if waits(chat) {
            return Some(Self::Later);
        }
        Some(match chat.state {
            State::Waiting => Self::Waiting,
            State::Preparing(_) | State::Running | State::Stopping | State::Background => {
                Self::Running
            }
            State::Error | State::Failed => Self::Failed,
            State::CutOff => Self::CutOff,
            State::Done if chat.unread => Self::Done,
            State::Done if chat.queued > 0 && chat.paused => Self::Paused,
            State::Done if chat.unsent => Self::Draft,
            State::Done => return None,
            State::Stopped => Self::Stopped,
            State::Draft => Self::Draft,
            State::Saving | State::New => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Waiting => "Needs you",
            Self::Running => "Running",
            Self::Failed => "Failed",
            Self::CutOff => "Cut off",
            Self::Done => "Finished",
            Self::Stopped => "Stopped",
            Self::Paused => "Paused",
            Self::Later => "Continues later",
            Self::Draft => "Draft",
        }
    }

    pub(super) fn caption(self) -> &'static str {
        match self {
            Self::Done => "Done",
            Self::Running => "Working",
            Self::Later => "Later",
            _ => self.label(),
        }
    }

    pub(super) fn ink(self) -> Rgba {
        rgb(color(match self {
            Self::Waiting => State::Waiting,
            Self::Running => State::Running,
            Self::Failed | Self::CutOff => State::Failed,
            Self::Done => State::Done,
            Self::Later | Self::Stopped | Self::Paused => State::Stopped,
            Self::Draft => State::Draft,
        }))
    }

    pub fn icon(self, edge: Pixels, cx: &App) -> Svg {
        let art: &[u8] = match self {
            Self::Waiting => include_bytes!("../../../../assets/status/waiting.svg"),
            Self::Running => include_bytes!("../../../../assets/status/running.svg"),
            Self::Failed | Self::CutOff => include_bytes!("../../../../assets/status/failed.svg"),
            Self::Done => include_bytes!("../../../../assets/status/done.svg"),
            Self::Later => include_bytes!("../../../../assets/status/later.svg"),
            Self::Stopped | Self::Paused => include_bytes!("../../../../assets/status/stopped.svg"),
            Self::Draft => include_bytes!("../../../../assets/status/draft.svg"),
        };
        let icon = svg()
            .data(art)
            .size(edge)
            .flex_shrink_0()
            .text_color(self.ink());
        if self != Self::Running || reduce_motion(cx) {
            return icon;
        }
        // GPUI turns the icon in the finished frame, so nothing draws again.
        icon.with_timed_transformation(
            TimedTransformation::rotation(Duration::from_millis(2400), Default::default())
                .with_max_fps(30.),
        )
    }
}

impl Shell {
    /// What a list of spaces shows for one of them. The thread list already
    /// marks the finished threads of the space on screen.
    pub(super) fn space_tally(&self, index: usize, cx: &App) -> Tally {
        let mut tally = self.spaces[index].tally(cx);
        if index == self.active {
            tally.0[Mark::Done as usize] = 0;
        }
        tally
    }

    /// How many threads need the user, in every space.
    pub(super) fn needing(&self, cx: &App) -> usize {
        let threads = self.spaces.iter().flat_map(|space| &space.threads);
        let waits = |chat: &&Entity<Chat>| chat.read(cx).with_summary(|c| c.needs_attention);
        threads.filter(waits).count()
    }

    /// With the sidebar hidden, this is all that shows a thread waits.
    pub(super) fn needing_button(&self, cx: &mut Context<Self>) -> Option<ui::Button> {
        let count = Some(self.needing(cx)).filter(|&count| count > 0)?;
        let words = need_you(count);
        let keys = shortcuts::label(&NextWaiting, cx);
        Some(
            button("needs-you", words.clone())
                .name(format!("{words}, open the next one"))
                .tip(format!("Next thread that needs you  {keys}"))
                .small()
                .child(Mark::Waiting.icon(px(13.), cx))
                .child(div().ml(px(5.)).child(words))
                .acts_on(Fixed)
                .on_click(cx.listener(|this, _, w, cx| this.next_waiting(w, cx))),
        )
    }
}

impl Space {
    /// What is going on in the space, and what ended that nobody has seen.
    pub(super) fn tally(&self, cx: &App) -> Tally {
        let mut tally = Tally::default();
        for thread in &self.threads {
            let mark = thread.read(cx).with_summary(|chat| {
                // Held messages wait for the user as long as they are there.
                let held = chat.queued > 0 && chat.paused;
                let later = waits(&chat);
                let shown = chat.visibility == Visibility::Visible
                    && (chat.at_work || chat.unread || later || held && chat.open());
                shown.then(|| Mark::of(&chat)).flatten()
            });
            if let Some(mark) = mark {
                tally.0[mark as usize] += 1;
            }
        }
        tally
    }

    /// Threads with the same title go by their model, and by their branch where
    /// that is the same too. Only the end of a branch that Globe named differs.
    pub(super) fn twins(&self, cx: &App) -> Twins {
        let mut titles = HashMap::<String, Vec<usize>>::new();
        for (i, thread) in self.threads.iter().enumerate() {
            let title = thread.read(cx).with_summary(|chat| {
                (!chat.vacant && chat.visibility != Visibility::Archived)
                    .then(|| chat.title.to_string())
            });
            titles.entry(title.unwrap_or_default()).or_default().push(i);
        }
        titles.remove("");
        let mut twins = ends(titles.keys().map(String::as_str))
            .into_iter()
            .flat_map(|(title, end)| titles[title].iter().map(move |i| (*i, end.clone())))
            .collect::<Twins>();
        for alike in titles.into_values().filter(|alike| alike.len() > 1) {
            let summaries: Vec<_> = alike
                .iter()
                .map(|&i| self.threads[i].read(cx).summary())
                .collect();
            let models: Vec<_> = summaries
                .iter()
                .map(|c| crate::models::name(&c.model, cx))
                .collect();
            for (at, chat) in summaries.iter().enumerate() {
                let same = models.iter().filter(|model| **model == models[at]).count();
                let branch = chat.branch.as_deref().filter(|_| same > 1);
                let mut words = vec![];
                if same < models.len() {
                    words.push(models[at].clone());
                }
                words.extend(branch.map(|branch| match branch.strip_prefix("globe/") {
                    Some(ours) => format!("#{}", ours.rsplit('-').next().unwrap_or(ours)),
                    None => branch.to_owned(),
                }));
                if !words.is_empty() {
                    // The end of the title comes first, if that differs from others too.
                    let words = twins.remove(&alike[at]).into_iter().chain(words);
                    twins.insert(alike[at], words.collect::<Vec<_>>().join(" · "));
                }
            }
        }
        twins
    }
}

#[cfg(test)]
mod tests;
