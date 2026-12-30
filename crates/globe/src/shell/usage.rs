//! Settings → Usage: how much of the user's plans is used, and the tokens of
//! every turn since Globe began to count.
use crate::{
    accounts::Provider,
    archive::Archive,
    models::{Catalog, Model},
    ui::{self, Shade, Tip, button},
    usage::{self, NEAR, meter, short},
};
use globe_core::usage::{Estimate, Limit, Limits, Tokens};
use globe_engine::usage::{Backend, Entry, Ledger};
use gpui::{prelude::*, *};
use jiff::{SignedDuration, Timestamp, ToSpan, tz::TimeZone};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

const PLANS: [Provider; 2] = [Provider::Claude, Provider::Codex];
const PROVIDERS: [Provider; 3] = [Provider::Claude, Provider::Codex, Provider::Acp];
/// How many days a chart can show, beside the limit that lasts five hours.
const DAYS: [i64; 3] = [7, 30, 90];
/// How long the page waits before it reads the counts again while agents work.
const REST: Duration = Duration::from_secs(3);
/// A list says no more than this, and adds up the rest.
const ROWS: usize = 6;
const CHART: Pixels = px(150.);

fn colour(provider: Provider) -> Shade {
    match provider {
        Provider::Claude => Shade::Fixed(0xe76624ff, 0xff8a4dff),
        Provider::Codex => Shade::Fixed(0x338cedff, 0x6db1ffff),
        Provider::Acp => Shade::Fixed(0x68ccb0ff, 0x9bead6ff),
    }
}

/// All but what came from the cache. That is most of what a model reads, and
/// providers charge far less for it, so it would hide the rest.
fn fresh(tokens: &Tokens) -> u64 {
    let read = tokens.input.saturating_add(tokens.cache_write);
    read.saturating_add(tokens.output)
}

/// What the tokens weigh against each other: about what providers charge for them,
/// against one that a model reads for the first time. Claude Code keeps what it wrote
/// to the cache for an hour, which costs twice as much. In tenths, so that they add up
/// without a rounding. Models differ in price too, but no CLI says by how much.
fn weight(tokens: &Tokens) -> u64 {
    let parts = [
        (tokens.input, 10),
        (tokens.cache_write, 20),
        (tokens.cache_read, 1),
        (tokens.output, 50),
    ];
    let parts = parts.map(|(count, tenths)| count.saturating_mul(tenths));
    parts.into_iter().fold(0, u64::saturating_add)
}

/// A stretch of time on the chart, such as a day.
#[derive(Clone, Debug, PartialEq)]
struct Part {
    from: Timestamp,
    /// As in "Friday, December 26" or "1:06 AM to 2:06 AM".
    name: String,
    /// For the ends of the chart.
    short: String,
    /// Fresh tokens, in the order of [`PROVIDERS`].
    used: [u64; PROVIDERS.len()],
}

/// The last days, today last.
fn days(count: i64, now: Timestamp, zone: &TimeZone) -> Vec<Part> {
    let today = now.to_zoned(zone.clone()).date();
    let day = |n: i64| {
        let date = today.saturating_sub((count - 1 - n).days());
        Some(Part {
            from: date.to_zoned(zone.clone()).ok()?.timestamp(),
            name: date.strftime("%A, %B %-d").to_string(),
            short: date.strftime("%B %-d").to_string(),
            used: [0; PROVIDERS.len()],
        })
    };
    (0..count).filter_map(day).collect()
}

/// The five hours of a limit that starts again then.
fn hours(resets: Timestamp, zone: &TimeZone) -> Vec<Part> {
    let clock = |at: Timestamp| {
        let at = at.to_zoned(zone.clone());
        at.strftime("%-I:%M %p").to_string()
    };
    let hour = |n: i64| {
        let from = resets
            .saturating_sub(SignedDuration::from_hours(5 - n))
            .ok()?;
        let to = from.saturating_add(SignedDuration::from_hours(1)).ok()?;
        Some(Part {
            from,
            name: format!("{} to {}", clock(from), clock(to)),
            short: clock(from),
            used: [0; PROVIDERS.len()],
        })
    };
    (0..5).filter_map(hour).collect()
}

