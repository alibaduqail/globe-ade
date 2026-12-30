//! Local summaries of T3's rotated Effect trace files. Never include span payloads.
use crate::spaces::Settings;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::File,
    io::{self, BufRead, BufReader, Read},
    path::{Path, PathBuf},
};

const HELP: &str = "globe trace summary [--base-dir DIR] [--since 30m|2h] [--limit N] [--json]";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Span {
    name: String,
    duration_ms: f64,
    end_time_unix_nano: String,
    #[serde(default)]
    exit: Option<Exit>,
    #[serde(default)]
    status: Status,
    #[serde(default)]
    attributes: Attributes,
}

#[derive(Deserialize)]
struct Exit {
    #[serde(rename = "_tag")]
    tag: String,
}

#[derive(Default, Deserialize)]
struct Status {
    code: Option<String>,
    message: Option<String>,
}

#[derive(Default, Deserialize)]
struct Attributes {
    #[serde(rename = "effect.fiber.interrupted", default)]
    interrupted: bool,
}

#[derive(Default)]
struct Series {
    durations: Vec<f64>,
    interrupted: usize,
    failures: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    name: String,
    count: usize,
    per_minute: Option<f64>,
    p50_ms: f64,
    p90_ms: f64,
    max_ms: f64,
    interrupted: usize,
    failures: usize,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Summary {
    span_count: usize,
    skipped_line_count: usize,
    first_end_ms: Option<i64>,
    last_end_ms: Option<i64>,
    spans: Vec<Row>,
}

fn parse(line: &[u8]) -> Option<(Span, i128)> {
    let span: Span = serde_json::from_slice(line).ok()?;
    if span.name.is_empty() || !span.duration_ms.is_finite() || span.duration_ms < 0. {
        return None;
    }
    let end = span.end_time_unix_nano.parse::<i128>().ok().or_else(|| {
        span.end_time_unix_nano
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .map(|n| n as i128)
    })?;
    Timestamp::from_nanosecond(end).ok()?;
    Some((span, end))
}

fn summarize(file: &Path, rotations: usize, window: Option<(i64, i64)>) -> io::Result<Summary> {
    use rustix::fs::{Mode, OFlags};
    let mut summary = Summary::default();
    let mut grouped = BTreeMap::<String, Series>::new();
    let mut bounds: Option<(i128, i128)> = None;
    for index in (0..rotations).rev() {
        let mut path = file.as_os_str().to_owned();
        if index > 0 {
            path.push(format!(".{index}"));
        }
        let fd = match rustix::fs::open(
            Path::new(&path),
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
        ) {
            Ok(fd) => File::from(fd),
            Err(rustix::io::Errno::NOENT) => continue,
            Err(error) => return Err(error.into()),
        };
        if !fd.metadata()?.is_file() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut reader = BufReader::new(fd);
        let mut line = Vec::new();
        const MAX_LINE: u64 = 2 << 20;
        loop {
            line.clear();
            let size = reader
                .by_ref()
                .take(MAX_LINE + 1)
                .read_until(b'\n', &mut line)?;
            if size == 0 {
                break;
            }
            if size as u64 > MAX_LINE {
                if !line.ends_with(b"\n") {
                    reader.skip_until(b'\n')?;
                }
                summary.skipped_line_count += 1;
                continue;
            }
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            let Some((span, end)) = parse(&line) else {
                summary.skipped_line_count += 1;
                continue;
            };
            let ms = end.div_euclid(1_000_000) as i64;
            if window.is_some_and(|(since, until)| ms < since || ms > until) {
                continue;
            }
            summary.span_count += 1;
            let (first, last) = bounds.get_or_insert((end, end));
            *first = (*first).min(end);
            *last = (*last).max(end);
            let safe = span.name.len() <= 160
                && span
                    .name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b));
            let key = if safe { span.name } else { "[other]".into() };
            let series = grouped.entry(key).or_default();
            series.durations.push(span.duration_ms);
            let exit = span.exit.as_ref().map(|e| e.tag.as_str());
            let status = span.status.code.as_deref();
            if exit == Some("Interrupted")
                || span.attributes.interrupted
                || status == Some("1") && span.status.message.as_deref() == Some("Interrupted")
            {
                series.interrupted += 1;
            }
            if exit == Some("Failure") || status == Some("2") {
                series.failures += 1;
            }
        }
    }
    let Some((first, last)) = bounds else {
        return Ok(summary);
    };
    summary.first_end_ms = Some(first.div_euclid(1_000_000) as i64);
    summary.last_end_ms = Some(last.div_euclid(1_000_000) as i64);
    let minutes = (last - first) as f64 / 60_000_000_000.;
    for (name, mut series) in grouped {
        series.durations.sort_unstable_by(f64::total_cmp);
        let count = series.durations.len();
        let percentile = |value: usize| series.durations[(value * count).div_ceil(100) - 1];
        let row = Row {
            name,
            count,
            per_minute: (minutes > 0.).then(|| count as f64 / minutes),
            p50_ms: percentile(50),
            p90_ms: percentile(90),
            max_ms: percentile(100),
            interrupted: series.interrupted,
            failures: series.failures,
        };
        summary.spans.push(row);
    }
    summary
        .spans
        .sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.name.cmp(&b.name)));
    Ok(summary)
}

fn parse_duration(text: &str) -> Option<i64> {
    let (amount, unit) = text.split_at(text.bytes().take_while(u8::is_ascii_digit).count());
    let factor = match unit {
        "ms" => 1,
        "s" => 1_000,
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        _ => return None,
    };
    let ms = amount.parse::<i64>().ok()?.checked_mul(factor)?;
    (ms > 0).then_some(ms)
}

