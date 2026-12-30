//! The panel that sets a model and, for a chat, its effort. It reports each choice as it is made,
//! and its caller owns the thread or space the choice applies to.
use crate::{
    accounts::Provider,
    effort::{self, Fade, Gauge},
    glyph, logo,
    models::{self, Catalog, Entry, Group, Model, State},
    motion::reduce_motion,
    press::{Fixed, Press},
    ui::{self, ACCENT, ON_ACCENT, button},
};
use globe_core::runtime::ACCOUNTS;
use gpui::{prelude::*, *};
use gpui_component::input::{
    Enter, Escape, IndentInline, Input, InputEvent, InputState, MoveDown, MoveLeft, MoveRight,
    MoveUp, OutdentInline,
};

const LIST: Pixels = px(346.);
/// The slider, the space on both sides of it and the line before them.
const EFFORT: Pixels = px(109.);
const BESIDE: Pixels = px(12.);
const TALLEST: Pixels = px(420.);
/// Room for seven names on the slider.
const SHORTEST: Pixels = px(250.);
const SEARCH: Pixels = px(40.);
const ROW: Pixels = px(33.);
const GAP: Pixels = px(3.);
const INSET: Pixels = px(6.);
const CORNER: Pixels = px(16.);
/// Space kept between the popover and the window's edge.
const MARGIN: Pixels = px(8.);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Picked {
    Model(Model),
    /// In launch order, with the composer's model first. Always at least two.
    Models(Vec<Model>),
    Effort(String),
    /// An agent is missing, and the user wants to set it up.
    Accounts,
    /// Close the panel. Everything picked before this already applies.
    Done,
}

impl EventEmitter<Picked> for ModelPicker {}

#[derive(Clone, Copy, PartialEq, Action)]
#[action(no_json)]
pub(crate) enum PickerShortcut {
    PreviousProvider,
    NextProvider,
    Jump(usize),
}

#[derive(Clone, Debug)]
struct Version {
    model: Model,
    /// The number alone. `None` when the name does not hold exactly one.
    number: Option<String>,
    name: String,
}

#[derive(Clone, Debug)]
struct Family {
    name: String,
    /// Newest first, and never empty.
    versions: Vec<Version>,
    scroll: ScrollHandle,
}

