//! What a provider counts: the tokens of a turn, how full a session's context
//! is, and how much of the user's plan is gone. None of it holds any text.

use serde::{Deserialize, Serialize};
use std::ops::AddAssign;

/// Tokens that a model read and wrote.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    /// Read, and neither taken from the cache nor put there.
    #[serde(default)]
    pub input: u64,
    /// Written, with what the model thought.
    #[serde(default)]
    pub output: u64,
    #[serde(default)]
    pub cache_read: u64,
    /// Read for the first time and kept, so that the next request finds it.
    #[serde(default)]
    pub cache_write: u64,
}

impl Tokens {
    /// Output already includes reasoning.
    pub fn total(&self) -> u64 {
        self.input
            .saturating_add(self.output)
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_write)
    }

    pub fn is_zero(&self) -> bool {
        *self == Self::default()
    }
}

impl AddAssign for Tokens {
    fn add_assign(&mut self, more: Self) {
        self.input = self.input.saturating_add(more.input);
        self.output = self.output.saturating_add(more.output);
        self.cache_read = self.cache_read.saturating_add(more.cache_read);
        self.cache_write = self.cache_write.saturating_add(more.cache_write);
    }
}

/// API-equivalent USD per million tokens. An unpublished cache rate is distinct
/// from a published rate equal to the input price.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rates {
    pub input: f64,
    pub cache_read: Option<f64>,
    pub cache_write: f64,
    pub output: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Estimate {
    pub cost: f64,
    pub savings: f64,
    pub records: usize,
    pub unpriced: usize,
    pub priced_cache: u64,
    unknown_cache: bool,
}

impl Estimate {
    pub fn add(&mut self, tokens: Tokens, records: usize, rates: Option<Rates>) {
        self.records = self.records.saturating_add(records);
        self.unknown_cache |=
            tokens.cache_read > 0 && rates.and_then(|rate| rate.cache_read).is_none();
        let Some(rate) = rates else {
            self.unpriced = self.unpriced.saturating_add(records);
            return;
        };
        let million = 1_000_000.;
        self.cost += (tokens.input as f64 * rate.input
            + tokens.cache_read as f64 * rate.cache_read.unwrap_or(rate.input)
            + tokens.cache_write as f64 * rate.cache_write
            + tokens.output as f64 * rate.output)
            / million;
        if let Some(read) = rate.cache_read {
            self.priced_cache = self.priced_cache.saturating_add(tokens.cache_read);
            self.savings += tokens.cache_read as f64 * (rate.input - read).max(0.) / million;
        }
    }

    pub fn savings_status(&self) -> &'static str {
        if self.records == 0 || self.unknown_cache && self.priced_cache == 0 {
            "unavailable"
        } else if self.unknown_cache {
            "partial"
        } else {
            "complete"
        }
    }
}

/// What one model used in one turn, with its subagents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spent {
    pub model: String,
    pub tokens: Tokens,
}

/// How much of what a model can take in at once a session fills.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Context {
    pub model: String,
    /// What the last request held, with its answer.
    pub used: u64,
    /// The most a request can hold. Claude Code says so only as a turn ends.
    pub window: Option<u64>,
}

impl Context {
    /// Whether it was measured for this model. A list can name a variant, such as
    /// one with a longer context, in brackets that a reply leaves out.
    pub fn is_of(&self, model: &str) -> bool {
        let plain = |model: &str| model.split('[').next().unwrap_or_default().to_owned();
        plain(&self.model) == plain(model)
    }

    /// In percent, once both numbers are known.
    pub fn percent(&self) -> Option<u8> {
        let window = self.window.filter(|window| *window > 0)?;
        Some((self.used.saturating_mul(100) / window).min(100) as u8)
    }
}

/// The name of a limit that lasts so long, for every provider.
pub(crate) const FIVE_HOURS: &str = "5-hour limit";

/// One limit of a plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limit {
    /// Tells it from the provider's other limits.
    pub key: String,
    /// As in "5-hour limit".
    pub name: String,
    /// In percent, 100 once nothing is left.
    pub used: u8,
    /// When it starts again, in seconds since 1970.
    pub resets: Option<i64>,
    /// The only model that it counts, by a part of its name.
    pub model: Option<String>,
}

impl Limit {
    pub(crate) fn new(key: &str, name: String, used: f64, resets: Option<i64>) -> Self {
        Self {
            key: key.to_owned(),
            name,
            // Rounded up to 100, it would say that nothing is left. A float that is out
            // of range or no number becomes the nearest end.
            used: match used >= 100. {
                true => 100,
                false => used.round().clamp(0., 99.) as u8,
            },
            resets,
            model: None,
        }
    }

    /// Names the only model that this counts.
    pub(crate) fn of_model(mut self, model: &str) -> Self {
        self.name = format!("{} for {model}", self.name);
        self.model = Some(model.to_owned());
        self
    }

    /// Whether a prompt to this model counts toward it.
    pub fn covers(&self, model: &str) -> bool {
        let model = model.to_lowercase();
        let only = self.model.as_ref();
        only.is_none_or(|only| model.contains(&only.to_lowercase()))
    }

    /// Whether it starts again every five hours, which both providers have a limit for.
    pub fn lasts_five_hours(&self) -> bool {
        self.name == FIVE_HOURS
    }

