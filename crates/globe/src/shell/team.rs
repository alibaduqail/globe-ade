//! Who works in a space, in its profile: the main agent, the seats it can give
//! work to, and how far it goes by itself. Nothing applies before Save.
use super::{board::Board, settings::button};
use crate::{
    chat::permissions,
    effort::{self, Gauge},
    logo,
    model_picker::{ModelPicker, Picked, popover},
    models::{self, Model},
    press::{Fixed, Press, Serial},
};
use globe_core::runtime::Permissions;
use globe_engine::board::{Seat, Team};
use gpui::{prelude::*, *};
use gpui_component::{
    input::{Input, InputEvent, InputState},
    menu::PopupMenu,
};
use memory::Memory;
use std::ops::RangeInclusive;

mod memory;

const NOTE: u32 = 0xaaa9b5;
pub(super) const AMBER: u32 = permissions::WARNING;
/// What a new seat is called, while the name is free.
const NAMES: [&str; 3] = ["builder", "reviewer", "writer"];
const AT_ONCE: RangeInclusive<usize> = 1..=9;
const TURNS: RangeInclusive<usize> = 10..=200;
const TURN_STEP: usize = 10;

/// The memory was saved, so the profile can close.
pub(super) struct Kept;
impl EventEmitter<Kept> for TeamEditor {}

/// Which agent a control belongs to: the main one, or a seat by its key.
type Who = Option<usize>;

struct Row {
    /// Stays with the seat while others come and go.
    key: usize,
    name: Entity<InputState>,
    seat: Seat,
}

enum Open {
    Model(Entity<ModelPicker>),
    Permissions(Entity<PopupMenu>),
}