#[derive(Clone, Debug)]
enum Kind {
    Family(Family),
    /// An id that no provider lists, for one that could still know it.
    Typed {
        model: Model,
        group: String,
    },
    Title(String),
    Note(Option<Provider>, &'static str),
}

struct Row {
    kind: Kind,
    /// Whether another provider's rows end just above.
    divided: bool,
}

/// The effort half of the panel.
struct Dial {
    chosen: Option<String>,
    track: Bounds<Pixels>,
    /// The model whose level a drag is setting.
    dragging: Option<Model>,
    fade: Option<Fade>,
}

pub(crate) struct ModelPicker {
    search: Entity<InputState>,
    current: Model,
    board: bool,
    /// Only a new Git chat offers multiple runs. Empty means just `current`.
    runs: Option<Vec<Model>>,
    dial: Option<Dial>,
    rows: Vec<Row>,
    /// Wide enough for the longest family name, so that the newest versions form a column.
    names: Pixels,
    /// The model that the keys, a search or a click last settled on.
    highlight: Option<Model>,
    /// The model under the pointer. It is highlighted instead, until the pointer reaches the effort
    /// column, which returns to `highlight`.
    hovered: Option<Model>,
    /// Whether the arrow keys act on the slider. The search field keeps the keyboard either way.
    on_effort: bool,
    scroll: UniformListScrollHandle,
}

/// Splits "GPT-6.3-Astra" into "GPT Astra" and "6.3". A name has to hold exactly one version.
fn split(name: &str) -> Option<(String, String)> {
    let numeric = |word: &str| {
        word.split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
    };
    let (numbers, words): (Vec<&str>, Vec<&str>) = name
        .split([' ', '-'])
        .filter(|word| !word.is_empty())
        .partition(|word| numeric(word));
    match numbers[..] {
        [number] if !words.is_empty() => Some((words.join(" "), number.into())),
        _ => None,
    }
}

fn place(provider: Provider, backend: Option<&str>) -> String {
    let provider = match provider {
        Provider::Claude => "claude",
        Provider::Codex => "codex",
        Provider::Acp => "acp",
    };
    match backend {
        Some(backend) => format!("{provider}-{backend}"),
        None => provider.into(),
    }
}

fn selector(model: &Model) -> String {
    let id = model.id.as_deref().unwrap_or_default();
    match &model.backend {
        Some(backend) => format!("model-{backend}-{id}"),
        None => format!("model-{id}"),
    }
}

impl Family {
    fn collect(group: &Group, entries: &[&Entry]) -> Vec<Self> {
        let mut families: Vec<Self> = Vec::new();
        for entry in entries {
            let (name, number) = match split(&entry.name) {
                Some((name, number)) => (name, Some(number)),
                None => (entry.name.clone(), None),
            };
            let version = Version {
                model: group.model(&entry.id),
                number,
                name: entry.name.clone(),
            };
            match families
                .iter_mut()
                .find(|f| f.name == name && version.number.is_some())
            {
                Some(family) => family.versions.push(version),
                None => families.push(Self {
                    name,
                    versions: vec![version],
                    scroll: ScrollHandle::new(),
                }),
            }
        }
        for family in &mut families {
            family.versions.sort_by_cached_key(|version| {
                let number = version.number.as_deref().unwrap_or_default();
                std::cmp::Reverse(
                    number
                        .split('.')
                        .map(|part| part.parse::<u64>().unwrap_or(0))
                        .collect::<Vec<_>>(),
                )
            });
        }
        families
    }
}

/// Whether every word of a search fits a model. A number has to begin its version, so that
/// "opus 5" finds 5.6 and 5 but not 4.5.
fn matches(group: &Group, entry: &Entry, query: &str) -> bool {
    let version = split(&entry.name).map(|(_, number)| number);
    let text = format!(
        "{} {} {} {} {}",
        group.provider.name(),
        group.name,
        entry.name,
        entry.id,
        entry.resolved
    )
    .to_lowercase();
    query.split_whitespace().all(|word| match &version {
        Some(version) if word.bytes().all(|b| b.is_ascii_digit() || b == b'.') => {
            version.starts_with(word)
        }
        _ => text.contains(&word.to_lowercase()),
    })
}

/// Names a model by the id its provider lists, because a saved chat can hold the id behind an alias.
fn canonical(catalog: &Catalog, model: &Model) -> Model {
    match catalog.listed(model) {
        Some((group, entry)) => group.model(&entry.id),
        None => catalog.settle(model),
    }
}

fn rows(catalog: &Catalog, current: &Model, query: &str, board: bool) -> Vec<Row> {
    let allowed =
        |group: &&Group| !board || (group.provider != Provider::Acp && group.backend.is_none());
    let current = canonical(catalog, current);
    let mut rows: Vec<Row> = Vec::new();
    let mut known = false;
    for group in catalog.groups().iter().filter(allowed) {
        let found: Vec<&Entry> = group
            .entries
            .iter()
            .filter(|entry| matches(group, entry, query))
            .collect();
        known |= found.iter().any(|entry| {
            entry.id.eq_ignore_ascii_case(query) || entry.resolved.eq_ignore_ascii_case(query)
        });
        let mut families = Family::collect(group, &found);
        // A typed id is not in the list, but it is what the next prompt goes to.
        if query.is_empty()
            && current.provider == group.provider
            && current.backend == group.backend
            && catalog.listed(&current).is_none()
            && let Some(id) = &current.id
        {
            families.insert(
                0,
                Family {
                    name: id.clone(),
                    versions: vec![Version {
                        model: current.clone(),
                        number: None,
                        name: id.clone(),
                    }],
                    scroll: ScrollHandle::new(),
                },
            );
        }
        let mut kinds: Vec<Kind> = families.into_iter().map(Kind::Family).collect();
        if query.is_empty() && group.entries.is_empty() {
            let note = match group.state {
                State::Loading => "Loading models…",
                State::Ready => "No models listed. Type an ID above.",
                State::Failed(reason) => reason,
            };
            kinds.push(Kind::Note(Some(group.provider), note));
        }
        if group.backend.is_some() && !kinds.is_empty() {
            kinds.insert(0, Kind::Title(group.name.clone()));
        }
        let follows = !rows.is_empty();
        rows.extend(kinds.into_iter().enumerate().map(|(i, kind)| Row {
            kind,
            divided: follows && i == 0,
        }));
    }
    // A new model can be typed before its CLI lists it. These rows are never highlighted first.
    if !query.is_empty() && (rows.is_empty() || (query.contains('-') && !known)) {
        let follows = !rows.is_empty();
        let typed = catalog
            .groups()
            .iter()
            .filter(allowed)
            .filter(|group| group.model(query).validate().is_ok())
            .enumerate()
            .map(|(i, group)| Row {
                kind: Kind::Typed {
                    model: group.model(query),
                    group: group.name.clone(),
                },
                divided: follows && i == 0,
            });
        rows.extend(typed);
    }
    if rows.is_empty() {
        rows.push(Row {
            kind: Kind::Note(None, "No models found"),
            divided: false,
        });
    }
    rows
}

impl ModelPicker {
    pub fn new(current: Model, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search or type a model ID"));
        cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.on_effort = false;
                this.arrange(cx);
                this.start(cx);
            }
        })
        .detach();
        cx.observe_global::<Catalog>(Self::reload).detach();
        let mut picker = Self {
            search,
            current,
            board: false,
            runs: None,
            dial: None,
            rows: Vec::new(),
            names: Pixels::ZERO,
            highlight: None,
            hovered: None,
            on_effort: false,
            scroll: UniformListScrollHandle::new(),
        };
        picker.arrange(cx);
        picker.start(cx);
        models::refresh(cx);
        picker
    }

    pub fn for_board(mut self, cx: &mut Context<Self>) -> Self {
        self.board = true;
        self.arrange(cx);
        self.start(cx);
        self
    }

    /// Adds the effort slider, starting from the level the chat's user chose, if any.
    pub fn with_effort(mut self, chosen: Option<String>) -> Self {
        self.dial = Some(Dial {
            chosen,
            track: Bounds::default(),
            dragging: None,
            fade: None,
        });
        self
    }

    pub fn with_runs(mut self, runs: Vec<Model>) -> Self {
        self.runs = Some(runs);
        self
    }

    pub fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.search.focus_handle(cx)
    }

    fn browsing(&self, cx: &App) -> bool {
        self.search.read(cx).value().trim().is_empty()
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let (held, hovered) = (self.highlight.take(), self.hovered.take());
        self.arrange(cx);
        self.highlight = held.filter(|model| self.find(model).is_some());
        if self.highlight.is_none() {
            self.start(cx);
        }
        self.hovered = hovered.filter(|model| self.find(model).is_some());
        cx.notify();
    }

    fn arrange(&mut self, cx: &App) {
        let query = self.search.read(cx).value();
        self.rows = rows(
            cx.global::<Catalog>(),
            &self.current,
            query.trim(),
            self.board,
        );
        let longest = self
            .rows
            .iter()
            .filter_map(|row| match &row.kind {
                Kind::Family(family) if family.versions[0].number.is_some() => {
                    Some(family.name.chars().count())
                }
                _ => None,
            })
            .max()
            .unwrap_or(0);
        self.names = px(longest as f32 * 7.6).clamp(px(78.), px(150.));
    }

    /// The model that is highlighted, which Enter picks.
    fn target(&self) -> Option<&Model> {
        self.hovered.as_ref().or(self.highlight.as_ref())
    }

    /// The highlighted model, when it is not the chat's own.
    fn other(&self, cx: &App) -> Option<Model> {
        let current = canonical(cx.global::<Catalog>(), &self.current);
        self.target().filter(|model| **model != current).cloned()
    }

    fn set_highlight(&mut self, model: Option<Model>, cx: &mut Context<Self>) {
        self.change(
            |this| {
                this.highlight = model;
                this.hovered = None;
            },
            cx,
        );
    }

    /// Highlights the current model, or in a search the first one that matches. A current model that
    /// is not listed yet leaves nothing highlighted, so that the effort column stays with it.
    fn start(&mut self, cx: &mut Context<Self>) {
        let model = if self.browsing(cx) {
            Some(canonical(cx.global::<Catalog>(), &self.current))
                .filter(|current| self.find(current).is_some())
        } else {
            self.rows.iter().find_map(|row| match &row.kind {
                Kind::Family(family) => Some(family.versions[0].model.clone()),
                _ => None,
            })
        };
        self.set_highlight(model, cx);
        self.reveal(ScrollStrategy::Center);
    }

    fn reveal(&self, strategy: ScrollStrategy) {
        let Some((row, version)) = self.target().and_then(|model| self.find(model)) else {
            self.scroll.scroll_to_item(0, strategy);
            return;
        };
        self.scroll.scroll_to_item(row, strategy);
        if let Kind::Family(family) = &self.rows[row].kind {
            family.scroll.scroll_to_item(version);
        }
    }

    /// Where a model is, as its row and its place among that row's versions.
    fn find(&self, model: &Model) -> Option<(usize, usize)> {
        self.rows
            .iter()
            .enumerate()
            .find_map(|(i, row)| match &row.kind {
                Kind::Family(family) => {
                    let version = family.versions.iter().position(|v| v.model == *model)?;
                    Some((i, version))
                }
                Kind::Typed { model: typed, .. } => (typed == model).then_some((i, 0)),
                Kind::Title(_) | Kind::Note(..) => None,
            })
    }

    /// What a row stands for when it is reached as a whole: its current version, or else its newest.
    fn stop(&self, row: &Row, current: &Model) -> Option<Model> {
        match &row.kind {
            Kind::Family(family) => Some(
                family
                    .versions
                    .iter()
                    .find(|version| version.model == *current)
                    .unwrap_or(&family.versions[0])
                    .model
                    .clone(),
            ),
            Kind::Typed { model, .. } => Some(model.clone()),
            Kind::Title(_) | Kind::Note(..) => None,
        }
    }

    fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if self.on_effort {
            self.turn(!forward, cx);
            return;
        }
        let current = canonical(cx.global::<Catalog>(), &self.current);
        let stops: Vec<Model> = self
            .rows
            .iter()
            .filter_map(|row| self.stop(row, &current))
            .collect();
        if stops.is_empty() {
            return;
        }
        let row = |model: &Model| self.find(model).map(|(row, _)| row);
        let held = self.target().and_then(row);
        let at = stops.iter().position(|stop| row(stop) == held);
        let next = match (at, forward) {
            (None, true) => 0,
            (None, false) => stops.len() - 1,
            (Some(at), true) => (at + 1) % stops.len(),
            (Some(at), false) => (at + stops.len() - 1) % stops.len(),
        };
        self.set_highlight(Some(stops[next].clone()), cx);
        self.reveal(ScrollStrategy::Nearest);
    }

    // The native picker shows all providers together. Number the highlighted
    // provider's versions, or all matches in display order during a search.
    fn numbered(&self, cx: &App) -> impl Iterator<Item = &Model> {
        let provider = self
            .browsing(cx)
            .then_some(self.highlight.as_ref().unwrap_or(&self.current));
        self.rows
            .iter()
            .filter_map(move |row| match &row.kind {
                Kind::Family(family)
                    if provider.is_none_or(|p| p.same_provider(&family.versions[0].model)) =>
                {
                    Some(family)
                }
                _ => None,
            })
            .flat_map(|family| family.versions.iter().map(|version| &version.model))
            .take(9)
    }

    fn jump_hint(&self, cx: &App) -> Option<Stateful<Div>> {
        if self.on_effort {
            return None;
        }
        let target = self.target()?;
        let slot = self.numbered(cx).position(|model| model == target)?;
        let key = PickerShortcut::Jump(slot).label(cx);
        if key.is_empty() {
            return None;
        }
        let mut tip = format!("Choose {}  {key}", models::name(target, cx));
        for (action, name) in [
            (PickerShortcut::PreviousProvider, "Previous provider"),
            (PickerShortcut::NextProvider, "Next provider"),
        ] {
            let shortcut = action.label(cx);
            if !shortcut.is_empty() {
                tip.push_str(&format!("\n{name}  {shortcut}"));
            }
        }
        Some(
            div()
                .id("model-jump-hint")
                .debug_selector(|| "model-jump-hint".into())
                .aria_label(tip.clone())
                .tooltip(ui::Tip::view(tip))
                .max_w(px(98.))
                .truncate()
                .mr(px(12.))
                .px(px(5.))
                .rounded(px(5.))
                .bg(ui::HOVER)
                .text_color(ui::MUTED)
                .text_size(px(11.))
                .child(key),
        )
    }

    fn navigate(&mut self, action: &PickerShortcut, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if self.search.read(cx).is_composing() {
            return;
        }
        if let PickerShortcut::Jump(slot) = action {
            let Some(model) = self.numbered(cx).nth(*slot).cloned() else {
                return;
            };
            self.pick(model, cx);
            if self.dial.is_none() {
                cx.emit(Picked::Done);
            } else {
                self.focus_effort(cx);
            }
            return;
        }
        let from = self
            .highlight
            .clone()
            .unwrap_or_else(|| self.current.clone());
        if !self.search.read(cx).value().is_empty() {
            self.search
                .update(cx, |search, cx| search.set_value("", window, cx));
            self.arrange(cx);
        }
        self.on_effort = false;
        let current = canonical(cx.global::<Catalog>(), &self.current);
        let mut providers = Vec::<&Model>::new();
        for row in &self.rows {
            if let Kind::Family(family) = &row.kind {
                let first = &family.versions[0].model;
                if providers
                    .last()
                    .is_none_or(|last| !last.same_provider(first))
                {
                    providers.push(first);
                }
            }
        }
        if providers.is_empty() {
            self.start(cx);
            return;
        }
        let at = providers
            .iter()
            .position(|model| model.same_provider(&from));
        let count = providers.len();
        let next = if *action == PickerShortcut::NextProvider {
            at.map_or(0, |at| (at + 1) % count)
        } else {
            (at.unwrap_or(0) + count - 1) % count
        };
        let selected = providers[next];
        let model = if selected.same_provider(&current) && self.find(&current).is_some() {
            current
        } else {
            selected.clone()
        };
        self.set_highlight(Some(model), cx);
        self.reveal(ScrollStrategy::Center);
    }

    /// Moves along a family's versions. The keys still move the caret in a search.
    fn step_version(&mut self, older: bool, cx: &mut Context<Self>) {
        if self.on_effort || !self.browsing(cx) {
            return;
        }
        cx.stop_propagation();
        let Some((row, version)) = self.target().and_then(|model| self.find(model)) else {
            return;
        };
        if let Kind::Family(family) = &self.rows[row].kind {
            let next = if older {
                version + 1
            } else {
                version.saturating_sub(1)
            };
            if let Some(version) = family.versions.get(next) {
                self.set_highlight(Some(version.model.clone()), cx);
                self.reveal(ScrollStrategy::Nearest);
            }
        }
    }

    fn switch_side(&mut self, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.set_highlight(self.target().cloned(), cx);
        self.on_effort = !self.on_effort && matches!(self.gauge(cx), Some(Ok(_)));
    }

    pub(crate) fn focus_effort(&mut self, cx: &mut Context<Self>) {
        self.hovered = None;
        self.on_effort = matches!(self.gauge(cx), Some(Ok(_)));
        cx.notify();
    }

    fn point_at(&mut self, model: &Model, cx: &mut Context<Self>) {
        if self.target() != Some(model) || self.on_effort {
            self.on_effort = false;
            self.change(|this| this.hovered = Some(model.clone()), cx);
        }
    }

    /// The model whose levels the effort column shows and sets: the highlighted one, or the chat's
    /// when nothing is highlighted.
    fn aim(&self, cx: &App) -> Model {
        self.target()
            .cloned()
            .unwrap_or_else(|| canonical(cx.global::<Catalog>(), &self.current))
    }

    fn gauge(&self, cx: &App) -> Option<Result<Gauge, String>> {
        let dial = self.dial.as_ref()?;
        Some(
            Gauge::read(&self.aim(cx), dial.chosen.as_deref(), cx).and_then(|gauge| {
                if gauge.levels.is_empty() {
                    Err("This agent manages its own effort.".into())
                } else {
                    Ok(gauge)
                }
            }),
        )
    }

    fn steps(&self, cx: &App) -> Option<(usize, usize)> {
        let gauge = self.gauge(cx)?.ok()?;
        Some((gauge.levels.len(), gauge.lit()))
    }

    /// Makes a change that can move the slider, which then starts from where it was before.
    fn change(&mut self, change: impl FnOnce(&mut Self), cx: &mut Context<Self>) {
        let before = self.steps(cx);
        change(self);
        let after = self.steps(cx);
        let still = reduce_motion(cx);
        if let Some(dial) = &mut self.dial {
            let from = match (before, after) {
                (Some((was, from)), Some((count, _))) if was == count && from > 0 && !still => from,
                (_, Some((_, lit))) => lit,
                _ => 0,
            };
            let number = dial.fade.map_or(1, |fade| fade.number + 1);
            dial.fade = Some(Fade { from, number });
        }
        cx.notify();
    }

    fn pick(&mut self, model: Model, cx: &mut Context<Self>) {
        self.change(
            |this| {
                if let Some(runs) = &mut this.runs {
                    runs.clear();
                }
                this.current = model.clone();
                this.highlight = Some(model.clone());
                this.hovered = None;
            },
            cx,
        );
        self.reveal(ScrollStrategy::Nearest);
        cx.emit(Picked::Model(model));
    }

    fn toggle(&mut self, model: Model, cx: &mut Context<Self>) {
        let Some(runs) = &mut self.runs else {
            return;
        };
        if runs.is_empty() {
            runs.push(canonical(cx.global::<Catalog>(), &self.current));
        }
        if let Some(at) = runs.iter().position(|m| *m == model) {
            if runs.len() > 1 {
                runs.remove(at);
            }
        } else {
            runs.push(model.clone());
        }
        let first = runs[0].clone();
        if runs.len() == 1 {
            return self.pick(first, cx);
        }
        self.current = first;
        cx.emit(Picked::Models(runs.clone()));
        self.set_highlight(Some(model), cx);
        self.reveal(ScrollStrategy::Nearest);
    }

    /// Setting a level for a highlighted model chooses that model too.
    fn set_level(&mut self, level: &str, cx: &mut Context<Self>) {
        let Some(Ok(gauge)) = self.gauge(cx) else {
            return;
        };
        if self.runs.as_ref().is_none_or(Vec::is_empty)
            && let Some(model) = self.other(cx)
        {
            self.pick(model, cx);
        }
        if gauge.level.as_deref() == Some(level) {
            return;
        }
        self.change(
            |this| {
                if let Some(dial) = &mut this.dial {
                    dial.chosen = Some(level.into());
                }
            },
            cx,
        );
        cx.emit(Picked::Effort(level.into()));
    }

    fn turn(&mut self, up: bool, cx: &mut Context<Self>) {
        let Some(Ok(gauge)) = self.gauge(cx) else {
            return;
        };
        let lit = gauge.lit();
        let next = if up { lit + 1 } else { lit.saturating_sub(1) };
        if let Some(level) = gauge.levels.get(next.clamp(1, gauge.levels.len()) - 1) {
            self.set_level(level, cx);
        }
    }

    /// Follows the pointer up and down the slider.
    fn drag_to(&mut self, y: Pixels, cx: &mut Context<Self>) {
        let (Some(dial), Some(Ok(gauge))) = (&self.dial, self.gauge(cx)) else {
            return;
        };
        // A list that reloads mid-drag must not carry the drag over to another model.
        if dial.dragging != Some(self.aim(cx)) {
            return;
        }
        let height = (dial.track.bottom() - y) / dial.track.size.height;
        let count = gauge.levels.len();
        let step = (height * count as f32).floor().clamp(0., count as f32 - 1.) as usize;
        self.set_level(&gauge.levels[step], cx);
    }

    /// Tall enough for the whole list, whatever the search has filtered out of it.
    fn size(&self, cx: &App) -> Size<Pixels> {
        let count = rows(cx.global::<Catalog>(), &self.current, "", self.board).len();
        let hint = if self.runs.is_some() {
            ROW
        } else {
            Pixels::ZERO
        };
        let list = SEARCH + hint + INSET * 2. + (ROW + GAP) * count as f32;
        let (width, least) = match self.dial {
            Some(_) => (LIST + EFFORT, SHORTEST),
            None => (LIST, Pixels::ZERO),
        };
        size(width, list.clamp(least, TALLEST))
    }

    fn row(&self, i: usize, picker: &Entity<Self>, cx: &App) -> AnyElement {
        let row = &self.rows[i];
        let line = div()
            .relative()
            .w_full()
            .h(ROW)
            .flex()
            .items_center()
            .gap(px(9.))
            .px(px(9.))
            .rounded(px(9.));
        let line = match &row.kind {
            Kind::Family(family) => self.family(family, line, picker, cx),
            Kind::Typed { model, group } => {
                let label = format!(
                    "Use “{}” with {group}",
                    model.id.as_deref().unwrap_or_default()
                );
                let place = place(model.provider, model.backend.as_deref());
                let on = self.target() == Some(model);
                self.press(line.id(format!("typed {model:?}")), model, picker)
                    .debug_selector(move || format!("model-typed-{place}"))
                    .aria_label(label.clone())
                    .when(on, |el| el.bg(ui::HOVER))
                    .child(logo::mark(model.provider, px(16.)))
                    .child(div().min_w_0().truncate().child(label))
                    .into_any_element()
            }
            Kind::Title(name) => line
                .items_end()
                .pb(px(6.))
                .text_size(px(12.))
                .text_color(ui::MUTED)
                .child(name.clone())
                .into_any_element(),
            Kind::Note(provider, text) => line
                .debug_selector(|| "model-note".into())
                .text_color(ui::MUTED)
                .children(provider.map(|provider| logo::mark(provider, px(16.))))
                .map(|line| match text.split_once(" Open ") {
                    Some((what, _)) if text.contains(ACCOUNTS) => {
                        let picker = picker.downgrade();
                        // Its logo alone doesn't tell everyone whose it is.
                        let what = what.trim_end_matches('.');
                        let what = match provider {
                            Some(provider) => format!("{} · {what}", provider.name()),
                            None => what.to_owned(),
                        };
                        line.child(div().min_w_0().flex_1().truncate().child(what))
                            .child(
                                button("model-accounts", "Set up…")
                                    .small()
                                    .tip("Open Accounts")
                                    .acts_on(Fixed)
                                    .on_click(move |_, _, cx| {
                                        let _ =
                                            picker.update(cx, |_, cx| cx.emit(Picked::Accounts));
                                    }),
                            )
                    }
                    _ => line.child(div().min_w_0().truncate().child(*text)),
                })
                .into_any_element(),
        };
        div()
            .relative()
            .w_full()
            .h(ROW + GAP)
            .pt(GAP)
            .when(row.divided, |el| {
                el.child(
                    div()
                        .absolute()
                        .top(px(1.))
                        .left(px(9.))
                        .right(px(9.))
                        .h(px(1.))
                        .bg(ui::BORDER),
                )
            })
            .child(line)
            .into_any_element()
    }

    /// Makes an element choose `model`. Its id has to name the model as well, so that a list that
    /// reloads between press and release cannot turn the click into a different choice.
    fn press(&self, el: Stateful<Div>, model: &Model, picker: &Entity<Self>) -> Stateful<Div> {
        let (hovered, pressed) = (picker.clone(), picker.clone());
        let hover = model.clone();
        el.role(Role::ListBoxOption)
            .cursor_pointer()
            .on_mouse_move(move |e, _, cx| {
                cx.stop_propagation();
                // A drag that leaves the slider is still the slider's.
                if !e.dragging() {
                    hovered.update(cx, |this, cx| this.point_at(&hover, cx));
                }
            })
            .acts_on(model.clone())
            .on_click(move |model, window, cx| {
                cx.stop_propagation();
                pressed.update(cx, |this, cx| {
                    if window.modifiers().shift && this.runs.is_some() {
                        this.toggle(model.clone(), cx);
                    } else {
                        this.pick(model.clone(), cx);
                    }
                });
            })
    }

    fn family(&self, family: &Family, line: Div, picker: &Entity<Self>, cx: &App) -> AnyElement {
        let newest = &family.versions[0];
        let provider = newest.model.provider;
        let current = canonical(cx.global::<Catalog>(), &self.current);
        let held = |version: &Version| self.target() == Some(&version.model);
        let row_held = family.versions.iter().any(held);
        let chip = |el: Stateful<Div>, version: &Version| {
            let is_current = version.model == current
                || self
                    .runs
                    .as_ref()
                    .is_some_and(|runs| runs.contains(&version.model));
            let selector = selector(&version.model);
            el.debug_selector(move || selector)
                .aria_label(format!("{}, {}", version.name, provider.name()))
                .aria_selected(is_current)
                .h(px(21.))
                .px(px(6.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(7.))
                .when(held(version) && !is_current, |el| {
                    el.bg(ui::SELECTED).text_color(ui::STRONG)
                })
                .when(is_current, |el| {
                    el.bg(ACCENT)
                        .text_color(ON_ACCENT)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(
                            div()
                                .debug_selector(|| "model-current".into())
                                .absolute()
                                .size_full(),
                        )
                })
        };
        let line = self
            .press(
                line.id(format!("row {:?}", newest.model)),
                &newest.model,
                picker,
            )
            .when(row_held, |el| el.bg(ui::HOVER))
            .child(logo::mark(provider, px(16.)));
        if newest.number.is_none() {
            // The name is the only thing to mark, so it stands in for the version.
            return line
                .child(
                    chip(
                        div().id(format!("name {:?}", newest.model)).relative(),
                        newest,
                    )
                    .ml(px(-6.))
                    .min_w_0()
                    .child(div().min_w_0().truncate().child(family.name.clone())),
                )
                .into_any_element();
        }
        let versions = family.versions.iter().enumerate().map(|(i, version)| {
            let el = div()
                .id(format!("{:?}", version.model))
                .relative()
                .flex_shrink_0()
                // Wide enough for a bold number, so choosing one does not push the others along.
                .min_w(px(33.))
                .text_size(px(12.5))
                .text_color(if i == 0 { ui::TEXT } else { ui::MUTED });
            chip(self.press(el, &version.model, picker), version).children(version.number.clone())
        });
        line.child(
            div()
                .w(self.names)
                .flex_shrink_0()
                .truncate()
                .child(family.name.clone()),
        )
        .child(
            div()
                .id(format!("versions {:?}", newest.model))
                .flex_1()
                .min_w_0()
                .flex()
                .gap(px(1.))
                .overflow_x_scroll()
                .restrict_scroll_to_axis()
                .track_scroll(&family.scroll)
                .children(versions),
        )
        .into_any_element()
    }

    fn effort(&self, cx: &mut Context<Self>) -> Option<Div> {
        let dial = self.dial.as_ref()?;
        let column = div()
            .debug_selector(|| "effort".into())
            .w(EFFORT)
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            // The arrow keys act on whichever side is lifted.
            .bg(rgb(if self.on_effort { 0x28282f } else { 0x1f1f25 }))
            // Clipping is square, so the column rounds its own corners inside the border.
            .rounded_r(CORNER - px(1.))
            .border_l_1()
            .border_color(rgba(0xffffff14))
            // The pointer crosses other rows on its way here.
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                if !e.dragging() && this.hovered.is_some() {
                    this.change(|this| this.hovered = None, cx);
                }
            }));
        let gauge = match self.gauge(cx)? {
            Ok(gauge) => gauge,
            Err(reason) => {
                return Some(
                    column.justify_center().px(BESIDE).child(
                        div()
                            .debug_selector(|| "effort-none".into())
                            .text_center()
                            .text_size(px(12.5))
                            .text_color(ui::MUTED)
                            .child(reason),
                    ),
                );
            }
        };
        let (count, lit) = (gauge.levels.len(), gauge.lit());
        let value = gauge.level.as_deref().map(effort::name).unwrap_or_default();
        let motion = cx.listener(|this, e: &MouseMoveEvent, _, cx| {
            if e.dragging()
                && this
                    .dial
                    .as_ref()
                    .is_some_and(|dial| dial.dragging.is_some())
            {
                this.drag_to(e.position.y, cx);
            }
        });
        let release = cx.listener(|this, _: &MouseUpEvent, _, _| {
            if let Some(dial) = &mut this.dial {
                dial.dragging = None;
            }
        });
        let nudge = |up| {
            let picker = cx.weak_entity();
            move |_: Option<&accesskit::ActionData>, _: &mut Window, cx: &mut App| {
                let _ = picker.update(cx, |this, cx| this.turn(up, cx));
            }
        };
        let slider = effort::track(&gauge, dial.fade)
            .id("effort-slider")
            .debug_selector(|| "effort-slider".into())
            .role(Role::Slider)
            .aria_label("Effort")
            .aria_value(value)
            .aria_min_numeric_value(1.)
            .aria_max_numeric_value(count as f64)
            .aria_numeric_value_step(1.)
            .aria_numeric_value(lit as f64)
            .on_a11y_action(AccessibleAction::Increment, nudge(true))
            .on_a11y_action(AccessibleAction::Decrement, nudge(false))
            .flex_1()
            .min_h_0()
            .mx(BESIDE)
            .mb(BESIDE)
            .cursor(CursorStyle::PointingHand)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, _, cx| {
                    let aimed = this.aim(cx);
                    if let Some(dial) = &mut this.dial {
                        dial.dragging = Some(aimed);
                    }
                    this.on_effort = true;
                    this.drag_to(e.position.y, cx);
                    cx.notify();
                }),
            )
            .child(
                canvas(
                    cx.processor(|this, bounds, _, _| {
                        if let Some(dial) = &mut this.dial {
                            dial.track = bounds;
                        }
                    }),
                    move |_, _, window, _| {
                        window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                            if phase == DispatchPhase::Capture {
                                motion(e, window, cx);
                            }
                        });
                        window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
                            if phase == DispatchPhase::Capture && e.button == MouseButton::Left {
                                release(e, window, cx);
                            }
                        });
                    },
                )
                .absolute()
                .inset_0(),
            );
        Some(
            column
                .child(
                    div()
                        .h(SEARCH)
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .pl(px(15.))
                        .text_size(px(12.))
                        .text_color(if self.on_effort { ui::TEXT } else { ui::MUTED })
                        .child("Effort"),
                )
                .child(slider),
        )
    }
}

