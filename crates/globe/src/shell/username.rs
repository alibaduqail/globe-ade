//! What agents write after `@` to reach the user. The host keeps it. The user
//! chooses it on a page of its own in Settings, or once they signed in to Globe
//! Connect.
use super::{Shell, settings::Panel};
use crate::{
    press::Fixed,
    ui::{self, button},
};
use globe_engine::board::{Say, check_username};
use globe_host::{Asked, connect::State};
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputEvent, InputState};

/// The name as it would be saved: whoever types "@Sam" means "sam".
fn plain(typed: &str) -> String {
    typed.trim().trim_start_matches('@').to_lowercase()
}

/// The name, as far as this window knows it.
#[derive(Default)]
pub(super) struct Username {
    /// As the host says it. An empty one was chosen too.
    name: Option<String>,
    /// The host said what it has, even if that is nothing.
    told: bool,
    /// What an earlier Globe kept in the settings, until the host has a name.
    old: String,
    /// Why the host didn't take the last one.
    problem: Option<String>,
    #[cfg(test)]
    pub said: Vec<Say>,
}

impl Username {
    pub fn kept(old: String) -> Self {
        Self {
            old,
            ..Self::default()
        }
    }

    pub fn old(&self) -> &str {
        &self.old
    }

    /// Empty if there is none.
    pub fn text(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.old)
    }
}

impl Shell {
    /// Has the host keep this name, or only say which one it has.
    pub(super) fn say_name(&mut self, name: Option<String>) {
        let say = Say::Name(name);
        #[cfg(test)]
        self.username.said.push(say.clone());
        if let Ok(asked) = serde_json::to_value(Asked::Board(say.into())) {
            self.engine.ask_host(asked);
        }
    }

    pub(super) fn hear_name(
        &mut self,
        name: Option<String>,
        problem: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if name.is_none() && problem.is_none() && !self.username.old.is_empty() {
            return self.say_name(Some(self.username.old.clone()));
        }
        self.username.told = true;
        self.username.name = name;
        self.username.problem = problem;
        if self.username.name.is_some() && !std::mem::take(&mut self.username.old).is_empty() {
            self.save();
        }
        self.share_teams(cx);
        self.ready_name_field(window, cx);
        cx.notify();
    }

    /// Whether to ask for a name on the page of Globe Connect: the person has
    /// signed in, nobody asked before, and no code is there to compare.
    fn asks_name(&self, cx: &App) -> bool {
        let connect = self.connect.read(cx).status();
        let calm = !matches!(
            connect.state,
            State::Compare { .. } | State::Confirmed { .. } | State::Leaving
        );
        self.panel == Some(Panel::Phone)
            && self.username.told
            && self.username.name.is_none()
            && calm
            && connect.who.is_some()
    }