pub(super) struct TeamEditor {
    user: String,
    /// As it was before the user changed anything.
    saved: Option<Team>,
    /// Without a team of its own the main agent runs on the model of the space.
    follows: bool,
    team: Team,
    rows: Vec<Row>,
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
        let memory = cx.new(|cx| Memory::new(board, window, cx));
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
            follows: saved.is_none(),
            saved,
            team,
            rows: Vec::new(),
            next: 0,
            open: None,
            memory,
            leaving: false,
            focus: cx.focus_handle(),
        };
        for seat in std::mem::take(&mut this.team.seats) {
            this.add(seat, window, cx);
        }
        this
    }

    fn add(&mut self, seat: Seat, window: &mut Window, cx: &mut Context<Self>) {
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Name")
                .default_value(seat.name.clone())
                .validate(|name, _| name.chars().count() <= 24)
        });
        cx.subscribe(&name, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        let key = self.next;
        self.next += 1;
        self.rows.push(Row { key, name, seat });
    }

    fn add_seat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let taken = self.edited(cx);
        let free = |name: &&str| *name != self.user && taken.seats.iter().all(|s| s.name != **name);
        let seat = Seat {
            name: NAMES.into_iter().find(free).unwrap_or_default().into(),
            model: self.team.main.model.clone(),
            effort: None,
            permissions: Permissions::Auto,
        };
        self.add(seat, window, cx);
        if let Some(row) = self.rows.last() {
            row.name.update(cx, |name, cx| name.select_all(window, cx));
            row.name.focus_handle(cx).focus(window, cx);
        }
        cx.notify();
    }

    /// The team with the names as they are typed now.
    fn edited(&self, cx: &App) -> Team {
        let mut team = self.team.clone();
        team.seats = self.rows.iter().map(|row| row.seat(cx)).collect();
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
            self.team.main.model = model.clone();
            cx.notify();
        }
    }

    pub fn save(&mut self, cx: &mut Context<Self>) -> Saved {
        let team = self.edited(cx);
        if team.check(&self.user).is_err() {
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
        let picker = cx.new(|cx| ModelPicker::new(model, window, cx).with_effort(effort));
        cx.subscribe_in(&picker, window, move |this, from, pick, window, cx| {
            if !matches!(&this.open, Some((_, Open::Model(open))) if open == from) {
                return;
            }
            match pick {
                Picked::Done => {
                    this.close(window, cx);
                }
                Picked::Model(model) => {
                    this.follows &= who.is_some();
                    let levels = Gauge::read(model, None, cx).map(|gauge| gauge.levels);
                    if let Some(seat) = this.seat_mut(who) {
                        seat.model = model.clone();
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
        let pick = move |choice, cx: &mut App| {
            let _ = this.update(cx, |this, cx| {
                if let Some(seat) = this.seat_mut(who) {
                    seat.permissions = choice;
                    cx.notify();
                }
            });
        };
        let menu = permissions::menu(current, provider, back, window, cx, pick);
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
        let title: SharedString = match row {
            Some(row) => row.name.read(cx).value(),
            None => "main".into(),
        };
        let control = |what: &'static str, sign: &'static str, label: String| {
            button(SharedString::from(id(what)), sign)
                .debug_selector(move || id(what))
                .role(Role::Button)
                .aria_label(label)
                .tab_index(0)
                .focus_visible(|s| s.border_1().border_color(rgba(0xffffffb0)))
                .relative()
                .h(px(32.))
        };
        let subject = Serial(who.map_or(0, |key| key + 1));
        let model_name = models::name(&seat.model, cx);
        let gauge = Gauge::read(&seat.model, seat.effort.as_deref(), cx).ok();
        let level = gauge.as_ref().and_then(|gauge| gauge.level.clone());
        let level = level.map(|level| effort::name(&level)).unwrap_or_default();
        let open = self.open.as_ref().filter(|(of, _)| *of == who);
        let (picker, menu) = match open {
            Some((_, Open::Model(picker))) => (Some(picker), None),
            Some((_, Open::Permissions(menu))) => (None, Some(menu)),
            None => (None, None),
        };
        let model = control(
            "model",
            "",
            format!("Model of {title}: {model_name} {level}"),
        )
        .flex_1()
        .min_w_0()
        .justify_start()
        .children(picker.map(popover))
        .child(logo::mark(seat.model.provider, px(14.)).mr(px(7.)))
        .child(div().min_w_0().truncate().child(model_name))
        .when(!level.is_empty(), |button| {
            button
                .children(
                    gauge
                        .as_ref()
                        .map(|gauge| effort::glyph(gauge, cx).mx(px(7.))),
                )
                .child(div().flex_shrink_0().text_color(rgb(NOTE)).child(level))
        })
        .acts_on(subject)
        .on_click(cx.listener(move |this, _, w, cx| this.choose_model(who, w, cx)));
        let full = seat.permissions == Permissions::Bypass;
        let name = permissions::name(seat.permissions);
        let permissions = control("permissions", "", format!("Permissions of {title}: {name}"))
            .children(menu.map(|menu| permissions::above(menu, window)))
            .when(full, |button| button.text_color(rgb(AMBER)))
            .child(permissions::mark(seat.permissions).mr(px(7.)))
            .child(name)
            .acts_on(subject)
            .on_click(cx.listener(move |this, _, w, cx| this.choose_permissions(who, w, cx)));
        let heading = div().flex().items_center().gap(px(8.)).h(px(32.));
        let heading = match row {
            None => heading
                .child(div().font_weight(FontWeight::SEMIBOLD).child("main"))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(rgb(NOTE))
                        .child("reads what you write and gives out the work"),
                ),
            Some(row) => heading
                .child(
                    div()
                        .debug_selector(move || id("name"))
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(&row.name).aria_label("Name of the seat")),
                )
                .child(
                    control("remove", "×", format!("Remove {title}"))
                        .px(px(11.))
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
            .border_color(rgba(0xffffff17))
            .bg(rgba(0xffffff08))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(heading)
            .child(div().flex().gap(px(8.)).child(model).child(permissions))
            .when(full, |card| {
                card.child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(AMBER))
                        .child("Never asks you. It may merge and push."),
                )
            })
    }

    fn stepper(
        &self,
        id: &'static str,
        words: &'static str,
        value: usize,
        step: usize,
        range: RangeInclusive<usize>,
        set: fn(&mut Team, usize),
        cx: &mut Context<Self>,
    ) -> Div {
        let side = |name: &'static str, sign: &'static str, to: usize| {
            let to = to.clamp(*range.start(), *range.end());
            let stuck = to == value;
            button(SharedString::from(format!("{id}-{name}")), sign)
                .debug_selector(move || format!("{id}-{name}"))
                .role(Role::Button)
                .aria_label(format!("{words}: {name}"))
                .tab_index(0)
                .focus_visible(|s| s.border_1().border_color(rgba(0xffffffb0)))
                .w(px(30.))
                .px_0()
                .when(stuck, |button| button.opacity(0.35).cursor_default())
                .acts_on(Fixed)
                .on_click(cx.listener(move |this, _, _, cx| {
                    set(&mut this.team, to);
                    cx.notify();
                }))
        };
        let less = side("less", "−", value.saturating_sub(step));
        let more = side("more", "+", value.saturating_add(step));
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

impl Row {
    fn seat(&self, cx: &App) -> Seat {
        // Whoever types "Builder" means "builder".
        let name = self.name.read(cx).value().trim().to_lowercase();
        Seat {
            name,
            ..self.seat.clone()
        }
    }
}

impl Render for TeamEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let problem = self.edited(cx).check(&self.user).err();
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
                        .text_color(rgb(NOTE))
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
                "The main agent gives work to the seats. Each seat is an agent with a model \
                 and permissions of its own.",
            ))
            .children(agents)
            .children(problem.map(|why| {
                div()
                    .debug_selector(|| "team-problem".into())
                    .text_size(px(13.))
                    .text_color(rgb(AMBER))
                    .child(why)
            }))
            .child(
                div().flex().child(
                    button("add-seat", "+ Add a seat")
                        .debug_selector(|| "add-seat".into())
                        .role(Role::Button)
                        .tab_index(0)
                        .focus_visible(|s| s.border_1().border_color(rgba(0xffffffb0)))
                        .acts_on(Fixed)
                        .on_click(cx.listener(|this, _, w, cx| this.add_seat(w, cx))),
                ),
            )
            .child(self.stepper(
                "at-once",
                "Tasks that run at the same time",
                self.team.at_once,
                1,
                AT_ONCE,
                |team, value| team.at_once = value,
                cx,
            ))
            .child(self.stepper(
                "turns",
                "Turns main takes before it asks you to go on",
                self.team.turns,
                TURN_STEP,
                TURNS,
                |team, value| team.turns = value,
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