impl Render for ModelPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let picker = cx.entity();
        let rows = uniform_list("model-options", self.rows.len(), move |range, _, cx| {
            let this = picker.read(cx);
            range.map(|i| this.row(i, &picker, cx)).collect()
        })
        .track_scroll(&self.scroll)
        .px(INSET)
        .pb(INSET * 2.)
        .size_full();
        div()
            .id("model-picker")
            .key_context("ModelPicker")
            .debug_selector(|| "model-picker".into())
            .occlude()
            .size_full()
            .overflow_hidden()
            .flex()
            .rounded(CORNER)
            .border_1()
            .border_color(rgba(0xffffff1f))
            .bg(ui::FLOATING)
            .shadow_lg()
            .text_color(rgb(0xf0edf7))
            .text_size(px(13.5))
            .line_height(px(18.))
            .font_weight(FontWeight::NORMAL)
            .capture_action(cx.listener(Self::navigate))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.step(true, cx)))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.step(false, cx)))
            .capture_action(cx.listener(|this, _: &MoveRight, _, cx| this.step_version(true, cx)))
            .capture_action(cx.listener(|this, _: &MoveLeft, _, cx| this.step_version(false, cx)))
            .capture_action(cx.listener(|this, _: &IndentInline, _, cx| this.switch_side(cx)))
            .capture_action(cx.listener(|this, _: &OutdentInline, _, cx| this.switch_side(cx)))
            .capture_action(cx.listener(|_, _: &Escape, _, cx| {
                cx.stop_propagation();
                cx.emit(Picked::Done);
            }))
            .capture_action(cx.listener(|this, key: &Enter, _, cx| {
                cx.stop_propagation();
                if let Some(runs) = &this.runs {
                    if key.shift {
                        if let Some(model) = this.target().cloned() {
                            this.toggle(model, cx);
                        }
                        return;
                    }
                    if !runs.is_empty() {
                        return cx.emit(Picked::Done);
                    }
                }
                // From the effort column, the chat's own model is left exactly as it was.
                let model = if this.on_effort {
                    this.other(cx)
                } else {
                    this.target().cloned()
                };
                match model {
                    Some(model) => this.pick(model, cx),
                    None if !this.on_effort => return,
                    None => {}
                }
                cx.emit(Picked::Done);
            }))
            .on_key_down(|e: &KeyDownEvent, _, cx| {
                if matches!(e.keystroke.key.as_str(), "enter" | "escape") {
                    cx.stop_propagation();
                }
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .debug_selector(|| "model-search".into())
                            .h(SEARCH)
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .pl(px(15.))
                            .child(glyph::SEARCH.draw(px(16.), ui::MUTED))
                            .child(
                                div().flex_1().min_w_0().child(
                                    Input::new(&self.search)
                                        .appearance(false)
                                        .bordered(false)
                                        .cleanable(true)
                                        // As the rest of the panel, at any text size.
                                        .text_size(px(14.))
                                        .aria_label("Search or type a model ID"),
                                ),
                            )
                            .children(self.jump_hint(cx)),
                    )
                    .child(
                        div()
                            .id("model-results")
                            .role(Role::ListBox)
                            .aria_label("Models")
                            .flex_1()
                            .min_h_0()
                            .overflow_hidden()
                            .child(rows),
                    )
                    .when_some(self.runs.as_ref(), |column, runs| {
                        let hint = if runs.is_empty() {
                            "Shift-click or Shift+Enter to select several models".to_owned()
                        } else {
                            format!(
                                "{} runs · Shift-click or Shift+Enter · Esc to finish",
                                runs.len()
                            )
                        };
                        column.child(
                            div()
                                .id("multi-model-hint")
                                .debug_selector(|| "multi-model-hint".into())
                                .role(Role::Label)
                                .aria_label(hint.clone())
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .h(ROW)
                                .px(BESIDE)
                                .border_t_1()
                                .border_color(ui::BORDER)
                                .text_size(px(11.5))
                                .text_color(ui::MUTED)
                                .child(hint),
                        )
                    }),
            )
            .children(self.effort(cx))
    }
}

