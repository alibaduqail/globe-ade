//! Who works in a space, in its profile: the main agent, the seats it can give
//! work to, and how far it goes by itself. Connection setup is immediate.
//! Project membership changes only after Save or a confirmed disconnection.
use super::board::Board;
use crate::{
    chat::scratch::OpenAccounts,
    effort::{self, Gauge},
    glyph::{self, Glyph},
    logo,
    model_picker::{ModelPicker, Picked, popover},
    models,
    press::{Fixed, Serial},
    ui::{self, button},
};
use globe_core::runtime::Permissions;
use globe_engine::accounts::Provider;
use globe_engine::board::{Seat, Team};
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputEvent, InputState};
use memory::Memory;
use std::ops::RangeInclusive;

pub(super) mod cloud;
mod memory;

/// What a new seat is called, with the first free number.
const NAME: &str = "Sub-agent ";
const AT_ONCE: RangeInclusive<usize> = 1..=9;
const TURNS: RangeInclusive<usize> = 10..=200;
const TURN_STEP: usize = 10;

pub(super) enum Finish {
    Save,
    Cancel,
}
impl EventEmitter<Finish> for TeamEditor {}
impl EventEmitter<OpenAccounts> for TeamEditor {}

/// Which agent a control belongs to: the main one, or a seat by its key.
type Who = Option<usize>;

struct Row {
    /// Stays with the seat while others come and go.
    key: usize,
    name: Entity<InputState>,
    seat: Seat,
}

#[derive(PartialEq)]
struct Sharing {
    team: Team,
    memory: String,
    through: u64,
}

pub(super) struct TeamEditor {
    user: Entity<InputState>,
    board: Entity<Board>,
    main: Entity<InputState>,
    review: Option<Sharing>,
    approved: Option<Sharing>,
    team: Team,
    rows: Vec<Row>,
    cloud: Vec<cloud::Row>,
    adding_cloud: bool,
    next: usize,
    open: Option<(Who, Entity<ModelPicker>)>,
    memory: Entity<Memory>,
    /// The user pressed Save, and the memory is on its way to the host.
    leaving: bool,
    focus: FocusHandle,
}

/// What came of Save.
pub(super) enum Saved {
    Team(Team),
    /// Something is wrong, or the host has to answer first. The page stays.
    NotYet,
}