fn trace_path(root: Option<PathBuf>) -> Result<PathBuf, String> {
    if root.is_none()
        && let Some(path) = std::env::var_os("T3CODE_TRACE_FILE")
    {
        return Ok(path.into());
    }
    let base = root
        .or_else(|| std::env::var_os("T3CODE_HOME").map(PathBuf::from))
        .or_else(|| Settings::path()?.parent().map(Path::to_owned))
        .ok_or("No data folder available.")?;
    let native = base.join("logs");
    let logs = if native.is_dir() {
        native
    } else {
        base.join("userdata/logs")
    };
    Ok(logs.join("server.trace.ndjson"))
}

pub(super) fn run(args: &[OsString]) -> Result<(), String> {
    let Some((command, mut args)) = args.split_first() else {
        return Err(HELP.into());
    };
    if command != "summary" {
        return Err(HELP.into());
    }
    let (mut json, mut root, mut since, mut limit) = (false, None, None, None);
    while let Some((flag, tail)) = args.split_first() {
        if flag == "--json" && !json {
            json = true;
            args = tail;
            continue;
        }
        let Some((value, rest)) = tail.split_first() else {
            return Err(HELP.into());
        };
        match flag.to_str() {
            Some("--base-dir") if root.is_none() && !value.is_empty() => {
                root = Some(PathBuf::from(value))
            }
            Some("--since") if since.is_none() => {
                since = Some(value.to_str().and_then(parse_duration).ok_or(HELP)?)
            }
            Some("--limit") if limit.is_none() => {
                limit = Some(
                    value
                        .to_str()
                        .and_then(|v| v.parse::<usize>().ok())
                        .filter(|v| *v > 0)
                        .ok_or(HELP)?,
                )
            }
            _ => return Err(HELP.into()),
        }
        args = rest;
    }
    let now = Timestamp::now().as_millisecond();
    let rotations = std::env::var("T3CODE_TRACE_MAX_FILES")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(10)
        .clamp(1, 100);
    let file = trace_path(root)?;
    let mut report = summarize(
        &file,
        rotations,
        since.map(|d| (now.saturating_sub(d), now)),
    )
    .map_err(|_| "Couldn’t read local trace files.")?;
    let names = report.spans.len();
    report.spans.truncate(limit.unwrap_or(25));
    if json {
        println!(
            "{}",
            serde_json::to_string(&report).map_err(|e| e.to_string())?
        );
    } else {
        println!(
            "{} spans · {} skipped lines",
            report.span_count, report.skipped_line_count
        );
        if !report.spans.is_empty() {
            println!(
                "{:<36} {:>7} {:>8} {:>9} {:>9} {:>9} {:>11} {:>7}",
                "span", "count", "/min", "p50 ms", "p90 ms", "max ms", "interrupted", "failed"
            );
            for row in &report.spans {
                println!(
                    "{:<36} {:>7} {:>8} {:>9.1} {:>9.1} {:>9.1} {:>11} {:>7}",
                    row.name,
                    row.count,
                    row.per_minute
                        .map(|r| format!("{r:.1}"))
                        .unwrap_or_else(|| "-".into()),
                    row.p50_ms,
                    row.p90_ms,
                    row.max_ms,
                    row.interrupted,
                    row.failures
                );
            }
        }
        if names > report.spans.len() {
            println!(
                "{} more span names. Increase --limit to see them.",
                names - report.spans.len()
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rotations_are_filtered_before_ranking_and_private_details_are_omitted() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("server.trace.ndjson");
        let span = |name: &str, at: i64, ms, exit: &str| {
            json!({
                "name":name,"durationMs":ms,"endTimeUnixNano":(at*1_000_000).to_string(),
                "exit":{"_tag":exit,"cause":"sensitive stack trace"},
                "attributes":{"project":"/Users/secret/repo"}
            })
            .to_string()
        };
        let first = [
            span("old", 99_999, 700, "Success"),
            span("active", 100_000, 4, "Success"),
            span("active", 120_000, 8, "Interrupted"),
        ];
        let second = [
            span("active", 160_000, 2, "Failure"),
            span("future", 160_001, 2, "Success"),
            span("other", 122_000, 9, "Success"),
        ];
        std::fs::write(dir.path().join("server.trace.ndjson.1"), first.join("\n")).unwrap();
        std::fs::write(&file, second.join("\n") + "\nnot-json\n").unwrap();
        let mut summary = summarize(&file, 2, Some((100_000, 160_000))).unwrap();
        assert_eq!(summary.span_count, 4);
        assert_eq!(summary.skipped_line_count, 1);
        summary.spans.truncate(1);
        let first = &summary.spans[0];
        assert_eq!(first.name, "active");
        assert_eq!((first.count, first.interrupted, first.failures), (3, 1, 1));
        assert_eq!(
            (first.p50_ms, first.p90_ms, first.per_minute),
            (4., 8., Some(3.))
        );
        let result = serde_json::to_string(&summary).unwrap();
        assert!(!result.contains("secret") && !result.contains("sensitive"));
        assert_eq!(parse_duration("30m"), Some(1_800_000));
        assert_eq!(parse_duration("2h"), Some(7_200_000));
        for invalid in ["", "-3m", "999999999999999999999d", "30days"] {
            assert_eq!(parse_duration(invalid), None);
        }
    }
}