/// What something used in a range.
#[derive(Clone, Debug, Default, PartialEq)]
struct Sum {
    weight: u64,
    tokens: Tokens,
    records: usize,
}

impl Sum {
    fn add(&mut self, tokens: Tokens) {
        self.records += 1;
        self.weight = self.weight.saturating_add(weight(&tokens));
        self.tokens += tokens;
    }

    fn take(&mut self, other: &Self) {
        self.records += other.records;
        self.weight = self.weight.saturating_add(other.weight);
        self.tokens += other.tokens;
    }
}

/// A thread, as the counts know it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Thread {
    provider: Provider,
    id: String,
    project: PathBuf,
}

/// The same model ID can run on several backends.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct UsedModel {
    provider: Provider,
    id: String,
    backend: Backend,
}

impl UsedModel {
    fn name(&self, catalog: &globe_engine::models::Catalog) -> String {
        let choice = Model {
            provider: self.provider,
            ..Model::default()
        };
        match &self.backend {
            Backend::BuiltIn => catalog.author(&choice, &self.id),
            Backend::Custom(backend) => catalog.name(&Model {
                id: Some(self.id.clone()),
                backend: Some(backend.clone()),
                ..choice
            }),
            Backend::Unknown => format!("{} · unknown backend", self.id),
        }
    }
}

/// What a range adds up to.
#[derive(Debug, Default, PartialEq)]
struct Report {
    parts: Vec<Part>,
    total: Sum,
    estimate: Estimate,
    /// The most used first.
    models: Vec<(UsedModel, Sum)>,
    projects: Vec<(PathBuf, Sum)>,
    threads: Vec<(Thread, Sum)>,
}

fn ranked<K: Ord>(sums: impl IntoIterator<Item = (K, Sum)>) -> Vec<(K, Sum)> {
    let mut list: Vec<_> = sums.into_iter().filter(|(_, sum)| sum.weight > 0).collect();
    list.sort_by(|(a, more), (b, less)| less.weight.cmp(&more.weight).then_with(|| a.cmp(b)));
    list
}

impl Report {
    /// Adds up everything from the first part on, or only what belongs to one
    /// provider's plan. A reply counts when it ended.
    fn new(entries: &[Entry], parts: Vec<Part>, only: Option<Provider>) -> Self {
        let mut report = Self {
            parts,
            ..Self::default()
        };
        let (mut models, mut projects) = (HashMap::new(), HashMap::new());
        let mut threads = HashMap::new();
        for entry in entries {
            // Claude Code never offered custom backends, even on older lines.
            let backend = match (&entry.backend, entry.provider) {
                (Backend::Unknown, Provider::Claude) => &Backend::BuiltIn,
                (backend, _) => backend,
            };
            if only
                .is_some_and(|provider| provider != entry.provider || *backend != Backend::BuiltIn)
            {
                continue;
            }
            let at = i64::try_from(entry.at_ms).ok();
            let Some(at) = at.and_then(|at| Timestamp::from_millisecond(at).ok()) else {
                continue;
            };
            let begun = report.parts.partition_point(|part| part.from <= at);
            let Some(part) = begun.checked_sub(1).and_then(|i| report.parts.get_mut(i)) else {
                continue;
            };
            for (used, provider) in part.used.iter_mut().zip(PROVIDERS) {
                if provider == entry.provider {
                    *used = used.saturating_add(fresh(&entry.tokens));
                }
            }
            let thread = Thread {
                provider: entry.provider,
                id: entry.thread.clone(),
                project: entry.project.clone(),
            };
            let model = UsedModel {
                provider: entry.provider,
                id: entry.model.clone(),
                backend: backend.clone(),
            };
            let sums: [&mut Sum; 4] = [
                &mut report.total,
                models.entry(model).or_default(),
                projects.entry(entry.project.clone()).or_default(),
                threads.entry(thread).or_default(),
            ];
            for sum in sums {
                sum.add(entry.tokens);
            }
        }
        report.models = ranked(models);
        report.projects = ranked(projects);
        report.threads = ranked(threads);
        report
    }
}

