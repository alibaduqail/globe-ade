//! Who works in a space, in its profile: the main agent, the seats it can give
//! work to, and how far it goes by itself. Only cloud assistants apply before
//! Save.
use super::board::Board;
use crate::{
    chat::{permissions, scratch::OpenAccounts},
    computer::catalog,
    effort::{self, Gauge},
    glyph::{self, Glyph},
    logo,
    model_picker::{ModelPicker, Picked, popover},
    models::{self, Model},
    press::{Fixed, Serial},
    ui::{self, button},
};
use globe_core::runtime::Permissions;
use globe_engine::accounts::Provider;
use globe_engine::board::{CloudSeat, Seat, Team};
use gpui::{prelude::*, *};
use gpui_component::{
    input::{Input, InputEvent, InputState},
    menu::PopupMenu,
};
use memory::Memory;
use std::ops::RangeInclusive;

pub(super) mod cloud;
mod memory;

/// What a new seat is called, with the first free number.
const NAME: &str = "Sub-agent ";
const AT_ONCE: RangeInclusive<usize> = 1..=9;
const TURNS: RangeInclusive<usize> = 10..=200;
const TURN_STEP: usize = 10;

/// The memory was saved, so the profile can close.
pub(super) struct Kept;
impl EventEmitter<Kept> for TeamEditor {}

/// The cloud assistants as they are now. They connect outside Globe while the
/// page is open, so they don't wait for Save.
pub(super) struct Seated(pub Vec<CloudSeat>);
impl EventEmitter<Seated> for TeamEditor {}
impl EventEmitter<OpenAccounts> for TeamEditor {}

/// Which agent a control belongs to: the main one, or a seat by its key.
type Who = Option<usize>;

struct Row {
    /// Stays with the seat while others come and go.
    key: usize,
    name: Entity<InputState>,
    seat: Seat,
}

/// Codex has no **Allow edits**, so a seat that moves there is asked again.
fn run_on(seat: &mut Seat, model: &Model) {
    seat.model = model.clone();
    if model.provider == Provider::Codex && seat.permissions.only_claude() {
        seat.permissions = Permissions::Manual;
    }
}

enum Open {
    Model(Entity<ModelPicker>),
    Permissions(Entity<PopupMenu>),
}

pub(super) struct TeamEditor {
    user: String,
    main: Entity<InputState>,
    /// As it was before the user changed anything.
    saved: Option<Team>,
    /// Without a team of its own the main agent runs on the model of the space.
    follows: bool,
    team: Team,
    rows: Vec<Row>,
    board: Entity<Board>,
    cloud: Vec<cloud::Row>,
    adding_cloud: bool,
    next: usize,
    open: Option<(Who, Open)>,
    memory: Entity<Memory>,
    /// The user pressed Save, and the memory is on its way to the host.
    leaving: bool,
    focus: FocusHandle,
}

/// What came of Save.
pub(super) enum Saved {
    Team(Option<Team>),
    /// Something is wrong, or the host has to answer first. The page stays.
    NotYet,
}

impl TeamEditor {
    pub fn new(
        board: Entity<Board>,
        saved: Option<Team>,
        team: Team,
        user: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let memory = cx.new(|cx| Memory::new(board.clone(), window, cx));
        cx.observe(&board, |_, _, cx| cx.notify()).detach();
        cx.observe(&memory, |this, memory, cx| {
            let memory = memory.read(cx);
            if this.leaving && !memory.saving(cx) {
                this.leaving = false;
                if !memory.changed(cx) {
                    cx.emit(Kept);
                }
            }
            cx.notify();
        })
        .detach();
        let mut this = Self {
            user,
            main: name_field(&team.main, window, cx),
            follows: saved.is_none(),
            saved,
            team,
            rows: Vec::new(),
            board,
            cloud: Vec::new(),
            adding_cloud: false,
            next: 0,
            open: None,
            memory,
            leaving: false,
            focus: cx.focus_handle(),
        };
        for seat in std::mem::take(&mut this.team.seats) {
            this.add(seat, window, cx);
        }
        for seat in std::mem::take(&mut this.team.cloud) {
            this.cloud.push(cloud::Row::new(seat, window, cx));
        }
        this
    }

