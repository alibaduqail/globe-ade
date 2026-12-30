//! What Codex counts, and how much of the user's plan it says is used.

use crate::session::{Event, SessionInfo};
use crate::usage::{Limit, Limits, Spent, Tokens};
use serde_json::Value;
use std::collections::BTreeMap;

/// Counts the tokens of the thread and of its subagents, each of which has a
/// thread of its own.
pub(super) struct Meters {
    main: String,
    /// By thread, with the model it runs.
    of: BTreeMap<String, (String, Meter)>,
}

impl Meters {
    pub fn new(main: &SessionInfo, resumed: bool) -> Self {
        let id = main.id.as_str().to_owned();
        let meter = (main.model.clone(), Meter::new(resumed));
        Self {
            of: BTreeMap::from([(id.clone(), meter)]),
            main: id,
        }
    }

    /// Notes the model of a subagent.
    pub fn started(&mut self, thread: &Value) {
        if let (Some(id), Some(model)) = (thread["id"].as_str(), thread["model"].as_str())
            && id != self.main
        {
            self.of(id).0 = model.to_owned();
        }
    }

    fn of(&mut self, thread: &str) -> &mut (String, Meter) {
        if !self.of.contains_key(thread) {
            let model = self.of[&self.main].0.clone();
            // It may have begun as a copy of another, with the count of that one.
            self.of.insert(thread.to_owned(), (model, Meter::new(true)));
        }
        self.of.get_mut(thread).expect("inserted above")
    }

    /// Takes in a new count. Returns how full the main thread is, if it is about
    /// that and a turn runs.
    pub fn read(&mut self, params: &Value, in_turn: bool) -> Option<Event> {
        let thread = params["threadId"].as_str()?;
        let main = thread == self.main;
        let (model, meter) = self.of(thread);
        let filled = meter.read(&params["tokenUsage"], model, in_turn || !main);
        filled.filter(|_| main)
    }

    /// What each model has used since the last time.
    pub fn take(&mut self) -> Vec<Spent> {
        let mut spent = BTreeMap::<&str, Tokens>::new();
        for (model, meter) in self.of.values_mut() {
            *spent.entry(model).or_default() += std::mem::take(&mut meter.turn);
        }
        let spent = spent.into_iter().filter(|(_, tokens)| !tokens.is_zero());
        let spent = spent.map(|(model, tokens)| Spent {
            model: model.to_owned(),
            tokens,
        });
        spent.collect()
    }
}

/// Counts the tokens of a turn. Codex counts from the start of the thread, and
/// may say the same count twice.
struct Meter {
    /// The thread's count when it was last read. Unknown for a thread that an
    /// earlier process began, until Codex says it.
    total: Option<Tokens>,
    turn: Tokens,
}

impl Meter {
    fn new(resumed: bool) -> Self {
        Self {
            total: (!resumed).then(Tokens::default),
            turn: Tokens::default(),
        }
    }

    /// Takes in a new count. Returns how full the thread is, if a turn runs. What
    /// comes before the first turn is about the thread as it was saved.
    fn read(&mut self, used: &Value, model: &str, in_turn: bool) -> Option<Event> {
        let total = tokens(&used["total"])?;
        let last = tokens(&used["last"])?;
        if in_turn {
            self.turn += match self.total {
                Some(before) => since(total, before),
                None => last,
            };
        }
        self.total = Some(total);
        in_turn.then(|| Event::ContextUsed {
            model: model.to_owned(),
            used: used["last"]["totalTokens"].as_u64().unwrap_or_default(),
            window: used["modelContextWindow"].as_u64(),
        })
    }
}

/// Codex counts what it read from the cache, or put there, as input too.
pub(super) fn tokens(count: &Value) -> Option<Tokens> {
    let of = |key: &str| count[key].as_u64().unwrap_or_default();
    let (cache_read, cache_write) = (of("cachedInputTokens"), of("cacheWriteInputTokens"));
    Some(Tokens {
        input: count["inputTokens"]
            .as_u64()?
            .saturating_sub(cache_read.saturating_add(cache_write)),
        output: of("outputTokens"),
        cache_read,
        cache_write,
    })
}

fn since(now: Tokens, before: Tokens) -> Tokens {
    Tokens {
        input: now.input.saturating_sub(before.input),
        output: now.output.saturating_sub(before.output),
        cache_read: now.cache_read.saturating_sub(before.cache_read),
        cache_write: now.cache_write.saturating_sub(before.cache_write),
    }
}

/// Reads the limits in an answer to `account/rateLimits/read`, or in the update
/// that names the ones that changed.
pub fn limits(snapshot: &Value) -> Limits {
    let id = snapshot["limitId"].as_str().unwrap_or("codex");
    let of = snapshot["limitName"].as_str();
    let windows = ["primary", "secondary"].into_iter().filter_map(|part| {
        let window = &snapshot[part];
        let name = lasts(window["windowDurationMins"].as_u64());
        let resets = window["resetsAt"].as_i64();
        let used = window["usedPercent"].as_f64()?;
        let limit = Limit::new(&format!("{id}/{part}"), name, used, resets);
        Some(match of {
            Some(model) => limit.of_model(model),
            None => limit,
        })
    });
    // What a workspace lets this user spend. Without a cap there is nothing to say.
    let own = &snapshot["individualLimit"];
    let own = own["remainingPercent"]
        .as_f64()
        .filter(|_| own["limit"] != "unlimited")
        .map(|left| {
            let key = format!("{id}/individual");
            Limit::new(
                &key,
                "Spending limit".into(),
                100. - left,
                own["resetsAt"].as_i64(),
            )
        });
    Limits(windows.chain(own).collect())
}