/// A range that the page can show.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Range {
    /// The five hours of the limit that starts again then, in seconds since 1970.
    Limit(Provider, i64),
    Days(i64),
}

impl Range {
    fn parts(self, now: Timestamp, zone: &TimeZone) -> Vec<Part> {
        match self {
            Self::Days(count) => days(count, now, zone),
            Self::Limit(_, resets) => match Timestamp::from_second(resets) {
                Ok(resets) => hours(resets, zone),
                Err(_) => Vec::new(),
            },
        }
    }

    /// The provider whose limit it is.
    fn provider(self) -> Option<Provider> {
        match self {
            Self::Limit(provider, _) => Some(provider),
            Self::Days(_) => None,
        }
    }

    fn name(self) -> String {
        match self {
            Self::Limit(provider, _) => format!("{}’s 5-hour limit", provider.name()),
            Self::Days(count) => format!("{count} days"),
        }
    }
}

/// The limits of five hours that have begun, with how much of each is used.
fn limits(cx: &App) -> Vec<(Range, u8)> {
    let now = usage::now().as_second();
    let of = |provider| {
        let limits = usage::plan(provider, cx)?.iter();
        let mut lasting = limits.filter(|limit| limit.lasts_five_hours() && !limit.over(now));
        let limit = lasting.find(|limit| limit.model.is_none())?;
        Some((Range::Limit(provider, limit.resets?), limit.used))
    };
    PLANS.into_iter().filter_map(of).collect()
}

fn current_limits(reports: &[(Range, Report)], cx: &App) -> bool {
    let now = limits(cx).into_iter().map(|(range, _)| range);
    let then = reports.iter().map(|(range, _)| *range);
    now.eq(then.filter(|range| range.provider().is_some()))
}

#[derive(Default)]
enum State {
    #[default]
    Reading,
    Read {
        reports: Vec<(Range, Report)>,
        /// Nothing was ever counted.
        never: bool,
        unreadable: usize,
    },
    Failed(String),
}

/// The user wants to see the thread with this id.
pub(super) struct OpenThread(pub String);
impl EventEmitter<OpenThread> for UsageView {}

type Titles = Rc<dyn Fn(&App) -> HashMap<String, String>>;

pub(super) struct UsageView {
    archive: Option<Archive>,
    cached_limits: std::collections::BTreeMap<Provider, globe_engine::usage::limits::Snapshot>,
    state: State,
    /// What the user chose to see. Before that, it is what presses most.
    range: Option<Range>,
    reading: Option<Task<()>>,
    /// The page reads the counts again after this.
    soon: Option<Task<()>>,
    /// The names of the threads in the sidebar, by their ids.
    pub titles: Option<Titles>,
}

impl UsageView {
    pub fn new(archive: Option<Archive>, cx: &mut Context<Self>) -> Self {
        cx.observe_global::<usage::Plans>(|view, cx| {
            if let Some(archive) = &view.archive
                && let Some(provider) = cx.global::<usage::Plans>().full_check
                && let Some(plan) = usage::plan(provider, cx)
            {
                archive.cache_limits(provider, Limits(plan.to_owned()), true);
            }
            // A limit started again, or is heard of for the first time.
            if let State::Read { reports, .. } = &view.state
                && !current_limits(reports, cx)
            {
                view.check(cx);
            }
            cx.notify();
        })
        .detach();
        Self {
            archive,
            cached_limits: Default::default(),
            state: State::Reading,
            range: None,
            reading: None,
            soon: None,
            titles: None,
        }
    }

    /// The page opens again, on what presses most now.
    pub fn open(&mut self, cx: &mut Context<Self>) {
        self.range = None;
        self.check(cx);
    }

