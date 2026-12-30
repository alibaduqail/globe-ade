//! What the window knows about the user's plans, and how it writes counts and
//! times. The providers say both. See `globe_core::usage`.
use crate::{accounts::Provider, ui};
use globe_core::usage::{Limit, Limits};
use gpui::{prelude::*, *};
use jiff::{Timestamp, tz::TimeZone};
use std::{collections::HashMap, time::Duration};

/// From here on a limit is worth a word beside the message.
pub(crate) const NEAR: u8 = 75;
/// From here on it is likely to stop the work.
const CLOSE: u8 = 90;

/// The limits of the user's plans, as last heard.
#[derive(Clone, Default)]
pub(crate) struct Plans {
    known: HashMap<Provider, Limits>,
    pub(crate) checked: HashMap<Provider, Timestamp>,
    pub(crate) full_check: Option<Provider>,
}

impl Global for Plans {}

/// Where the user is. Finding out reads a file, so nobody knows for a moment after
/// the start.
pub(crate) struct Zone(TimeZone);

impl Global for Zone {}

/// Asks where the user is, who can have travelled since the last time.
pub(crate) fn locate(cx: &mut App) {
    let zone = cx.background_spawn(async { TimeZone::system() });
    cx.spawn(async move |cx| {
        let zone = zone.await;
        cx.update(|cx| {
            if cx.try_global::<Zone>().is_none_or(|known| known.0 != zone) {
                cx.set_global(Zone(zone));
            }
        });
    })
    .detach();
}

/// A provider listed every limit of the user's plan. What isn't there is gone, as
/// after another account signed in.
pub(crate) fn listed(provider: Provider, limits: Limits, cx: &mut App) {
    change(provider, true, |known| *known = limits, cx);
}

/// A provider said how much is used during a turn, which can leave out the limits
/// that are as they were.
pub(crate) fn heard(provider: Provider, limits: Limits, cx: &mut App) {
    change(provider, false, |known| known.merge(limits), cx);
}

fn change(provider: Provider, full: bool, change: impl FnOnce(&mut Limits), cx: &mut App) {
    let mut plans = cx.try_global::<Plans>().cloned().unwrap_or_default();
    let before = plans.known.get(&provider).cloned();
    change(plans.known.entry(provider).or_default());
    // Most replies change nothing, and then nothing has to be drawn.
    if full || before.as_ref() != plans.known.get(&provider) {
        plans.full_check = full.then_some(provider);
        plans.checked.insert(provider, now());
        cx.set_global(plans);
        await_reset(cx);
    }
    locate(cx);
}

/// How long to wait at most before the clock is looked at again.
const LOOK: Duration = Duration::from_secs(20);

/// The wait for the next limit to start again.
struct NextReset(#[expect(dead_code, reason = "dropping it ends the wait")] Task<()>);

impl Global for NextReset {}

/// Draws the limits again once one of them has started again, because what was used
/// of it is over then. Nothing else says so.
fn await_reset(cx: &mut App) {
    let now = now();
    let Some(plans) = cx.try_global::<Plans>() else {
        return;
    };
    let limits = plans.known.values().flat_map(|limits| &limits.0);
    let next = limits
        .filter_map(|limit| limit.resets.filter(|_| limit.used > 0))
        .filter(|at| *at > now.as_second())
        .min();
    let Some(next) = next else { return };
    let wait = cx.spawn(async move |cx| {
        // A timer can stand still while the computer sleeps, so this looks at the clock.
        loop {
            let left = next.saturating_sub(self::now().as_second());
            let Ok(left) = u64::try_from(left) else {
                break;
            };
            // A little later, so that it is over when that is asked.
            let wait = Duration::from_secs(left.saturating_add(1)).min(LOOK);
            cx.background_executor().timer(wait).await;
        }
        cx.update(|cx| {
            // Who follows the limits hears of it, although none was reported.
            let mut plans = cx.global::<Plans>().clone();
            plans.full_check = None;
            cx.set_global(plans);
            await_reset(cx);
        });
    });
    cx.set_global(NextReset(wait));
}

pub(crate) fn now() -> Timestamp {
    Timestamp::now()
}

/// What the provider said about the user's plan. `None` until it has.
pub(crate) fn plan(provider: Provider, cx: &App) -> Option<&[Limit]> {
    let plans = cx.try_global::<Plans>()?;
    Some(&plans.known.get(&provider)?.0)
}

/// The limit that a prompt to this model runs into first, if one is near.
pub(crate) fn pressing<'a>(limits: &'a [Limit], model: &str, now: Timestamp) -> Option<&'a Limit> {
    let near = limits
        .iter()
        .filter(|limit| limit.used >= NEAR && !limit.over(now.as_second()) && limit.covers(model));
    near.max_by_key(|limit| limit.used)
}

/// When no limit stops a prompt to this model any more, in seconds since 1970.
/// Nothing if none does now, or if the provider didn't say so for each that does.
pub(crate) fn free_at(limits: &[Limit], model: &str, now: Timestamp) -> Option<i64> {
    let reached = limits
        .iter()
        .filter(|limit| limit.used == 100 && !limit.over(now.as_second()) && limit.covers(model));
    let resets: Option<Vec<i64>> = reached.map(|limit| limit.resets).collect();
    resets?.into_iter().max()
}

