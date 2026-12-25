//! What agents write after `@` to reach the user.
use super::{Shell, settings::button};
use crate::{
    chat::permissions,
    press::{Fixed, Press},
};
use globe_engine::board::{Seat, Team};
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputEvent, InputState};

/// The name as it would be saved: whoever types "@Sam" means "sam".
fn plain(typed: &str) -> String {
    typed.trim().trim_start_matches('@').to_lowercase()
}

impl Shell {
    /// The field on the page, with the name that is saved.
    pub(super) fn name_field(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("For example, sam")
                .default_value(self.username.clone())
                .validate(|name, _| name.chars().count() <= 32)
        });
        cx.subscribe(&name, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { .. } => this.save_name(cx),
            _ => {}
        })
        .detach();
        name
    }

    /// Why agents couldn't call the user this.
    fn name_problem(&self, name: &str) -> Option<String> {
        if name.is_empty() {
            return None;
        }
        // The rules for the name of a seat, which also keep "main" and "all" free.
        let seat = Seat {
            name: name.into(),
            ..Seat::default()
        };
        let alone = Team {
            seats: vec![seat],
            ..Team::default()
        };
        if let Err(why) = alone.check("") {
            return Some(why.replace("Name a seat with", "Use"));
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
        if name != self.username && self.name_problem(&name).is_none() {
            self.username = name;
            self.save();
            self.share_teams(cx);
            cx.notify();
        }
    }

    pub(super) fn username_view(&self, cx: &mut Context<Self>) -> Div {
        let Some(field) = &self.name_field else {
            return div();
        };
        let name = plain(&field.read(cx).value());
        let problem = self.name_problem(&name);
        let ready = name != self.username && problem.is_none();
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
        let save = button("username-save", "Save")
            .debug_selector(|| "username-save".into())
            .role(Role::Button)
            .tab_index(0)
            .focus_visible(|s| s.border_1().border_color(rgba(0xffffffb0)))
            .h(px(32.))
            .when(!ready, |button| button.opacity(0.35).cursor_default())
            .acts_on(Fixed)
            .on_click(cx.listener(|this, _, _, cx| this.save_name(cx)));
        let field = div()
            .debug_selector(|| "username-field".into())
            .flex_1()
            .min_w_0()
            .child(Input::new(field).aria_label("Your name for agents"));
        div()
            .w_full()
            .max_w(px(480.))
            .flex()
            .flex_col()
            .gap(px(11.))
            .child(
                div()
                    .line_height(px(20.))
                    .text_color(rgb(0xb5b4bf))
                    .child("What the agents of every space call you."),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(16.))
                            .text_color(rgb(0xaaa9b5))
                            .child("@"),
                    )
                    .child(field)
                    .child(save),
            )
            .children(problem.clone().map(|why| {
                div()
                    .debug_selector(|| "username-problem".into())
                    .text_size(px(13.))
                    .text_color(rgb(permissions::WARNING))
                    .child(why)
            }))
            .when(problem.is_none(), |view| {
                view.child(
                    div()
                        .debug_selector(|| "username-note".into())
                        .text_size(px(13.))
                        .line_height(px(19.))
                        .text_color(rgb(0xaaa9b5))
                        .child(words),
                )
            })
    }
}

#[cfg(test)]
mod tests;
