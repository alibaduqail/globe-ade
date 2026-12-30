//! Reports from Globe's local archive. These commands never start a provider.
use crate::spaces::Settings;
use globe_core::usage::{Estimate, Tokens};
use globe_engine::{
    accounts::Provider,
    usage::{self, Ledger},
};
use jiff::{Timestamp, civil::Date, tz::TimeZone};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    path::{Path, PathBuf},
    process::ExitCode,
    time::Instant,
};

const HELP: &str = "Globe usage · local reports

  globe usage tokens [--since YYYY-MM-DD] [--until YYYY-MM-DD]
  globe usage cost   [--since YYYY-MM-DD] [--until YYYY-MM-DD]
  globe usage limits

Reports use inclusive UTC dates. Each date defaults to today.
Use --base-dir DIR to read a different Globe data folder.
These JSON reports read saved usage only and never contact a provider.
Cost estimates use usage-prices.json in that folder, with T3 usagePriceOverrides,
usageModelAliases and usageModelFilter. An optional usage-model-rates.json
cache supplies standard rates. Unpriced records are counted separately.";

pub(super) fn run(args: &[OsString]) -> ExitCode {
    if matches!(args, [] | [_])
        && args
            .first()
            .is_none_or(|flag| flag == "--help" || flag == "-h")
    {
        println!("{HELP}");
        return ExitCode::SUCCESS;
    }
    match execute(args, Timestamp::now()) {
        Ok(report) => {
            println!("{report}");
            ExitCode::SUCCESS
        }
        Err(reason) => {
            eprintln!("Couldn’t read Globe usage. {reason}");
            ExitCode::FAILURE
        }
    }
}

fn day(arg: &std::ffi::OsStr) -> Result<Date, String> {
    arg.to_str()
        .and_then(|text| {
            text.parse::<Date>()
                .ok()
                .filter(|date| text.len() == 10 && date.to_string() == text)
        })
        .ok_or_else(|| "Expected a valid calendar date (YYYY-MM-DD).".into())
}

fn execute(args: &[OsString], now: Timestamp) -> Result<Value, String> {
    let Some((command, mut args)) = args.split_first() else {
        return Err(HELP.into());
    };
    let command = command.to_str().ok_or(HELP)?;
    let (mut root, mut since, mut until) = (None, None, None);
    while let Some((flag, tail)) = args.split_first() {
        if flag == "--json" {
            args = tail;
            continue;
        }
        let Some((value, rest)) = tail.split_first() else {
            return Err(HELP.into());
        };
        if flag == "--base-dir"
            && root.is_none()
            && !value.is_empty()
            && !value.as_encoded_bytes().starts_with(b"--")
        {
            root = Some(PathBuf::from(value));
        } else if flag == "--since" && since.is_none() && command != "limits" {
            since = Some(day(value)?);
        } else if flag == "--until" && until.is_none() && command != "limits" {
            until = Some(day(value)?);
        } else {
            return Err(HELP.into());
        }
        args = rest;
    }
    let root = root
        .or_else(|| Settings::path()?.parent().map(Path::to_owned))
        .ok_or("Globe data folder unavailable.")?;
    let today = now.to_zoned(TimeZone::UTC).date();
    let (since, until) = (since.unwrap_or(today), until.unwrap_or(today));
    if since > until {
        return Err("--since must not be after --until.".into());
    }
    if command == "limits" {
        return Ok(limits(&root, now));
    }
    if !matches!(command, "tokens" | "cost") {
        return Err(HELP.into());
    }
    let start = Instant::now();
    let ledger = usage::read(&root).map_err(|error| error.to_string())?;
    let mut report = daily(&ledger, now, since, until, command == "cost");
    report["scanDurationMs"] = json!(start.elapsed().as_millis());
    Ok(report)
}

fn limits(root: &Path, now: Timestamp) -> Value {
    let mut accounts = Vec::new();
    let mut notices = Vec::new();
    for (provider, driver) in [
        (Provider::Claude, "claudeAgent"),
        (Provider::Codex, "codex"),
    ] {
        let snapshot = match usage::limits::read(root, provider) {
            Ok(Some(snapshot)) if !snapshot.limits.0.is_empty() => snapshot,
            Ok(_) => continue,
            Err(_) => {
                notices.push(json!({"driver":driver,"message":"Couldn’t read cached limits."}));
                continue;
            }
        };
        let checked = Timestamp::from_millisecond(snapshot.checked_at_ms).ok();
        let windows: Vec<_> = snapshot
            .limits
            .0
            .iter()
            .map(|window| {
                let used = window.used_at(now.as_second());
                let kind = if window.lasts_five_hours() {
                    "session"
                } else if window.name.starts_with("Weekly") || window.name.starts_with("7-day") {
                    "weekly"
                } else if window.name.starts_with("Monthly") {
                    "monthly"
                } else {
                    "other"
                };
                let mut report = json!({
                    "id":window.key,"kind":kind,"label":window.name,
                    "usedPercent":used,"remainingPercent":100-used,
                    "expired":window.over(now.as_second())
                });
                if let Some(at) = window.resets.and_then(|at| Timestamp::from_second(at).ok()) {
                    report["resetsAt"] = json!(at.to_string());
                }
                if let Some(model) = &window.model {
                    report["modelIds"] = json!([model]);
                }
                report
            })
            .collect();
        accounts.push(json!({
            "id":format!("local/{driver}"),"driver":driver,"displayName":provider.name(),
            "sourceLabel":"Globe","limits":{"checkedAt":checked.map(|at| at.to_string()),"windows":windows}
        }));
    }
    json!({"readAt":now.to_string(),"cached":true,"accounts":accounts,"quotaSources":[],"notices":notices})
}