    /// Reads the counts again in a moment, because a thread has news.
    pub fn check_soon(&mut self, cx: &mut Context<Self>) {
        if self.soon.is_some() {
            return;
        }
        self.soon = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REST).await;
            let _ = this.update(cx, |view, cx| {
                view.soon = None;
                view.check(cx);
            });
        }));
    }

    /// The range on screen, with what it adds up to. A limit that is close comes
    /// first, because it is what brings people here.
    fn shown<'a>(&self, reports: &'a [(Range, Report)], cx: &App) -> Option<&'a (Range, Report)> {
        let find = |range: Range| {
            let same = |(there, _): &&(Range, Report)| match (range, *there) {
                // It can have started again since then.
                (Range::Limit(a, _), Range::Limit(b, _)) => a == b,
                (a, b) => a == b,
            };
            reports.iter().find(same)
        };
        let chosen = self.range.and_then(find);
        let pressing = || {
            let near = limits(cx).into_iter().filter(|(_, used)| *used >= NEAR);
            let (range, _) = near.max_by_key(|(_, used)| *used)?;
            find(range)
        };
        let month = || reports.iter().find(|(range, _)| *range == Range::Days(30));
        chosen.or_else(pressing).or_else(month)
    }

    /// Reads the counts again. The old ones stay until then.
    pub fn check(&mut self, cx: &mut Context<Self>) {
        let ledger = self.archive.as_ref().map(Archive::usage);
        let ranges = limits(cx).into_iter().map(|(range, _)| range);
        let ranges: Vec<_> = ranges.chain(DAYS.map(Range::Days)).collect();
        let read = cx.background_spawn(async move {
            let ledger = match ledger {
                Some(ledger) => ledger.recv().await.unwrap_or_else(|e| Err(e.to_string()))?,
                None => Ledger::default(),
            };
            let (now, zone) = (usage::now(), TimeZone::system());
            Ok((
                ranges
                    .into_iter()
                    .map(|range| {
                        let parts = range.parts(now, &zone);
                        let mut report = Report::new(&ledger.entries, parts, range.provider());
                        for (model, sum) in &report.models {
                            report.estimate.add(
                                sum.tokens,
                                sum.records,
                                ledger.prices.models.get(&model.id).copied(),
                            );
                        }
                        (range, report)
                    })
                    .collect::<Vec<_>>(),
                ledger.entries.is_empty(),
                ledger.unreadable,
                ledger.cached_limits,
            ))
        });
        self.reading = Some(cx.spawn(async move |this, cx| {
            let read: Result<_, String> = read.await;
            let _ = this.update(cx, |view, cx| {
                view.state = match read {
                    Ok((reports, never, unreadable, cached_limits)) => {
                        // The first plan can arrive while the first read is outstanding.
                        if !current_limits(&reports, cx) {
                            return view.check(cx);
                        }
                        view.cached_limits = cached_limits;
                        State::Read {
                            reports,
                            never,
                            unreadable,
                        }
                    }
                    Err(reason) => State::Failed(reason),
                };
                cx.notify();
            });
        }));
    }

    fn plans(&self, cx: &App) -> Div {
        let now = usage::now();
        let row = |limit: &Limit| {
            let used = limit.used_at(now.as_second());
            let resets = usage::resets(limit, now, cx);
            let spoken = match &resets {
                Some(at) => format!(
                    "{}, {used}% used, {}% left, resets {at}",
                    limit.name,
                    100 - used
                ),
                None => format!("{}, {used}% used, {}% left", limit.name, 100 - used),
            };
            div()
                .id(SharedString::from(format!("limit-row-{}", limit.key)))
                .role(Role::ListItem)
                .aria_label(spoken)
                .flex()
                .items_center()
                .gap(px(14.))
                .child(name("limit", limit.name.clone()))
                .child(meter(used, NEAR).flex_1().min_w(px(60.)).h(px(8.)))
                .child(
                    div()
                        .w(px(74.))
                        .text_right()
                        .text_color(ui::STRONG)
                        .child(format!("{}% left", 100 - used)),
                )
                .child(
                    div()
                        .w(px(190.))
                        .truncate()
                        .text_color(ui::MUTED)
                        .children(resets.map(|at| format!("Resets {at}"))),
                )
        };
        column(24.).children(PLANS.into_iter().filter_map(|provider| {
            globe_core::policy::current().driver(provider.driver()?).ok()?;
            let live = usage::plan(provider, cx);
            let cached = self.cached_limits.get(&provider);
            let limits = live.or_else(|| cached.map(|record|record.limits.0.as_slice())).unwrap_or_default();
            let checked = cx.try_global::<usage::Plans>()
                .and_then(|plans|plans.checked.get(&provider))
                .map(|at| at.as_millisecond())
                .or_else(|| cached.map(|record|record.checked_at_ms))
                .and_then(|ms|usage::past(ms.try_into().ok()?,cx));
            let caption = if live.is_none() {"Saved reading"} else {"Checked"};
            let title = div().flex().items_center().gap(px(12.))
                .child(named(provider, provider.name()))
                .children(checked.map(|time|muted(format!("{caption} · {time}"))));
            let card = column(10.).child(title);
            Some(match limits {
                [] if live.is_none() => card.child(muted("No saved limits yet.")),
                [] => card.child(div().text_color(ui::MUTED).child(format!(
                    "{} reports no limits. It does once you are signed in with a plan, and an API key has none.",
                    provider.name()
                ))),
                limits => card.children(limits.iter().map(row)),
            })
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
        let Some((shown, report)) = self.shown(reports, cx) else {
            return muted("Adding up…");
        };
        let ranges = reports.iter().enumerate().map(|(at, (range, _))| {
            button(("usage-range", at), range.name())
                .small()
                .selected(range == shown)
                .acts_on(range.name())
                .on_click(cx.listener({
                    let range = *range;
                    move |view, _: &String, _, cx| {
                        view.range = Some(range);
                        cx.notify();
                    }
                }))
        });
        let body = column(24.).child(div().flex().flex_wrap().gap(px(6.)).children(ranges));
        if report.models.is_empty() {
            return body
                .child(muted(match (never, shown) {
                    (true, _) => "Nothing yet. Globe counts from the next reply on.",
                    (_, Range::Limit(Provider::Codex, _)) => {
                        "No matching Codex replies for this limit. Daily totals also include custom and unknown backends."
                    }
                    (_, Range::Limit(..)) => {
                        "No reply in Globe has ended since this limit began. Other apps can use it up too."
                    }
                    _ => "No replies in these days.",
                }))
                .children(missing);
        }
        let read = report
            .total
            .tokens
            .input
            .saturating_add(report.total.tokens.cache_write);
        let figures = [
            (
                "Written",
                report.total.tokens.output,
                "What the models wrote, with what they thought",
            ),
            ("Read", read, "What the models read for the first time"),
            (
                "Read again",
                report.total.tokens.cache_read,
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
        let all = report.total.weight;
        let models = rows(&report.models, all, |model, sum| {
            Row::new(model.name(catalog), Some(model.provider), sum, all)
        });
        let projects = rows(&report.projects, all, |project, sum| {
            Row::new(folder(project, &report.projects), None, sum, all)
        });
        let titles = self.titles.as_ref().map(|titles| titles(cx));
        let threads = threads(report, &titles.unwrap_or_default());
        let (by, of) = match shown {
            Range::Limit(Provider::Codex, _) => (
                "Written and read by hour",
                "Shares cover completed replies in Globe through Codex’s own backend. Daily totals also include custom and unknown backends.",
            ),
            Range::Limit(..) => (
                "Written and read by hour",
                "Shares are of what Globe’s replies used, not of the whole limit. A reply counts once it ends, and other apps aren’t in it.",
            ),
            Range::Days(_) => (
                "Written and read by day",
                "Shares are of what Globe’s replies used. A reply counts once it ends.",
            ),
        };
        body.child(div().flex().gap(px(10.)).children(figures))
            .child(estimate_summary(&report.estimate, &report.total.tokens))
            .child(heading(by))
            .child(chart(&report.parts))
            .child(muted(format!(
                "{of} One token written counts as five that were read, and ten from the cache count as one. Every model counts the same, though a large one uses up more of a limit than a small one. The chart leaves out what came from the cache."
            )))
            .child(list("By thread", threads, cx))
            .child(list("By project", projects, cx))
            .child(list("By model", models, cx))
            .children(missing)
    }
}

fn estimate_summary(estimate: &Estimate, tokens: &Tokens) -> Div {
    let charge = if estimate.records == estimate.unpriced {
        "No local prices for these models. Add rates to usage-prices.json to estimate costs."
            .to_owned()
    } else {
        let mut text = format!("Estimated API cost ${:.4}", estimate.cost);
        if estimate.unpriced > 0 {
            text.push_str(&format!(" · {} unpriced records", estimate.unpriced));
        }
        if tokens.cache_read > 0 {
            text.push_str(&match estimate.savings_status() {
                "unavailable" => " · Cache savings unavailable".to_string(),
                "partial" => format!(" · At least ${:.4} saved by caching", estimate.savings),
                _ => format!(" · ${:.4} saved by caching", estimate.savings),
            });
        }
        text
    };
    let input = tokens
        .input
        .saturating_add(tokens.cache_write)
        .saturating_add(tokens.cache_read);
    let hit = (input > 0).then(|| {
        format!(
            " · {:.1}% of input from cache",
            100. * tokens.cache_read as f64 / input as f64
        )
    });
    column(6.)
        .debug_selector(|| "usage-estimate".into())
        .child(div().text_color(ui::STRONG).child(format!(
            "{} total tokens{}",
            short(tokens.total()),
            hit.unwrap_or_default()
        )))
        .child(muted(charge))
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
fn folder<T>(project: &Path, all: &[(PathBuf, T)]) -> String {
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

/// One column for each day or hour, stacked by provider.
fn chart(days: &[Part]) -> Div {
    let sum = |day: &Part| day.used.iter().fold(0_u64, |sum, n| sum.saturating_add(*n));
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
        let date = &day.name;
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
    let legend = PROVIDERS
        .into_iter()
        .enumerate()
        .filter(|(at, _)| days.iter().any(|day| day.used[*at] > 0));
    let legend = legend.map(|(_, provider)| {
        let name = div().text_color(ui::MUTED).child(provider.name());
        let entry = div().flex().items_center().gap(px(6.)).text_size(px(12.));
        entry.child(dot(provider)).child(name)
    });
    let end = |day: Option<&Part>| div().children(day.map(|day| day.short.clone()));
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

/// A line of a list.
struct Row {
    name: String,
    provider: Option<Provider>,
    /// Of everything in the range, from 0 to 1.
    share: f64,
    tip: String,
    /// The thread that a click opens.
    thread: Option<String>,
}

impl Row {
    fn new(name: String, provider: Option<Provider>, sum: &Sum, all: u64) -> Self {
        let Tokens {
            input,
            output,
            cache_read,
            cache_write,
        } = sum.tokens;
        let read = short(input.saturating_add(cache_write));
        let (written, again) = (short(output), short(cache_read));
        Self {
            tip: format!("{name}\nWritten {written} · Read {read} · Read again {again}"),
            name,
            provider,
            share: sum.weight as f64 / all.max(1) as f64,
            thread: None,
        }
    }
}

/// "42%", or "< 1%" for what is there and would round to nothing.
fn percent(share: f64) -> String {
    match (share * 100.).round() {
        ..1. => "< 1%".into(),
        percent => format!("{percent}%"),
    }
}

/// The first few of a list, and one row for all the others.
fn rows<K>(ranked: &[(K, Sum)], all: u64, row: impl Fn(&K, &Sum) -> Row) -> Vec<Row> {
    // One more would only be named "1 more".
    let shown = match ranked.len() {
        few if few <= ROWS + 1 => few,
        _ => ROWS,
    };
    let (first, rest) = ranked.split_at(shown);
    let mut rows: Vec<_> = first.iter().map(|(key, sum)| row(key, sum)).collect();
    if !rest.is_empty() {
        let mut sum = Sum::default();
        rest.iter().for_each(|(_, more)| sum.take(more));
        rows.push(Row::new(format!("{} more", rest.len()), None, &sum, all));
    }
    rows
}

/// The threads of a report. Those that nobody could open now share one row.
fn threads(report: &Report, titles: &HashMap<String, String>) -> Vec<Row> {
    let all = report.total.weight;
    let known = |thread: &Thread| titles.get(&thread.id);
    let (there, gone): (Vec<_>, Vec<_>) = report
        .threads
        .iter()
        .partition(|(thread, _)| known(thread).is_some());
    let mut others = Sum::default();
    gone.iter().for_each(|(_, sum)| others.take(sum));
    let there = there
        .into_iter()
        .map(|(thread, sum)| (Some(thread), sum.clone()));
    let ranked = ranked(there.chain([(None, others)]));
    rows(&ranked, all, |thread, sum| {
        let Some((thread, title)) = thread.and_then(|thread| Some((thread, known(thread)?))) else {
            let count = match gone.len() {
                1 => "1 other thread".to_owned(),
                count => format!("{count} other threads"),
            };
            let mut row = Row::new(count, None, sum, all);
            row.tip += "\nTheir projects are closed, or they were removed";
            return row;
        };
        let project = folder(&thread.project, &report.projects);
        let same = |(other, _): &&(Option<&Thread>, Sum)| {
            other.is_some_and(|other| other.id != thread.id && known(other) == Some(title))
        };
        let name = match ranked.iter().any(|entry| same(&entry)) {
            true => format!("{title} · {project}"),
            false => title.clone(),
        };
        let mut row = Row::new(name, Some(thread.provider), sum, all);
        row.tip += &format!("\nIn {project}");
        row.thread = Some(thread.id.clone());
        row
    })
}

/// The most used first, each with a bar beside its share.
fn list(title: &'static str, rows: Vec<Row>, cx: &mut Context<UsageView>) -> Div {
    let most = rows
        .iter()
        .map(|row| row.share)
        .fold(f64::MIN_POSITIVE, f64::max);
    let rows = rows.into_iter().enumerate().map(|(at, row)| {
        let part = (row.share / most).min(1.) as f32;
        let bar = row.provider.map_or(ui::FAINT, colour);
        let says = format!("{}, {}", row.name, percent(row.share));
        let line = [
            div()
                .w(px(190.))
                .truncate()
                .font_weight(FontWeight::NORMAL)
                .child(row.name),
            div().flex_1().h(px(8.)).child(
                div()
                    .h_full()
                    .w(relative(part))
                    .min_w(px(2.))
                    .rounded_r(px(3.))
                    .bg(bar),
            ),
            div()
                .w(px(60.))
                .text_right()
                .text_color(ui::STRONG)
                .child(percent(row.share)),
        ];
        match row.thread {
            // So that Tab reaches it, and the ground stands out around the text.
            Some(id) => button(("usage-thread", at), format!("Open {says}"))
                .quiet()
                .tip(row.tip)
                .mx(px(-8.))
                .px(px(8.))
                .gap(px(14.))
                .children(line)
                .acts_on(id)
                .on_click(cx.listener(|_, id: &String, _, cx| cx.emit(OpenThread(id.clone()))))
                .into_any_element(),
            None => div()
                .id(SharedString::from(format!("{title}-{at}")))
                .role(Role::ListItem)
                .aria_label(says)
                .flex()
                .items_center()
                .gap(px(14.))
                .tooltip(Tip::view(row.tip))
                .children(line)
                .into_any_element(),
        }
    });
    column(8.).child(heading(title)).children(rows)
}

#[cfg(test)]
mod tests;
