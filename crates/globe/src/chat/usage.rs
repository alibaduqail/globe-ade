//! How full the thread's context is, and a limit of the user's plan that is near,
//! at the end of the line under the composer.
use super::Chat;
use crate::{
    accounts::Provider,
    models::{Catalog, Model},
    press::Fixed,
    ui::{self, Button, button},
    usage::{self, meter, short},
};
use globe_core::usage::{Context as Fill, Limit};
use globe_engine::thread::Thread;
use gpui::{prelude::*, *};

/// A context this full is worth a colour, in percent.
const FULL: u8 = 80;

/// The user wants to see what all their threads used.
pub(crate) struct OpenUsage;
impl EventEmitter<OpenUsage> for Chat {}

impl Chat {
    /// Nothing, as long as there is nothing to say.
    pub(super) fn usage_marks(&self, cx: &mut Context<Self>) -> Option<Div> {
        let model = self.model(cx);
        let entry = cx.global::<Catalog>().find(&model);
        let runs = entry.map(|entry| entry.resolved.clone());
        let limit = self.limit_mark(&model, runs.as_deref(), cx);
        let context = self.thread.read(|thread| thread.context().cloned());
        // Another model can take in more or less, and says how much with its reply.
        let context = context.filter(|fill| runs.as_ref().is_none_or(|runs| fill.is_of(runs)));
        let context = context.and_then(|fill| self.context_mark(&fill, cx));
        if limit.is_none() && context.is_none() {
            return None;
        }
        let marks = div().flex().flex_shrink_0().items_center().gap(px(4.));
        Some(marks.children(limit).children(context))
    }

    fn context_mark(&self, fill: &Fill, cx: &mut Context<Self>) -> Option<Button> {
        let (percent, window) = (fill.percent()?, fill.window?);
        let provider = self.thread.read(Thread::active_provider);
        let held = format!("{} of {} tokens", short(fill.used), short(window));
        let tip = match provider {
            Provider::Acp => format!("The agent reports {held} in this thread’s context window."),
            Provider::Claude | Provider::Codex => {
                let now = if provider == Provider::Claude {
                    ". Type /compact to do it now"
                } else {
                    ""
                };
                format!(
                    "This thread fills {held}, all that the model can take in at once. \
                     {} shortens the conversation by itself before that is full{now}",
                    provider.name()
                )
            }
        };
        Some(
            mark("context", format!("Context {percent}%"))
                .name(format!("Context {percent}% full, {held}"))
                .tip(tip)
                .child(meter(percent, FULL).w(ui::pt(26.)).h(ui::pt(4.)))
                .child(format!("Context {percent}%"))
                .when(percent >= FULL, |mark| {
                    mark.text_color(usage::ink(percent, FULL))
                })
                .acts_on(Fixed)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(OpenUsage))),
        )
    }

    /// `runs` is the model behind the choice, if the lists know it.
    fn limit_mark(
        &self,
        model: &Model,
        runs: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Option<Button> {
        // A backend of the user's own has nothing to do with their plan.
        if model.backend.is_some() {
            return None;
        }
        let now = usage::now();
        let runs = runs.or(model.id.as_deref()).unwrap_or_default();
        let limits = usage::plan(model.provider, cx)?;
        let limit = usage::pressing(limits, runs, now)?;
        let Limit { name, used, .. } = limit;
        let resets = usage::resets(limit, now, cx);
        let (text, colour) = match (used, &resets) {
            // Then this is all that matters.
            (100, Some(at)) => (format!("{name} reached · resets {at}"), ui::DANGER),
            (100, None) => (format!("{name} reached"), ui::DANGER),
            _ => (format!("{name} {used}% used"), ui::WARNING),
        };
        let provider = model.provider.name();
        let mut tip = match resets.filter(|_| *used < 100) {
            Some(at) => format!("{provider}: {text}. Resets {at}"),
            None => format!("{provider}: {text}"),
        };
        let general = |limit: &Limit| limit.model.is_none() && !limit.over(now.as_second());
        let all_stop = limits
            .iter()
            .any(|limit| general(limit) && limit.used == 100);
        if limit.model.is_some() && *used == 100 && !all_stop {
            tip += ". Your other models still work";
        }
        Some(
            mark("plan-limit", text)
                .text_color(colour)
                .tip(tip)
                .acts_on(Fixed)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(OpenUsage))),
        )
    }
}

/// A button as quiet as the line it is in.
fn mark(id: &'static str, title: String) -> Button {
    button(id, title)
        .quiet()
        .small()
        // The line is 18 high, and a pointer needs 24.
        .my(px(-4.))
        .px(px(6.))
        .gap(px(6.))
        .text_color(ui::MUTED)
        .font_weight(FontWeight::NORMAL)
}