/// Opens `picker` above the element this is added to, which must be `relative`.
///
/// It slides to stay inside the window, over its button if the window is too short.
pub(crate) fn popover(picker: &Entity<ModelPicker>) -> impl IntoElement {
    let picker = picker.clone();
    canvas(
        move |button, window, cx| {
            let room = window.viewport_size();
            let size = picker.read(cx).size(cx);
            let width = size.width.min(room.width - MARGIN * 2.);
            let height = size.height.min(room.height - MARGIN * 2.);
            let left = button.left().min(room.width - width - MARGIN).max(MARGIN);
            let top = (button.top() - px(8.) - height).max(MARGIN);
            let dismissed = picker.clone();
            let mut layer = div()
                .id("dismiss-picker")
                .w(room.width)
                .h(room.height)
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .acts_on(Fixed)
                .on_click(move |_, _, cx| dismissed.update(cx, |_, cx| cx.emit(Picked::Done)))
                .child(
                    div()
                        .absolute()
                        .left(left)
                        .top(top)
                        .w(width)
                        .h(height)
                        .child(picker),
                )
                .into_any_element();
            layer.layout_as_root(room.map(AvailableSpace::Definite), window, cx);
            window.defer_draw(layer, Point::default(), 1, None);
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

#[cfg(test)]
mod tests;
