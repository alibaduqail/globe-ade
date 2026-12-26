//! Settings → Usage: how much of the user's plans is used, and the tokens of
//! every turn since Globe began to count.
use crate::{
    accounts::Provider,
    archive::Archive,
    models::{Catalog, Model},
    press::Serial,
    ui::{self, Shade, Tip, button},
    usage::{self, NEAR, meter, short},
};
use globe_core::usage::{Limit, Tokens};
use globe_engine::usage::{Entry, Ledger};
use gpui::{prelude::*, *};
use jiff::{Timestamp, ToSpan, civil::Date, tz::TimeZone};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

const PROVIDERS: [Provider; 2] = [Provider::Claude, Provider::Codex];
/// How many days a chart can show.
const RANGES: [i64; 3] = [7, 30, 90];
/// A list says no more than this, and adds up the rest.
const ROWS: usize = 6;
const CHART: Pixels = px(150.);

/// Orange and blue, which everyone can tell apart, and always the same.
fn colour(provider: Provider) -> Shade {
    match provider {
        Provider::Claude => Shade::Fixed(0xe76624ff, 0xff8a4dff),
        Provider::Codex => Shade::Fixed(0x338cedff, 0x6db1ffff),
    }
}

/// All but what came from the cache. That is most of what a model reads, and
/// providers charge far less for it, so it would hide the rest.
fn fresh(tokens: &Tokens) -> u64 {
    let read = tokens.input.saturating_add(tokens.cache_write);
    read.saturating_add(tokens.output)
}

#[derive(Debug, Default, PartialEq)]
struct Day {
    date: Date,
    /// Fresh tokens, in the order of [`PROVIDERS`].
    used: [u64; 2],
}

/// What a number of days add up to.
#[derive(Debug, Default, PartialEq)]
struct Report {
    /// Every day, today last.
    days: Vec<Day>,
    total: Tokens,
    /// The most used first.
    models: Vec<((Provider, String), u64)>,
    projects: Vec<(PathBuf, u64)>,
}

fn ranked<K: Ord + std::hash::Hash>(counts: HashMap<K, u64>) -> Vec<(K, u64)> {
    let mut list: Vec<_> = counts.into_iter().filter(|(_, count)| *count > 0).collect();
    list.sort_by(|(a, more), (b, less)| less.cmp(more).then_with(|| a.cmp(b)));
    list
}

impl Report {
    fn new(entries: &[Entry], days: i64, now: Timestamp, zone: &TimeZone) -> Self {
        let today = now.to_zoned(zone.clone()).date();
        let first = today.saturating_sub((days - 1).days());
        let mut report = Self {
            days: (0..days)
                .map(|n| Day {
                    date: first.saturating_add(n.days()),
                    used: [0; 2],
                })
                .collect(),
            ..Self::default()
        };
        let (mut models, mut projects) = (HashMap::new(), HashMap::new());
        for entry in entries {
            let at = i64::try_from(entry.at_ms).ok();
            let Some(at) = at.and_then(|at| Timestamp::from_millisecond(at).ok()) else {
                continue;
            };
            let date = at.to_zoned(zone.clone()).date();
            let Some(day) = report.days.iter_mut().find(|day| day.date == date) else {
                continue;
            };
            let count = fresh(&entry.tokens);
            for (used, provider) in day.used.iter_mut().zip(PROVIDERS) {
                if provider == entry.provider {
                    *used = used.saturating_add(count);
                }
            }
            report.total += entry.tokens;
            let model = (entry.provider, entry.model.clone());
            let sums: [&mut u64; 2] = [
                models.entry(model).or_default(),
                projects.entry(entry.project.clone()).or_default(),
            ];
            for sum in sums {
                *sum = sum.saturating_add(count);
            }
        }
        report.models = ranked(models);
        report.projects = ranked(projects);
        report
    }
}

#[derive(Default)]
enum State {
    #[default]
    Reading,
    /// One report for each of [`RANGES`].
    Read {
        reports: Box<[Report; 3]>,
        /// Nothing was ever counted.
        never: bool,
        unreadable: usize,
    },
    Failed(String),
}

pub(super) struct UsageView {
    archive: Option<Archive>,
    state: State,
    /// Which of [`RANGES`] is on screen.
    range: usize,
    reading: Option<Task<()>>,
}