    /// Whether it has started again since this was said, so that `used` is over.
    pub fn over(&self, now: i64) -> bool {
        self.resets.is_some_and(|at| at <= now)
    }

    pub fn used_at(&self, now: i64) -> u8 {
        if self.over(now) {
            0
        } else {
            self.used.min(100)
        }
    }
}

/// The limits of a plan, as far as the provider has said.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits(pub Vec<Limit>);

/// The time that a limit starts again can differ by a few seconds from one report to the
/// next.
const SAME: i64 = 60;

impl Limits {
    /// Takes what is newer. A provider may name only the limits that changed, and
    /// leave out what is as it was. So a limit keeps its name and its model.
    ///
    /// A limit that is used up stays so until it starts again. Another thread's reply can
    /// end later and report what it heard before that.
    pub fn merge(&mut self, newer: Self) {
        for limit in newer.0 {
            match self.0.iter_mut().find(|known| known.key == limit.key) {
                Some(known) => {
                    let again = match (known.resets, limit.resets) {
                        (Some(then), Some(at)) if at < then.saturating_sub(SAME) => continue,
                        (Some(then), Some(at)) => at > then.saturating_add(SAME),
                        (None, Some(_)) => true,
                        (_, None) => false,
                    };
                    if known.used < 100 || again {
                        known.used = limit.used;
                    }
                    known.resets = limit.resets.or(known.resets);
                }
                None => self.0.push(limit),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Context, Limit, Limits};

    #[test]
    fn newer_limits_replace_the_ones_they_name_and_keep_the_rest() {
        let limit = |key: &str, used| Limit::new(key, key.into(), used, Some(10));
        let mut limits = Limits(vec![limit("a", 5.7), limit("b", 41.3)]);
        limits.merge(Limits(vec![limit("b", 50.), limit("c", 1.)]));
        let used: Vec<_> = limits.0.iter().map(|l| (&*l.key, l.used)).collect();
        assert_eq!(used, [("a", 6), ("b", 50), ("c", 1)]);
    }

    #[test]
    fn a_late_report_cannot_replace_a_newer_window_in_either_order() {
        let window = |used, resets| {
            Limits(vec![Limit::new(
                "5h",
                "5-hour limit".into(),
                used,
                Some(resets),
            )])
        };
        for (old, current) in [
            (window(12., 1000), window(100., 19_000)),
            (window(100., 1000), window(12., 19_000)),
        ] {
            let mut forward = old.clone();
            forward.merge(current.clone());
            assert_eq!(forward, current);
            let mut reversed = current.clone();
            reversed.merge(old);
            assert_eq!(reversed, current);
            assert!(!reversed.0[0].over(2000));
        }
    }

    #[test]
    fn small_clock_differences_still_allow_updates_in_the_same_window() {
        let report = |used, resets| Limits(vec![Limit::new("a", "a".into(), used, Some(resets))]);
        let mut limits = report(10., 1000);
        limits.merge(report(100., 940));
        assert_eq!(limits.0[0].used, 100);
        limits.merge(report(20., 1000));
        assert_eq!(limits.0[0].used, 100);
    }

    #[test]
    fn a_limit_that_is_used_up_stays_so_until_it_starts_again() {
        let limit = |used, resets| Limits(vec![Limit::new("a", "a".into(), used, resets)]);
        let mut limits = limit(100., Some(1000));
        for late in [
            limit(84., Some(1000)),
            limit(84., Some(1003)),
            limit(84., None),
        ] {
            limits.merge(late);
            assert_eq!(limits.0[0].used, 100);
        }
        limits.merge(limit(2., Some(1000 + 5 * 60 * 60)));
        assert_eq!(limits.0[0].used, 2);
    }

    #[test]
    fn a_limit_of_one_model_stays_so_when_an_update_says_less() {
        let spark = Limit::new("s", "Weekly limit".into(), 80., Some(10)).of_model("Spark");
        let mut limits = Limits(vec![spark]);
        limits.merge(Limits(vec![Limit::new(
            "s",
            "Plan limit".into(),
            90.,
            None,
        )]));
        let [limit] = &limits.0[..] else {
            panic!("{limits:?}");
        };
        assert_eq!(
            (&*limit.name, limit.used, limit.resets),
            ("Weekly limit for Spark", 90, Some(10))
        );
        assert!(limit.covers("gpt-6-spark") && !limit.covers("gpt-6.3-astra"));
    }

    #[test]
    fn a_limit_stays_within_its_scale_and_ends_when_it_starts_again() {
        for (said, used) in [(-3., 0), (41.3, 41), (99.6, 99), (412., 100), (f64::NAN, 0)] {
            assert_eq!(Limit::new("a", "A".into(), said, None).used, used, "{said}");
        }
        let limit = Limit::new("a", "A".into(), 90., Some(10));
        assert_eq!((limit.over(9), limit.over(10)), (false, true));
        assert!(!Limit::new("a", "A".into(), 90., None).over(10));
    }

    #[test]
    fn a_context_has_no_share_until_its_size_is_known() {
        let context = |used, window| Context {
            model: "m".into(),
            used,
            window,
        };
        assert_eq!(context(50, None).percent(), None);
        assert_eq!(context(50, Some(0)).percent(), None);
        assert_eq!(context(50, Some(200)).percent(), Some(25));
        assert_eq!(context(u64::MAX, Some(200)).percent(), Some(100));
    }
}