/// Names a limit by how long it lasts.
fn lasts(minutes: Option<u64>) -> String {
    const HOUR: u64 = 60;
    const DAY: u64 = 24 * HOUR;
    match minutes {
        Some(minutes) if minutes == 7 * DAY => "Weekly limit".into(),
        Some(minutes) if minutes >= DAY && minutes % DAY == 0 => {
            format!("{}-day limit", minutes / DAY)
        }
        Some(minutes) if minutes >= HOUR => format!("{}-hour limit", minutes.div_ceil(HOUR)),
        Some(minutes) if minutes > 0 => format!("{minutes}-minute limit"),
        _ => "Plan limit".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::{Meter, Meters, limits};
    use crate::{
        session::{Event, SessionId, SessionInfo},
        usage::Tokens,
    };
    use serde_json::{Value, json};

    /// `[input, cached, output]` for the thread so far, and for the last request.
    fn count(total: [u64; 3], last: [u64; 3]) -> Value {
        let of = |[input, cached, output]: [u64; 3]| {
            json!({
                "inputTokens": input, "cachedInputTokens": cached, "outputTokens": output,
                "reasoningOutputTokens": 0, "totalTokens": input + output,
            })
        };
        json!({"total": of(total), "last": of(last), "modelContextWindow": 1000})
    }

    fn tokens(input: u64, cache_read: u64, output: u64) -> Tokens {
        Tokens {
            input,
            output,
            cache_read,
            cache_write: 0,
        }
    }

    #[test]
    fn a_turn_counts_each_request_once() {
        let mut meter = Meter::new(false);
        let first = count([100, 40, 10], [100, 40, 10]);
        let filled = Event::ContextUsed {
            model: "m".into(),
            used: 110,
            window: Some(1000),
        };
        assert_eq!(meter.read(&first, "m", true), Some(filled));
        // Codex says it again when only the limits changed.
        meter.read(&first, "m", true);
        meter.read(&count([250, 140, 15], [150, 100, 5]), "m", true);
        assert_eq!(std::mem::take(&mut meter.turn), tokens(110, 140, 15));
        meter.read(&count([260, 140, 16], [10, 0, 1]), "m", true);
        assert_eq!(meter.turn, tokens(10, 0, 1));
    }

    #[test]
    fn a_resumed_thread_does_not_count_its_past_again() {
        // Codex may say what the thread had used as it opens, or not.
        let past = count([5000, 4000, 300], [900, 800, 20]);
        let next = count([5100, 4080, 310], [100, 80, 10]);
        for told in [true, false] {
            let mut meter = Meter::new(true);
            if told {
                assert_eq!(meter.read(&past, "m", false), None);
            }
            meter.read(&next, "m", true);
            assert_eq!(meter.turn, tokens(20, 80, 10), "{told}");
        }
    }

    #[test]
    fn a_subagent_counts_for_its_own_model_and_fills_no_context() {
        let main = SessionInfo {
            id: SessionId::new("main"),
            model: "astra".into(),
            cwd: "/".into(),
        };
        let mut meters = Meters::new(&main, false);
        meters.started(&json!({"id":"helper","model":"luna","parentThreadId":"main"}));
        let used = |thread: &str, tokens| json!({"threadId":thread,"tokenUsage":tokens});
        let first = used("main", count([100, 0, 10], [100, 0, 10]));
        assert!(meters.read(&first, true).is_some());
        let helper = used("helper", count([7, 0, 1], [7, 0, 1]));
        assert_eq!(meters.read(&helper, true), None);
        // One that Codex didn't announce. It also counts once the turn is over.
        let other = used("other", count([5, 0, 1], [5, 0, 1]));
        assert_eq!(meters.read(&other, false), None);
        let spent = |meters: &mut Meters| -> Vec<(String, Tokens)> {
            let spent = meters.take().into_iter();
            spent.map(|spent| (spent.model, spent.tokens)).collect()
        };
        let all = [
            ("astra".into(), tokens(105, 0, 11)),
            ("luna".into(), tokens(7, 0, 1)),
        ];
        assert_eq!(spent(&mut meters), all);
        assert_eq!(spent(&mut meters), []);
    }

    #[test]
    fn a_spending_limit_is_one_too_unless_it_has_no_cap() {
        let own = |limit: &str| {
            let own = json!({"limit":limit,"remainingPercent":30,"resetsAt":5,"used":"7"});
            limits(&json!({"individualLimit":own})).0
        };
        let read = own("10");
        assert_eq!((&*read[0].name, read[0].used), ("Spending limit", 70));
        assert!(own("unlimited").is_empty());
    }

    #[test]
    fn a_limit_is_named_by_how_long_it_lasts() {
        let window = |minutes: Value| json!({"usedPercent": 9, "windowDurationMins": minutes, "resetsAt": 5});
        let read = |snapshot: Value| -> Vec<(String, String)> {
            let limits = limits(&snapshot).0.into_iter();
            limits.map(|limit| (limit.key, limit.name)).collect()
        };
        let named = |key: &str, name: &str| (key.to_owned(), name.to_owned());
        assert_eq!(
            read(
                json!({"limitId": "codex", "primary": window(json!(300)), "secondary": window(json!(10080))})
            ),
            [
                named("codex/primary", "5-hour limit"),
                named("codex/secondary", "Weekly limit")
            ]
        );
        assert_eq!(
            read(
                json!({"limitId": "x", "limitName": "Spark", "primary": window(json!(43200)), "secondary": null})
            ),
            [named("x/primary", "30-day limit for Spark")]
        );
        assert_eq!(
            read(json!({"primary": window(Value::Null)})),
            [named("codex/primary", "Plan limit")]
        );
        assert_eq!(read(Value::Null), []);
    }
}