impl UsageView {
    pub fn new(archive: Option<Archive>, cx: &mut Context<Self>) -> Self {
        cx.observe_global::<usage::Plans>(|_, cx| cx.notify())
            .detach();
        Self {
            archive,
            state: State::Reading,
            range: 1,
            reading: None,
        }
    }

    /// Reads the counts again. The old ones stay until then.
    pub fn check(&mut self, cx: &mut Context<Self>) {
        let ledger = self.archive.as_ref().map(Archive::usage);
        let read = cx.background_spawn(async move {
            let ledger = match ledger {
                Some(ledger) => ledger.recv().await.unwrap_or_else(|e| Err(e.to_string()))?,
                None => Ledger::default(),
            };
            let (now, zone) = (usage::now(), TimeZone::system());
            Ok((
                Box::new(RANGES.map(|days| Report::new(&ledger.entries, days, now, &zone))),
                ledger.entries.is_empty(),
                ledger.unreadable,
            ))
        });
        self.reading = Some(cx.spawn(async move |this, cx| {
            let read: Result<_, String> = read.await;
            let _ = this.update(cx, |view, cx| {
                view.state = match read {
                    Ok((reports, never, unreadable)) => State::Read {
                        reports,
                        never,
                        unreadable,
                    },
                    Err(reason) => State::Failed(reason),
                };
                cx.notify();
            });
        }));
    }

    fn plans(&self, cx: &App) -> Div {
        let now = usage::now();
        let row = |limit: &Limit| {
            // What was used before it started again says nothing now.
            let used = if limit.over(now.as_second()) {
                0
            } else {
                limit.used
            };
            let resets = usage::resets(limit, now, cx);
            div()
                .flex()
                .items_center()
                .gap(px(14.))
                .child(name("limit", limit.name.clone()))
                .child(meter(used, NEAR).flex_1().min_w(px(60.)).h(px(8.)))
                .child(
                    div()
                        .w(px(44.))
                        .text_right()
                        .text_color(ui::STRONG)
                        .child(format!("{used}%")),
                )
                .child(
                    div()
                        .w(px(190.))
                        .truncate()
                        .text_color(ui::MUTED)
                        .children(resets.map(|at| format!("Resets {at}"))),
                )
        };
        column(24.).children(PROVIDERS.map(|provider| {
            let limits = usage::plan(provider, cx).unwrap_or_default();
            let card = column(10.).child(named(provider, provider.name()));
            match limits {
                [] => card.child(div().text_color(ui::MUTED).child(format!(
                    "{} reports no limits. It does once you are signed in with a plan, and an API key has none.",
                    provider.name()
                ))),
                limits => card.children(limits.iter().map(row)),
            }
        }))
    }

    fn tokens(&self, cx: &mut Context<Self>) -> Div {
        let (reports, never, unreadable) = match &self.state {
            State::Reading => return muted("Adding up…"),
            State::Failed(reason) => {
                return muted(format!("Couldn’t read what your threads used. {reason}"));
            }
            State::Read {
                reports,
                never,
                unreadable,
            } => (reports, *never, *unreadable),
        };
        let missing = (unreadable > 0).then(|| {
            muted(match unreadable {
                1 => "1 saved count is damaged and isn’t in these numbers.".to_owned(),
                count => format!("{count} saved counts are damaged and aren’t in these numbers."),
            })
        });
        let report = &reports[self.range];
        let ranges = RANGES.iter().enumerate().map(|(at, days)| {
            button(("usage-days", at), format!("{days} days"))
                .small()
                .selected(at == self.range)
                .acts_on(Serial(at))
                .on_click(cx.listener(|view, &Serial(at), _, cx| {
                    view.range = at;
                    cx.notify();
                }))
        });
        let body = column(24.).child(div().flex().gap(px(6.)).children(ranges));
        if report.models.is_empty() {
            return body
                .child(muted(match never {
                    true => "Nothing yet. Globe counts from the next reply on.",
                    false => "No replies in these days.",
                }))
                .children(missing);
        }
        let read = report.total.input.saturating_add(report.total.cache_write);
        let figures = [
            (
                "Written",
                report.total.output,
                "What the models wrote, with what they thought",
            ),
            ("Read", read, "What the models read for the first time"),
            (
                "Read again",
                report.total.cache_read,
                "What came from the cache. Each step of an agent reads the conversation again",
            ),
        ];
        let figures = figures.into_iter().map(|(name, count, tip)| {
            div()
                .id(name)
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(2.))
                .p(px(14.))
                .rounded(px(12.))
                .bg(ui::SUNKEN)
                .tooltip(Tip::view(tip))
                .child(div().text_color(ui::MUTED).text_size(px(12.)).child(name))
                .child(
                    div()
                        .text_size(px(22.))
                        .line_height(px(28.))
                        .text_color(ui::STRONG)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(short(count)),
                )
        });
        let catalog = cx.global::<Catalog>();
        let models = report.models.iter().map(|((provider, model), count)| {
            let choice = Model {
                provider: *provider,
                ..Model::default()
            };
            (catalog.author(&choice, model), Some(*provider), *count)
        });
        let projects = report
            .projects
            .iter()
            .map(|(project, count)| (folder(project, &report.projects), None, *count));
        body.child(div().flex().gap(px(10.)).children(figures))
            .child(muted(
                "Read again comes from the providers’ cache and costs far less, so it isn’t in the chart and the lists.",
            ))
            .child(heading("Written and read by day"))
            .child(chart(&report.days))
            .child(list("By model", models.collect()))
            .child(list("By project", projects.collect()))
            .children(missing)
    }
}