    fn add(&mut self, seat: Seat, window: &mut Window, cx: &mut Context<Self>) {
        let name = name_field(&seat, window, cx);
        let key = self.next;
        self.next += 1;
        self.rows.push(Row { key, name, seat });
    }

    fn add_seat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let model = self.team.main.model.clone();
        let seat = Seat {
            title: self.free_name(model.provider, cx),
            model,
            permissions: Permissions::Auto,
            ..Seat::default()
        };
        self.add(seat, window, cx);
        if let Some(row) = self.rows.last() {
            row.name.update(cx, |name, cx| name.select_all(window, cx));
            row.name.focus_handle(cx).focus(window, cx);
        }
        cx.notify();
    }

    /// "Sub-agent 1", or the next number that no seat of this provider has.
    fn free_name(&self, provider: Provider, cx: &App) -> String {
        let seats = self.rows.iter().map(|row| row.seat(cx));
        let taken: Vec<String> = seats
            .filter(|seat| seat.model.provider == provider)
            .map(|seat| seat.title)
            .collect();
        let mut names = (1..).map(|n| format!("{NAME}{n}"));
        let free = names.find(|name| !taken.contains(name));
        free.unwrap_or_default()
    }

    /// Why this team can't be saved.
    fn problem(&self, cx: &App) -> Option<String> {
        let nameless = |row: &Row| row.name.read(cx).value().trim().is_empty();
        if self.rows.iter().any(nameless) {
            return Some("Give each sub-agent a name.".into());
        }
        self.edited(cx).check(&self.user).err()
    }

    /// The team with the names as they are typed now.
    fn edited(&self, cx: &App) -> Team {
        let mut team = self.team.clone();
        team.main.title = match self.main.read(cx).value().trim() {
            "" => Team::default().main.title,
            name => name.into(),
        };
        team.seats = self.rows.iter().map(|row| row.seat(cx)).collect();
        team.cloud = self.cloud.iter().map(|row| row.seat(cx)).collect();
        team
    }

    fn seat_mut(&mut self, who: Who) -> Option<&mut Seat> {
        match who {
            None => Some(&mut self.team.main),
            Some(key) => {
                let mut rows = self.rows.iter_mut();
                rows.find(|row| row.key == key).map(|row| &mut row.seat)
            }
        }
    }

    /// The space got another model while this page is open.
    pub fn follow(&mut self, model: &Model, cx: &mut Context<Self>) {
        if self.follows {
            run_on(&mut self.team.main, model);
            cx.notify();
        }
    }

    pub fn save(&mut self, cx: &mut Context<Self>) -> Saved {
        let team = self.edited(cx);
        if self.problem(cx).is_some() {
            // The page says what is wrong with it.
            return Saved::NotYet;
        }
        if self.memory.read(cx).changed(cx) {
            self.leaving = self.memory.update(cx, |memory, cx| memory.save(cx));
            cx.notify();
            return Saved::NotYet;
        }
        let mut plain = Team::default();
        plain.main.model = team.main.model.clone();
        // A space that never had a team keeps following its model.
        let same = self.saved.is_none() && self.follows && team == plain;
        Saved::Team((!same).then_some(team))
    }

    /// A seat that still has its first name gets a free one of its new provider.
    fn renumber(&self, who: Who, provider: Provider, window: &mut Window, cx: &mut Context<Self>) {
        let row = self.rows.iter().find(|row| Some(row.key) == who);
        let Some(row) = row.filter(|row| row.seat.model.provider != provider) else {
            return;
        };
        let number = |name: &str| name.strip_prefix(NAME)?.parse::<u32>().ok();
        if number(&row.name.read(cx).value()).is_some() {
            let name = self.free_name(provider, cx);
            row.name
                .update(cx, |field, cx| field.set_value(name, window, cx));
        }
    }

    /// Closes an open menu, and says whether there was one.
    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let open = self.open.take().is_some();
        if open {
            self.focus.focus(window, cx);
            cx.notify();
        }
        open
    }

    pub(super) fn choose_model(&mut self, who: Who, window: &mut Window, cx: &mut Context<Self>) {
        let Some(seat) = self.seat_mut(who) else {
            return;
        };
        let (model, effort) = (seat.model.clone(), seat.effort.clone());
        let picker = cx.new(|cx| ModelPicker::new(model, None, window, cx).with_effort(effort));
        cx.subscribe_in(&picker, window, move |this, from, pick, window, cx| {
            if !matches!(&this.open, Some((_, Open::Model(open))) if open == from) {
                return;
            }
            match pick {
                Picked::Done => {
                    this.close(window, cx);
                }
                Picked::Accounts => {
                    this.close(window, cx);
                    cx.emit(OpenAccounts);
                }
                Picked::Model(model) => {
                    this.follows &= who.is_some();
                    let levels =
                        Gauge::read(model, None, catalog(None, cx)).map(|gauge| gauge.levels);
                    this.renumber(who, model.provider, window, cx);
                    if let Some(seat) = this.seat_mut(who) {
                        run_on(seat, model);
                        let known = |level: &String| levels.is_ok_and(|all| all.contains(level));
                        seat.effort = seat.effort.take().filter(known);
                    }
                }
                Picked::Effort(level) => {
                    if let Some(seat) = this.seat_mut(who) {
                        seat.effort = Some(level.clone());
                    }
                }
            }
            cx.notify();
        })
        .detach();
        picker.read(cx).focus_handle(cx).focus(window, cx);
        self.open = Some((who, Open::Model(picker)));
        cx.notify();
    }

    pub(super) fn choose_permissions(
        &mut self,
        who: Who,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(seat) = self.seat_mut(who) else {
            return;
        };
        let (current, provider) = (seat.permissions, seat.model.provider);
        let (this, back) = (cx.entity().downgrade(), self.focus.clone());
        let pick = move |choice, _: &mut Window, cx: &mut App| {
            let _ = this.update(cx, |this, cx| {
                if let Some(seat) = this.seat_mut(who) {
                    seat.permissions = choice;
                    cx.notify();
                }
            });
        };
        // A plan waits for the user, and these agents work without one.
        let choices = permissions::choices(provider).iter().copied();
        let choices = choices.filter(|choice| *choice != Permissions::Plan);
        let items = permissions::items(choices, current, provider, window, pick);
        let menu = permissions::menu("Permissions", items, back, window, cx);
        cx.subscribe(&menu, |this, from, _: &DismissEvent, cx| {
            if matches!(&this.open, Some((_, Open::Permissions(open))) if *open == from) {
                this.open = None;
                cx.notify();
            }
        })
        .detach();
        menu.focus_handle(cx).focus(window, cx);
        self.open = Some((who, Open::Permissions(menu)));
        cx.notify();
    }

    #[cfg(all(test, target_os = "macos"))]
    pub fn type_memory(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (text, field) = (text.to_owned(), self.memory.read(cx).text.clone());
        field.update(cx, |field, cx| field.set_value(text, window, cx));
    }

    fn agent(&self, who: Who, window: &Window, cx: &mut Context<Self>) -> Div {
        let row = who.and_then(|key| self.rows.iter().find(|row| row.key == key));
        let seat = row.map_or(&self.team.main, |row| &row.seat);
        let id = move |what: &str| match who {
            None => format!("main-{what}"),
            Some(key) => format!("seat-{what}-{key}"),
        };
        let title = match row {
            Some(row) => row.seat(cx).label(),
            None => self.edited(cx).main.label(),
        };
        let control = |what: &'static str, label: String| {
            button(SharedString::from(id(what)), label).h(px(32.))
        };
        let subject = Serial(who.map_or(0, |key| key + 1));
        let model_name = models::name(&seat.model, cx);
        let gauge = Gauge::read(&seat.model, seat.effort.as_deref(), catalog(None, cx)).ok();
        let level = gauge.as_ref().and_then(|gauge| gauge.level.clone());
        let level = level.map(|level| effort::name(&level)).unwrap_or_default();
        let open = self.open.as_ref().filter(|(of, _)| *of == who);
        let (picker, menu) = match open {
            Some((_, Open::Model(picker))) => (Some(picker), None),
            Some((_, Open::Permissions(menu))) => (None, Some(menu)),
            None => (None, None),
        };
        let model = control("model", format!("Model of {title}: {model_name} {level}"))
            .flex_1()
            .min_w_0()
            .justify_start()
            .children(picker.map(popover))
            .child(logo::mark(seat.model.provider, px(14.)).mr(px(7.)))
            .child(div().min_w_0().truncate().child(model_name))
            .when(!level.is_empty(), |button| {
                button
                    .children(gauge.as_ref().map(|gauge| effort::glyph(gauge).mx(px(7.))))
                    .child(div().flex_shrink_0().text_color(ui::MUTED).child(level))
            })
            .acts_on(subject)
            .on_click(cx.listener(move |this, _, w, cx| this.choose_model(who, w, cx)));
        let full = seat.permissions == Permissions::Bypass;
        let name = permissions::name(seat.permissions);
        let permissions = control("permissions", format!("Permissions of {title}: {name}"))
            .children(menu.map(|menu| permissions::above(menu, window)))
            .when(full, |button| button.text_color(ui::WARNING))
            .child(permissions::mark(seat.permissions).mr(px(7.)))
            .child(name)
            .acts_on(subject)
            .on_click(cx.listener(move |this, _, w, cx| this.choose_permissions(who, w, cx)));
        let heading = div().flex().items_center().gap(px(8.)).h(px(32.));
        let field = row.map_or(&self.main, |row| &row.name);
        let heading = heading
            .child(logo::tile(seat.model.provider, px(26.)))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(seat.model.provider.brand()),
            )
            .child(
                div()
                    .debug_selector(move || id("name"))
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(field).aria_label(format!("Name of {title}"))),
            );
        let heading = match row {
            None => heading,
            Some(_) => heading.child(
                button(SharedString::from(id("remove")), format!("Remove {title}"))
                    .icon(glyph::CLOSE)
                    .quiet()
                    .acts_on(subject)
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.rows.retain(|row| Some(row.key) != who);
                        this.focus.focus(w, cx);
                        cx.notify();
                    })),
            ),
        };
        div()
            .debug_selector(move || id("agent"))
            .p(px(11.))
            .rounded(px(12.))
            .border_1()
            .border_color(ui::BORDER)
            .bg(rgba(0xffffff08))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(heading)
            .when(row.is_none(), |card| {
                card.child(
                    div()
                        .text_size(px(12.))
                        .text_color(ui::MUTED)
                        .child("The main agent. It reads what you write and gives out the work."),
                )
            })
            .child(div().flex().gap(px(8.)).child(model).child(permissions))
            .when(full, |card| {
                card.child(div().text_size(px(12.)).text_color(ui::WARNING).child(
                    if row.is_none() {
                        "Never asks you. It may merge and push."
                    } else {
                        "It may push its own branch and open a pull request when the task says so."
                    },
                ))
            })
    }

    fn stepper(
        &mut self,
        id: &'static str,
        words: &'static str,
        step: usize,
        range: RangeInclusive<usize>,
        number: fn(&mut Team) -> &mut usize,
        cx: &mut Context<Self>,
    ) -> Div {
        let value = *number(&mut self.team);
        let side = |name: &'static str, sign: Glyph, to: usize| {
            let to = to.clamp(*range.start(), *range.end());
            let stuck = to == value;
            let key = SharedString::from(format!("{id}-{name}"));
            button(key, format!("{words}: {name}"))
                .icon(sign)
                .tip(name)
                .when(stuck, |button| button.off("It goes no further"))
                .acts_on(Fixed)
                .on_click(cx.listener(move |this, _, _, cx| {
                    *number(&mut this.team) = to;
                    cx.notify();
                }))
        };
        let less = side("less", glyph::MINUS, value.saturating_sub(step));
        let more = side("more", glyph::PLUS, value.saturating_add(step));
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(div().flex_1().min_w_0().line_height(px(19.)).child(words))
            .child(less)
            .child(
                div()
                    .debug_selector(move || id.into())
                    .w(px(28.))
                    .text_center()
                    .child(value.to_string()),
            )
            .child(more)
    }
}