    /// Makes the field where the page shows one. It keeps what was typed.
    pub(super) fn ready_name_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let asks = self.asks_name(cx);
        if self.panel != Some(Panel::Username) && !asks {
            self.name_field = None;
            return;
        }
        if self.name_field.is_some() {
            return;
        }
        let mut name = self.username.text().to_owned();
        if asks {
            let who = self.connect.read(cx).status().who.clone();
            name = plain(&who.unwrap_or_default());
            if self.name_problem(&name).is_some() {
                name.clear();
            }
        }
        let field = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("For example, sam")
                .default_value(name)
                .validate(|name, _| name.chars().count() <= 32)
        });
        cx.subscribe(&field, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Change => {
                this.username.problem = None;
                cx.notify();
            }
            InputEvent::PressEnter { .. } => this.save_name(cx),
            _ => {}
        })
        .detach();
        self.name_field = Some(field);
    }

    /// Why agents couldn't call the user this.
    fn name_problem(&self, name: &str) -> Option<String> {
        if let Err(why) = check_username(name) {
            return Some(why);
        }
        let taken = |space: &&super::Space| {
            let team = space.project.team();
            team.seats.iter().any(|seat| seat.name == name)
        };
        let space = self.spaces.iter().find(taken)?.project.name();
        Some(format!(
            "A sub-agent in {space} has that name. Choose another."
        ))
    }

    fn save_name(&mut self, cx: &mut Context<Self>) {
        let Some(field) = &self.name_field else {
            return;
        };
        let name = plain(&field.read(cx).value());
        // The host's answer changes what is shown.
        if name != self.username.text() && self.name_problem(&name).is_none() {
            self.say_name(Some(name));
        }
    }

    /// The field with its button, and what is wrong with the name in it.
    fn name_row(&self, cx: &mut Context<Self>) -> Option<(String, Option<String>, Div)> {
        let field = self.name_field.as_ref()?;
        let name = plain(&field.read(cx).value());
        let problem = self.name_problem(&name);
        let problem = problem.or_else(|| self.username.problem.clone());
        let ready = name != self.username.text() && self.name_problem(&name).is_none();
        let save = button("username-save", "Save")
            .main()
            .h(px(32.))
            .when(!ready, |button| {
                button.off(match &problem {
                    Some(_) => "Agents can’t use this name",
                    None if name.is_empty() => "Type a name first",
                    None => "This name is saved",
                })
            })
            .acts_on(Fixed)
            .on_click(cx.listener(|this, _, _, cx| this.save_name(cx)));
        let field = div()
            .debug_selector(|| "username-field".into())
            .flex_1()
            .min_w_0()
            .child(Input::new(field).aria_label("Your name for agents"));
        let row = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(div().text_size(px(16.)).text_color(ui::MUTED).child("@"))
            .child(field)
            .child(save);
        Some((name, problem, row))
    }

    /// Asked once, right after the person signed in.
    pub(super) fn name_question(&self, cx: &mut Context<Self>) -> Option<Div> {
        if !self.asks_name(cx) {
            return None;
        }
        let (_, problem, row) = self.name_row(cx)?;
        let skip = button("username-skip", "Skip")
            .h(px(32.))
            .acts_on(Fixed)
            .on_click(cx.listener(|this, _, _, _| this.say_name(Some(String::new()))));
        let view = column()
            .debug_selector(|| "username-question".into())
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("What should agents call you?"),
            )
            .child(row.child(skip))
            .child(match problem {
                Some(why) => trouble(why),
                None => note(
                    "An agent that needs you writes this name after an @. It stays on your own \
                     devices, and you can change it in Settings.",
                ),
            });
        Some(view)
    }

    pub(super) fn username_view(&self, cx: &mut Context<Self>) -> Div {
        let Some((name, problem, row)) = self.name_row(cx) else {
            return div();
        };
        let words = if name.is_empty() {
            "Without a name, agents can’t mention you. Their questions and permission requests \
             still reach you under Needs you."
                .to_owned()
        } else {
            format!(
                "When something needs you, an agent writes @{name} in a post, and the post shows \
                 under Needs you."
            )
        };
        column()
            .child(
                div()
                    .line_height(px(20.))
                    .text_color(ui::MUTED)
                    .child("What the agents of every space call you."),
            )
            .child(row)
            .child(problem.map_or_else(|| note(words), trouble))
    }
}

fn column() -> Div {
    div()
        .w_full()
        .max_w(px(480.))
        .flex()
        .flex_col()
        .gap(px(11.))
}

fn trouble(why: String) -> Div {
    div()
        .debug_selector(|| "username-problem".into())
        .text_size(px(13.))
        .text_color(ui::WARNING)
        .child(why)
}

fn note(words: impl Into<SharedString>) -> Div {
    div()
        .debug_selector(|| "username-note".into())
        .text_size(px(13.))
        .line_height(px(19.))
        .text_color(ui::MUTED)
        .child(words.into())
}

#[cfg(test)]
mod tests;