impl Render for UsageView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        column(30.)
            .debug_selector(|| "usage-panel".into())
            .line_height(px(20.))
            .text_color(ui::TEXT)
            .child(self.plans(cx))
            .child(div().h(px(1.)).bg(ui::BORDER))
            .child(
                column(14.)
                    .child(heading("Tokens in Globe"))
                    .child(self.tokens(cx)),
            )
    }
}

/// The name of a project's folder, with the one around it if another project here
/// has the same name.
fn folder(project: &Path, all: &[(PathBuf, u64)]) -> String {
    let name = |path: &Path| {
        let name = path.file_name().unwrap_or(path.as_os_str());
        name.to_string_lossy().into_owned()
    };
    let same = all.iter().filter(|(other, _)| name(other) == name(project));
    match project.parent().filter(|_| same.count() > 1) {
        Some(parent) => format!("{}/{}", name(parent), name(project)),
        None => name(project),
    }
}

fn column(gap: f32) -> Div {
    div().w_full().flex().flex_col().gap(px(gap))
}

fn muted(text: impl Into<SharedString>) -> Div {
    div().text_color(ui::MUTED).child(text.into())
}

fn heading(text: &'static str) -> Div {
    div()
        .text_color(ui::STRONG)
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
}

fn dot(provider: Provider) -> Div {
    let dot = div().size(px(8.)).flex_shrink_0().rounded_full();
    dot.bg(colour(provider))
}

fn named(provider: Provider, name: &'static str) -> Div {
    let name = div().font_weight(FontWeight::SEMIBOLD).child(name);
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(dot(provider))
        .child(name.text_color(ui::STRONG))
}

/// The round number at the top of a chart, one or two steps above the highest.
fn top(highest: u64) -> u64 {
    let mut unit = 1_u64;
    while let Some(next) = unit.checked_mul(10).filter(|next| *next <= highest) {
        unit = next;
    }
    let steps = [1, 2, 4, 6, 8, 10].map(|step| unit.saturating_mul(step));
    let fits = steps.into_iter().find(|step| *step >= highest);
    fits.unwrap_or(highest).max(2)
}