fn name_field(
    seat: &Seat,
    window: &mut Window,
    cx: &mut Context<TeamEditor>,
) -> Entity<InputState> {
    let name = match seat.title.as_str() {
        "" => &seat.name,
        title => title,
    };
    name_input(name, window, cx)
}

fn name_input(name: &str, window: &mut Window, cx: &mut Context<TeamEditor>) -> Entity<InputState> {
    let field = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("Name")
            .default_value(name.to_owned())
            .validate(|name, _| name.chars().count() <= 24)
    });
    cx.subscribe(&field, |_, _, event: &InputEvent, cx| {
        if matches!(event, InputEvent::Change) {
            cx.notify();
        }
    })
    .detach();
    field
}

impl Row {
    fn seat(&self, cx: &App) -> Seat {
        let mut seat = self.seat.clone();
        seat.title = self.name.read(cx).value().trim().into();
        seat.name = seat.handle();
        seat
    }
}

impl Render for TeamEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let problem = self.problem(cx);
        let keys: Vec<Who> = self.rows.iter().map(|row| Some(row.key)).collect();
        let section = |title: &'static str, words: &'static str| {
            div()
                .child(
                    div()
                        .text_size(px(16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .child(
                    div()
                        .mt(px(3.))
                        .text_size(px(13.))
                        .line_height(px(19.))
                        .text_color(ui::MUTED)
                        .child(words),
                )
        };
        let mut agents = vec![self.agent(None, window, cx)];
        agents.extend(keys.into_iter().map(|key| self.agent(key, window, cx)));
        div()
            .debug_selector(|| "team-editor".into())
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .gap(px(11.))
            .child(section(
                "Team",
                "The main agent gives work to the team. Each local agent has its own model \
                 and permissions. The board shows agents by name.",
            ))
            .children(agents)
            .children(problem.map(|why| {
                div()
                    .debug_selector(|| "team-problem".into())
                    .text_size(px(13.))
                    .text_color(ui::WARNING)
                    .child(why)
            }))
            .child(
                div().flex().child(
                    button("add-seat", "Add a sub-agent")
                        .child(glyph::PLUS.draw(px(14.), ui::STRONG).mr(px(6.)))
                        .child("Add a sub-agent")
                        .acts_on(Fixed)
                        .on_click(cx.listener(|this, _, w, cx| this.add_seat(w, cx))),
                ),
            )
            .child(self.cloud_controls(cx))
            .child(self.stepper(
                "at-once",
                "Tasks that run at the same time",
                1,
                AT_ONCE,
                |team| &mut team.at_once,
                cx,
            ))
            .child(self.stepper(
                "turns",
                "Turns the main agent takes before it asks you to go on",
                TURN_STEP,
                TURNS,
                |team| &mut team.turns,
                cx,
            ))
            .child(div().h(px(4.)))
            .child(section(
                "Project memory",
                "What every new chat of this space is told first. Agents add to it, and you can \
                 change it.",
            ))
            .child(self.memory.clone())
    }
}

#[cfg(test)]
mod tests;