/// When a limit starts again, in the user's own time.
pub(crate) fn resets(limit: &Limit, now: Timestamp, cx: &App) -> Option<String> {
    let at = Timestamp::from_second(limit.resets?).ok()?;
    (at > now).then(|| Some(moment(at, now, zone(cx)?)))?
}

/// A time in milliseconds since 1970, in the user's own time: "at 3:40 PM" or
/// "on January 5".
pub(crate) fn when(at_ms: u64, cx: &App) -> Option<String> {
    let at = Timestamp::from_millisecond(at_ms.try_into().ok()?).ok()?;
    let moment = moment(at, now(), zone(cx)?);
    let today = moment.starts_with(|c: char| c.is_ascii_digit());
    Some(format!("{} {moment}", if today { "at" } else { "on" }))
}

/// Says that a thread goes on by itself at this time, in milliseconds since 1970.
pub(crate) fn continues(at_ms: u64, cx: &App) -> Option<String> {
    Some(match when(at_ms, cx) {
        Some(when) => format!("Continues {when}"),
        None => "Continues later".into(),
    })
}

fn zone(cx: &App) -> Option<TimeZone> {
    Some(cx.try_global::<Zone>()?.0.clone())
}

/// When something was, in milliseconds since 1970: "3:40 PM" today, "January 5,
/// 3:40 PM" this year and "January 5, 2025" before that. Nothing while nobody has
/// asked where the user is.
pub(crate) fn past(at_ms: u64, cx: &App) -> Option<String> {
    let zone = zone(cx)?;
    let at = Timestamp::from_millisecond(at_ms.try_into().ok()?).ok()?;
    let (at, now) = (at.to_zoned(zone.clone()), now().to_zoned(zone));
    let format = match () {
        () if at.date() == now.date() => "%-I:%M %p",
        () if at.year() == now.year() => "%B %-d, %-I:%M %p",
        () => "%B %-d, %Y",
    };
    Some(at.strftime(format).to_string())
}

/// As someone would say it today: "3:40 PM", "Thu, 8:00 AM" or "January 5".
fn moment(at: Timestamp, now: Timestamp, zone: TimeZone) -> String {
    let (at, now) = (at.to_zoned(zone.clone()), now.to_zoned(zone));
    let days = now
        .date()
        .until(at.date())
        .map_or(0, |span| span.get_days());
    let format = match days {
        0 => "%-I:%M %p",
        // A week from now has the name of today.
        1..7 => "%a, %-I:%M %p",
        _ => "%B %-d",
    };
    at.strftime(format).to_string()
}

/// "950", "12.9K", "340K" or "4.2M".
pub(crate) fn short(count: u64) -> String {
    let (value, unit) = match count {
        // Rounded, these would be 1000K and 1000M.
        999_500_000.. => (count as f64 / 1e9, "B"),
        999_500.. => (count as f64 / 1e6, "M"),
        1000.. => (count as f64 / 1e3, "K"),
        _ => return count.to_string(),
    };
    let text = match value < 99.95 {
        true => format!("{value:.1}"),
        false => format!("{value:.0}"),
    };
    format!("{}{unit}", text.trim_end_matches(".0"))
}

/// The colour of something that is this full, in percent.
pub(crate) fn ink(used: u8, near: u8) -> ui::Shade {
    match used {
        used if used >= CLOSE.max(near) => ui::DANGER,
        used if used >= near => ui::WARNING,
        _ => ui::MUTED,
    }
}