#[derive(Default)]
struct Bucket<'a> {
    records: usize,
    totals: Tokens,
    sessions: BTreeSet<&'a str>,
}

fn totals(tokens: Tokens) -> Value {
    json!({
        "uncachedInputTokens":tokens.input, "cachedInputTokens":tokens.cache_read,
        "cacheCreationTokens":tokens.cache_write, "outputTokens":tokens.output,
        "reasoningTokens":0
    })
}

fn daily(ledger: &Ledger, now: Timestamp, since: Date, until: Date, cost: bool) -> Value {
    let mut groups = BTreeMap::new();
    let mut total = Tokens::default();
    let mut unreadable = ledger.unreadable;
    for entry in &ledger.entries {
        let at = i64::try_from(entry.at_ms)
            .ok()
            .and_then(|at| Timestamp::from_millisecond(at).ok());
        let Some(at) = at else {
            unreadable += 1;
            continue;
        };
        let day = at.to_zoned(TimeZone::UTC).date();
        if day < since || day > until {
            continue;
        }
        let provider = match entry.provider {
            globe_engine::accounts::Provider::Claude => "claude",
            globe_engine::accounts::Provider::Codex => "codex",
            globe_engine::accounts::Provider::Acp => "acp",
        };
        let bucket = groups
            .entry((day, provider, &entry.model))
            .or_insert_with(Bucket::default);
        bucket.records += 1;
        bucket.sessions.insert(entry.thread.as_str());
        bucket.totals += entry.tokens;
        total += entry.tokens;
    }
    let mut all = Estimate::default();
    let prices = &ledger.prices;
    let buckets: Vec<_> = groups.into_iter().map(|((date, provider, model), bucket)| {
        let rate = prices.models.get(model).copied();
        let mut estimate = Estimate::default();
        estimate.add(bucket.totals,bucket.records,rate);
        all.add(bucket.totals,bucket.records,rate);
        json!({
            "day":date.to_string(),"provider":provider,"model":model,
            "totals":totals(bucket.totals),"records":bucket.records,"sessions":bucket.sessions.len(),
            "costSource":if rate.is_some() {"modelPriced"} else {"unpriced"},
            "costUsd":estimate.cost,"cacheSavingsUsd":estimate.savings,
            "pricedCachedInputTokens":estimate.priced_cache, "unpricedRecords":estimate.unpriced,
            "unpricedTokens":if rate.is_none() {bucket.totals.total()} else {0}
        })
    }).collect();
    let mut result = json!({
        "contractVersion":6, "readAt":now.to_string(), "timeZone":"UTC",
        "sinceDay":since.to_string(),"untilDay":until.to_string(),
        "totals":totals(total), "totalTokens":total.total(),
        "buckets":buckets,"sources":[],"accessRequests":[],
        "unreadableRecords":unreadable,"reasoningIncludedInOutput":true,
        "pricing":{
            "status":if prices.models.is_empty() {"unavailable"} else {"cached"},
            "source":"Globe local model prices","knownModels":prices.models.len(),
            "fetchedAt":prices.fetched_at_ms.and_then(|ms|Timestamp::from_millisecond(ms).ok()).map(|t|t.to_string()),
            "cacheUnreadable":prices.cache_unreadable
        }
    });
    if cost {
        result["costKind"] = json!("api-equivalent");
        result["costUsd"] = json!(all.cost);
        result["cacheSavingsUsd"] = json!(all.savings);
        result["cacheSavingsStatus"] = json!(all.savings_status());
        result["unpricedRecords"] = json!(all.unpriced);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn report(root: &std::path::Path, args: &[&str]) -> Result<serde_json::Value, String> {
        let mut args: Vec<OsString> = args.iter().map(OsString::from).collect();
        args.extend(["--base-dir".into(), root.as_os_str().to_owned()]);
        execute(&args, Timestamp::from_second(86_400).unwrap())
    }

    #[test]
    fn local_prices_preserve_unknown_costs_and_partial_cache_savings() {
        let dir = tempfile::tempdir().unwrap();
        let entry = |model| {
            json!({
                "at_ms":86_400_000, "project":"p","thread":"t","provider":"Claude","model":model,
                "input":1_000_000,"cache_read":1_000_000,"cache_write":1_000_000,"output":1_000_000
            })
        };
        let text = ["preview", "unknown", "skip"]
            .map(|name| entry(name).to_string())
            .join("\n");
        std::fs::write(dir.path().join("usage.jsonl"), text).unwrap();
        let before = report(dir.path(), &["cost"]).unwrap();
        assert_eq!(before["unpricedRecords"], 3);
        assert_eq!(before["cacheSavingsStatus"], "unavailable");
        let prices = json!({
            "usageModelAliases":{"preview":"known"},
            "usageModelFilter":{"exclude":[{"provider":"claude","model":"skip"}]},
            "usagePriceOverrides":{"known":{"inputCostPerMillionTokens":2.0,"outputCostPerMillionTokens":5.0,
                "cacheReadCostPerMillionTokens":0.5,"cacheWriteCostPerMillionTokens":3.0}}
        });
        std::fs::write(dir.path().join("usage-prices.json"), prices.to_string()).unwrap();
        let cost = report(dir.path(), &["cost"]).unwrap();
        assert_eq!(cost["costUsd"], 10.5);
        assert_eq!(cost["cacheSavingsUsd"], 1.5);
        assert_eq!(cost["cacheSavingsStatus"], "partial");
        assert_eq!(cost["buckets"][0]["model"], "known");
        assert_eq!(cost["buckets"][1]["unpricedTokens"], 4_000_000);
        assert_eq!(cost["unpricedRecords"], 1);
    }

    #[test]
    fn limits_report_only_cached_windows_and_isolate_invalid_readings() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("usage-limits-claude.json");
        let snapshot = json!({"checked_at_ms":86_399_000,"limits":[
            {"key":"five_hour","name":"5-hour limit","used":80,"resets":90_000,"model":null},
            {"key":"weekly","name":"Weekly","used":100,"resets":86_400,"model":"Opus"}
        ]})
        .to_string();
        std::fs::write(&source, &snapshot).unwrap();
        std::fs::write(dir.path().join("usage-limits-codex.json"), "broken").unwrap();
        let limits = report(dir.path(), &["limits"]).unwrap();
        assert_eq!(limits["cached"], true);
        assert_eq!(limits["notices"].as_array().unwrap().len(), 1);
        let account = &limits["accounts"][0];
        assert_eq!(account["driver"], "claudeAgent");
        assert_eq!(account["limits"]["checkedAt"], "1970-01-01T23:59:59Z");
        let windows = &account["limits"]["windows"];
        assert_eq!(windows[0]["remainingPercent"], 20);
        assert_eq!(windows[1]["expired"], true);
        assert_eq!(windows[1]["remainingPercent"], 100);
        assert_eq!(std::fs::read_to_string(source).unwrap(), snapshot);
    }

    #[test]
    fn daily_counts_use_inclusive_utc_days_and_keep_history_private() {
        let dir = tempfile::tempdir().unwrap();
        let entry = |at_ms, name| {
            json!({
                "at_ms":at_ms, "project":"/private/project", "thread":"private-id",
                "provider":"Claude","model":name, "input":10, "output":5,
                "cache_read":4,"cache_write":1
            })
        };
        let lines = [
            entry(86_399_999, "first"),
            entry(86_400_000, "one"),
            entry(86_400_001, "one"),
            entry(172_799_999, "two"),
            entry(172_800_000, "last"),
        ];
        std::fs::write(
            dir.path().join("usage.jsonl"),
            lines
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n")
                + "\nbroken\n",
        )
        .unwrap();
        let today = report(dir.path(), &["tokens"]).unwrap();
        assert_eq!(today["totalTokens"], 60);
        assert_eq!(today["totals"]["outputTokens"], 15);
        assert_eq!(today["buckets"][0]["model"], "one");
        assert_eq!(today["buckets"][0]["sessions"], 1);
        assert_eq!(today["buckets"][0]["records"], 2);
        assert_eq!(today["buckets"][1]["model"], "two");
        assert_eq!(today["unreadableRecords"], 1);
        assert!(!today.to_string().contains("private"));
        let both = report(
            dir.path(),
            &["tokens", "--since", "1970-01-01", "--until", "1970-01-02"],
        )
        .unwrap();
        assert_eq!(both["totalTokens"], 80);
        let missing_dir = ["limits", "--base-dir", "--json"].map(OsString::from);
        assert!(execute(&missing_dir, Timestamp::from_second(86_400).unwrap()).is_err());
        for args in [
            vec!["tokens", "--since", "2025-02-29"],
            vec!["tokens", "--since", "1970-01-03"],
            vec!["tokens", "--until", "1970-01-01T00:00:00Z"],
            vec!["limits", "--since", "1970-01-02"],
        ] {
            assert!(report(dir.path(), &args).is_err());
        }
    }
}