/// One column for each day, Claude Code below Codex.
fn chart(days: &[Day]) -> Div {
    let sum = |day: &Day| day.used.iter().fold(0_u64, |sum, n| sum.saturating_add(*n));
    let top = top(days.iter().map(sum).max().unwrap_or_default());
    let height = |count: u64| px(f32::from(CHART) * (count as f64 / top as f64) as f32);
    let line = |at: u64| {
        div()
            .absolute()
            .left_0()
            .right_0()
            .bottom(height(at))
            .h(px(1.))
            .bg(ui::BORDER)
            .child(
                div()
                    .absolute()
                    .right_0()
                    .bottom(px(2.))
                    .text_size(px(11.))
                    .line_height(px(14.))
                    .text_color(ui::MUTED)
                    .child(short(at)),
            )
    };
    let columns = days.iter().enumerate().map(|(at, day)| {
        let date = day.date.strftime("%A, %B %-d").to_string();
        let parts: Vec<String> = PROVIDERS
            .iter()
            .zip(day.used)
            .filter(|(_, count)| *count > 0)
            .map(|(provider, count)| format!("{} {}", provider.name(), short(count)))
            .collect();
        let says = match parts.is_empty() {
            true => format!("{date}: nothing"),
            false => format!("{date}: {}", parts.join(", ")),
        };
        // The last that is drawn has the round end.
        let last = day.used.iter().rposition(|count| *count > 0);
        let parts = PROVIDERS.into_iter().zip(day.used).enumerate();
        let parts = parts.filter(|(_, (_, count))| *count > 0);
        div()
            .id(("usage-day", at))
            .debug_selector(move || format!("usage-day-{at}"))
            .role(Role::Image)
            .aria_label(says.clone())
            .tooltip(Tip::view(says))
            .flex_1()
            .h_full()
            .flex()
            .flex_col_reverse()
            .items_center()
            .gap(px(2.))
            .rounded(px(3.))
            .hover(|day| day.bg(ui::HOVER))
            .children(parts.map(|(part, (provider, count))| {
                div()
                    .w_full()
                    .max_w(px(24.))
                    // A day with a little must not look like one with nothing.
                    .h(height(count).max(px(2.)))
                    .when(Some(part) == last, |part| part.rounded_t(px(3.)))
                    .bg(colour(provider))
            }))
    });
    let both = [0, 1].map(|at| days.iter().any(|day| day.used[at] > 0));
    let legend = PROVIDERS.into_iter().zip(both).filter(|(_, any)| *any);
    let legend = legend.map(|(provider, _)| {
        let name = div().text_color(ui::MUTED).child(provider.name());
        let entry = div().flex().items_center().gap(px(6.)).text_size(px(12.));
        entry.child(dot(provider)).child(name)
    });
    let end = |day: Option<&Day>| {
        let date = day.map(|day| day.date.strftime("%B %-d").to_string());
        div().children(date)
    };
    column(8.)
        .child(div().flex().gap(px(14.)).children(legend))
        .child(
            div()
                .relative()
                .w_full()
                .h(CHART + px(18.))
                .child(line(0))
                .child(line(top / 2))
                .child(line(top))
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right(px(40.))
                        .bottom_0()
                        .h(CHART)
                        .flex()
                        .gap(px(2.))
                        .children(columns),
                ),
        )
        .child(
            div()
                .flex()
                .justify_between()
                .pr(px(40.))
                .text_size(px(12.))
                .text_color(ui::MUTED)
                .child(end(days.first()))
                .child(end(days.last())),
        )
}

/// The start of a row, with all of a long name beside the pointer.
fn name(list: &'static str, name: String) -> Stateful<Div> {
    div()
        .id(SharedString::from(format!("{list}-{name}")))
        .w(px(190.))
        .truncate()
        // A shorter one is all there.
        .when(name.chars().count() > 20, |el| {
            el.tooltip(Tip::view(name.clone()))
        })
        .child(name)
}

/// The most used first, each with a bar beside its number.
fn list(title: &'static str, mut rows: Vec<(String, Option<Provider>, u64)>) -> Div {
    let most = rows.first().map_or(1, |(_, _, count)| (*count).max(1));
    // One more would only be named "1 more".
    if rows.len() > ROWS + 1 {
        let rest = rows.split_off(ROWS);
        let sum = rest
            .iter()
            .fold(0_u64, |sum, row| sum.saturating_add(row.2));
        rows.push((format!("{} more", rest.len()), None, sum));
    }
    column(8.)
        .child(heading(title))
        .children(rows.into_iter().map(|(what, provider, count)| {
            let part = (count as f64 / most as f64).min(1.) as f32;
            let bar = provider.map_or(ui::FAINT, colour);
            div()
                .flex()
                .items_center()
                .gap(px(14.))
                .child(name(title, what))
                .child(
                    div().flex_1().h(px(8.)).child(
                        div()
                            .h_full()
                            .w(relative(part))
                            .min_w(px(2.))
                            .rounded_r(px(3.))
                            .bg(bar),
                    ),
                )
                .child(
                    div()
                        .w(px(60.))
                        .text_right()
                        .text_color(ui::STRONG)
                        .child(short(count)),
                )
        }))
}

#[cfg(test)]
mod tests;