/// A bar that fills up, and changes its colour as it gets close to the end.
pub(crate) fn meter(used: u8, near: u8) -> Div {
    let colour = ink(used, near);
    let filled = f32::from(used.min(100)) / 100.;
    div()
        .rounded_full()
        .overflow_hidden()
        .bg(Rgba::from(colour).opacity(0.24))
        .child(
            div()
                .h_full()
                .rounded_full()
                .w(relative(filled))
                // Something is used, so something has to show.
                .when(used > 0, |fill| fill.min_w(px(2.)))
                .bg(colour),
        )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::{free_at, heard, listed, moment, plan, pressing, short};
    use crate::accounts::Provider;
    use globe_core::usage::{Limit, Limits};
    use gpui::{App, TestAppContext};
    use jiff::{Timestamp, tz::TimeZone};

    /// Claude says how much of the weekly limit is used, which starts again in 2100.
    pub(crate) fn hear(used: u8, cx: &mut App) {
        let limit = Limit {
            key: "seven_day".into(),
            name: "Weekly limit".into(),
            used,
            resets: Some(4_102_444_800),
            model: None,
        };
        heard(Provider::Claude, Limits(vec![limit]), cx);
    }

    /// Claude says when its limit of five hours starts again.
    pub(crate) fn hear_five_hours(resets: i64, cx: &mut App) {
        let limit = Limit {
            key: "five_hour".into(),
            name: "5-hour limit".into(),
            used: 40,
            resets: Some(resets),
            model: None,
        };
        heard(Provider::Claude, Limits(vec![limit]), cx);
    }

    #[test]
    fn a_prompt_can_go_once_every_limit_in_its_way_has_started_again() {
        let limit = |used, resets, model: Option<&str>| Limit {
            key: String::new(),
            name: String::new(),
            used,
            resets,
            model: model.map(Into::into),
        };
        let now = Timestamp::from_second(100).unwrap();
        let free = |limits: &[Limit]| free_at(limits, "claude-opus-5-6", now);
        let (hours, week) = (limit(100, Some(200), None), limit(100, Some(900), None));
        assert_eq!(free(&[]), None);
        assert_eq!(free(&[limit(99, Some(200), None)]), None);
        assert_eq!(free(&[hours.clone(), week]), Some(900));
        // One that is over, and one of another model, stop nothing.
        let over = limit(100, Some(99), None);
        let sonnet = limit(100, Some(900), Some("Sonnet"));
        assert_eq!(free(&[over, sonnet, hours.clone()]), Some(200));
        // Nobody knows when this one starts again.
        assert_eq!(free(&[hours, limit(100, None, None)]), None);
    }

    #[gpui::test]
    fn only_a_full_refresh_can_move_a_limit_back_to_an_earlier_window(cx: &mut TestAppContext) {
        let report = |used, resets| {
            Limits(vec![Limit {
                key: "5h".into(),
                name: "5-hour limit".into(),
                used,
                resets: Some(resets),
                model: None,
            }])
        };
        let now = Timestamp::from_second(2000).unwrap();
        let retry = |cx: &App| free_at(plan(Provider::Codex, cx).unwrap(), "astra", now);
        cx.update(|cx| {
            heard(Provider::Codex, report(100, 19_000), cx);
            heard(Provider::Codex, report(12, 1000), cx);
            assert_eq!(retry(cx), Some(19_000));
            listed(Provider::Codex, report(12, 1000), cx);
            assert_eq!(retry(cx), None);
            assert_eq!(plan(Provider::Codex, cx).unwrap(), report(12, 1000).0);
        });
    }

    #[gpui::test]
    fn an_account_without_a_plan_ends_what_was_known(cx: &mut TestAppContext) {
        cx.update(|cx| hear(95, cx));
        let used = |cx: &mut TestAppContext| {
            cx.update(|cx| {
                let limits = plan(Provider::Claude, cx).unwrap_or_default();
                limits.iter().map(|limit| limit.used).collect::<Vec<_>>()
            })
        };
        // A turn that names no limit says nothing about them.
        cx.update(|cx| heard(Provider::Claude, Limits::default(), cx));
        assert_eq!(used(cx), [95]);
        cx.update(|cx| listed(Provider::Claude, Limits::default(), cx));
        assert!(used(cx).is_empty());
    }

    #[test]
    fn a_count_is_short_and_never_a_thousand_of_a_unit() {
        for (count, text) in [
            (0, "0"),
            (999, "999"),
            (1000, "1K"),
            (12_940, "12.9K"),
            (99_960, "100K"),
            (340_400, "340K"),
            (999_499, "999K"),
            (999_500, "1M"),
            (4_249_000, "4.2M"),
            (999_499_999, "999M"),
            (999_500_000, "1B"),
        ] {
            assert_eq!(short(count), text, "{count}");
        }
    }

    #[test]
    fn a_time_is_named_as_from_today() {
        let at = |text: &str| text.parse::<Timestamp>().unwrap();
        let now = at("2026-12-25T23:30:00Z");
        for (then, text) in [
            ("2026-12-25T23:45:00Z", "11:45 PM"),
            ("2026-12-26T07:20:00Z", "Sat, 7:20 AM"),
            ("2026-12-31T13:00:00Z", "Thu, 1:00 PM"),
            ("2027-01-01T13:00:00Z", "January 1"),
        ] {
            assert_eq!(moment(at(then), now, TimeZone::UTC), text, "{then}");
        }
        // The same moment is still today further west.
        let west = TimeZone::fixed(jiff::tz::offset(-8));
        assert_eq!(moment(at("2026-12-26T07:20:00Z"), now, west), "11:20 PM");
    }

    #[test]
    fn only_a_limit_that_would_stop_this_model_presses() {
        let limit = |key: &str, used, resets, model: Option<&str>| Limit {
            key: key.into(),
            name: key.into(),
            used,
            resets,
            model: model.map(str::to_owned),
        };
        let now = Timestamp::from_second(100).unwrap();
        let limits = [
            limit("low", 74, None, None),
            limit("near", 80, Some(200), None),
            limit("started again", 99, Some(100), None),
            limit("another model", 95, None, Some("Fable")),
        ];
        let pressing = |model: &str| pressing(&limits, model, now).map(|limit| &*limit.key);
        assert_eq!(pressing("claude-opus-5-6"), Some("near"));
        assert_eq!(pressing("claude-fable-5-2"), Some("another model"));
    }
}