impl TeamEditor {
    pub fn new(
        board: Entity<Board>,
        team: Team,
        user: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let user = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Optional username")
                .default_value(user)
        });
        cx.subscribe(&user, |_, _, _: &InputEvent, cx| cx.notify())
            .detach();
        let memory = cx.new(|cx| Memory::new(board.clone(), window, cx));
        cx.observe(&board, |this, board, cx| {
            let board = board.read(cx);
            this.cloud.retain_mut(|row| row.sync(board));
            cx.notify();
        })
        .detach();
        cx.observe(&memory, |this, memory, cx| {
            let memory = memory.read(cx);
            if this.leaving && !memory.saving(cx) {
                this.leaving = false;
                if !memory.changed(cx) {
                    cx.emit(Finish::Save);
                }
            }
            cx.notify();
        })
        .detach();
        let mut this = Self {
            user,
            board,
            main: name_field(&team.main, window, cx),
            review: None,
            approved: None,
            team,
            rows: Vec::new(),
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
            permissions: Permissions::Manual,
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

    pub fn username(&self, cx: &App) -> String {
        self.user
            .read(cx)
            .value()
            .trim()
            .trim_start_matches('@')
            .to_ascii_lowercase()
    }

    /// Why this team can't be saved.
    fn problem(&self, cx: &App) -> Option<String> {
        let nameless = |row: &Row| row.name.read(cx).value().trim().is_empty();
        if self.rows.iter().any(nameless) {
            return Some("Give each sub-agent a name.".into());
        }
        let name = self.username(cx);
        let team = self.edited(cx);
        if let Err(why) = globe_engine::board::check_username(&name)
            .and_then(|_| super::board::check_team(&team, &name))
        {
            return Some(why);
        }
        let board = self.board.read(cx);
        if team.cloud.iter().any(|seat| {
            !board.includes_cloud(seat)
                && (!board.online() || !board.cloud_online || !board.can_share_with(seat))
        }) {
            return Some(
                "Wait for Globe Connect to confirm each new assistant before saving.".into(),
            );
        }
        None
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

    pub fn save(&mut self, cx: &mut Context<Self>) -> Saved {
        let team = self.edited(cx);
        if self.problem(cx).is_some() {
            // The page says what is wrong with it.
            self.review = None;
            cx.notify();
            return Saved::NotYet;
        }
        let board = self.board.read(cx);
        let old = board.team();
        let new_recipients = old.main.model != team.main.model
            || team.seats.iter().any(|next| {
                !old.seats
                    .iter()
                    .any(|before| before.name == next.name && before.model == next.model)
            });
        let memory = self.memory.read(cx);
        let through = board.state().map_or(0, |state| state.last);
        let new_cloud = team.cloud.iter().any(|seat| !board.includes_cloud(seat));
        if memory.changed(cx) && !memory.can_save(cx) {
            self.review = None;
            cx.notify();
            return Saved::NotYet;
        }
        if memory.changed(cx)
            || new_cloud
            || new_recipients && (through > 0 || !board.memory().is_empty())
        {
            let sharing = Sharing {
                team: team.clone(),
                memory: memory.text.read(cx).value().to_string(),
                through,
            };
            if self.approved.as_ref() != Some(&sharing) {
                self.review = Some(sharing);
                cx.notify();
                return Saved::NotYet;
            }
        }
        if self.memory.read(cx).changed(cx) {
            self.leaving = self.memory.update(cx, |memory, cx| memory.save(cx));
            cx.notify();
            return Saved::NotYet;
        }
        Saved::Team(team)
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
        if self.review.take().is_some() {
            cx.notify();
            return true;
        }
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
        let picker = cx.new(|cx| {
            ModelPicker::new(model, window, cx)
                .for_board(cx)
                .with_effort(effort)
        });
        cx.subscribe_in(&picker, window, move |this, from, pick, window, cx| {
            if !matches!(&this.open, Some((_, open)) if open == from) {
                return;
            }
            match pick {
                Picked::Done | Picked::Models(_) => {
                    this.close(window, cx);
                }
                Picked::Accounts => {
                    this.close(window, cx);
                    cx.emit(OpenAccounts);
                }
                Picked::Model(model) => {
                    let levels = Gauge::read(model, None, cx).map(|gauge| gauge.levels);
                    this.renumber(who, model.provider, window, cx);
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
        self.open = Some((who, picker));
        cx.notify();
    }

    fn agent(&self, who: Who, cx: &mut Context<Self>) -> Div {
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
        let gauge = Gauge::read(&seat.model, seat.effort.as_deref(), cx).ok();
        let level = gauge.as_ref().and_then(|gauge| gauge.level.clone());
        let level = level.map(|level| effort::name(&level)).unwrap_or_default();
        let open = self.open.as_ref().filter(|(of, _)| *of == who);
        let picker = open.map(|(_, picker)| picker);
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
        let heading = div().flex().items_center().gap(px(8.)).h(px(32.));
        let field = row.map_or(&self.main, |row| &row.name);
        let heading = heading
            .child(logo::sized_tile(seat.model.provider, px(26.)))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(seat.model.provider.name()),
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
            .child(div().flex().child(model))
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
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(review) = &self.review {
            let names = super::board::recipients(&review.team);
            let memory = globe_core::readable::visible(&review.memory).into_owned();
            let sharing = format!(
                "The main agent can read this board. Workers receive their assignments and task \
                 messages. Project memory goes to {names}."
            );
            let edit = button("edit-team", "Keep editing")
                .acts_on(Fixed)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.review = None;
                    cx.notify();
                }));
            let confirm = button("confirm-team", "Confirm and save")
                .main()
                .acts_on(Serial(review.through as usize))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.approved = this.review.take();
                    cx.emit(Finish::Save);
                    cx.notify();
                }));
            return div()
                .debug_selector(|| "team-preview".into())
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Review sharing"),
                )
                .child(sharing)
                .when(
                    !review.team.cloud.is_empty() && super::board::cloud_allowed(),
                    |panel| {
                        panel.child(
                            div()
                                .debug_selector(|| "team-cloud-sharing".into())
                                .text_color(ui::WARNING)
                                .child(cloud::disclosure(&review.team.cloud)),
                        )
                    },
                )
                .when(!memory.is_empty(), |s| {
                    s.child(
                        div()
                            .id("memory-preview")
                            .max_h(px(168.))
                            .overflow_y_scroll()
                            .p(px(10.))
                            .rounded(px(8.))
                            .bg(ui::RAISED)
                            .child(memory),
                    )
                })
                .child(div().flex().gap(px(8.)).child(edit).child(confirm));
        }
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
        let mut agents = vec![self.agent(None, cx)];
        agents.extend(keys.into_iter().map(|key| self.agent(key, cx)));
        div()
            .debug_selector(|| "team-editor".into())
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .gap(px(11.))
            .child(section(
                "Board team",
                "Your main agent assigns tasks to named workers. Claude Code and Codex run with supervised permissions. Board answers never approve tools or merges.",
            ))
            .child(div().text_size(px(13.)).child("Your @name across all boards"))
            .child(Input::new(&self.user).aria_label("Your board username"))
            .children(agents)
            .when(self.team.main.permissions != Permissions::Manual
                || self.rows.iter().any(|row| row.seat.permissions != Permissions::Manual), |editor| {
                editor.child(div().flex().child(
                    button("supervise-team", "Use Supervised for all local board agents")
                        .acts_on(Fixed)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.team.main.permissions = Permissions::Manual;
                            for row in &mut this.rows {
                                row.seat.permissions = Permissions::Manual;
                            }
                            cx.notify();
                        })),
                ))
            })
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
            .when(!self.cloud.is_empty() || self.board.read(cx).cloud_address.is_some(), |editor| {
                editor.child(self.cloud_controls(cx))
            })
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
                "Only you can edit this note. Globe includes it when starting board agents. Check the recipients before you save.",
            ))
            .child(div().text_size(px(13.)).text_color(ui::MUTED)
                .child(super::board::recipients(&self.edited(cx))))
            .child(self.memory.clone())
            .child(super::board::manage(&self.board, cx))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(button("profile-cancel", "Cancel").acts_on(Fixed).on_click(
                        cx.listener(|_, _, _, cx| cx.emit(Finish::Cancel)),
                    ))
                    .child(button("profile-save", "Save").main().acts_on(Fixed).on_click(
                        cx.listener(|_, _, _, cx| cx.emit(Finish::Save)),
                    )),
            )
    }
}

#[cfg(test)]
mod tests;
