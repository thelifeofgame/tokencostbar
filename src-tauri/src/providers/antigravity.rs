//! Antigravity quotas from the signed-in `agy` CLI
//! (`agy -p /usage --output-format json`, CLI 1.1.11+). Models share a
//! 5-hour and a weekly limit per group ("Gemini Models", "Claude and GPT models").

use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::Deserialize;

use super::{
    failed, find_program, ok, parse_time, run_cli, CollectContext, FetchError, Plan,
    ProviderCollector, ProviderEntry, WindowSpec,
};
use crate::schema::{DataMode, QuotaWindow, WindowId};

const KEY: &str = "antigravity";

pub struct Antigravity;

#[derive(Deserialize)]
struct Report {
    status: Option<String>,
    command: Option<Command>,
}

#[derive(Deserialize)]
struct Command {
    data: Option<Data>,
}

#[derive(Deserialize)]
struct Data {
    #[serde(default)]
    groups: Vec<Group>,
}

#[derive(Deserialize)]
struct Group {
    name: String,
    #[serde(default)]
    buckets: Vec<Bucket>,
}

#[derive(Deserialize)]
struct Bucket {
    window: Option<String>,
    remaining_fraction: Option<f64>,
    reset_time: Option<String>,
}

fn short_group(name: &str) -> &str {
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("gemini") {
        "Gemini"
    } else if lower.contains("claude") || lower.contains("gpt") {
        "Claude & GPT"
    } else {
        name.trim_end_matches(" models").trim_end_matches(" Models")
    }
}

fn windows_from(raw: &str, now: DateTime<Utc>) -> Result<Vec<QuotaWindow>, FetchError> {
    let r: Report = serde_json::from_str(raw.trim())
        .map_err(|_| FetchError::Other("Antigravity usage report format changed".into()))?;
    if r.status.as_deref().is_some_and(|s| s != "SUCCESS") {
        return Err(FetchError::Auth(
            "Antigravity CLI isn't signed in. Run `agy` and sign in".into(),
        ));
    }
    let groups = r
        .command
        .and_then(|c| c.data)
        .map(|d| d.groups)
        .unwrap_or_default();
    let mut out = Vec::new();
    for g in &groups {
        for b in &g.buckets {
            let Some(frac) = b.remaining_fraction else {
                continue;
            };
            let (id, secs, span) = match b.window.as_deref() {
                Some("5h") => (WindowId::Session5h, 18_000, "5-hour"),
                Some("weekly") => (WindowId::Weekly, 604_800, "weekly"),
                Some("daily") => (WindowId::Daily, 86_400, "daily"),
                _ => continue,
            };
            // Untouched buckets report the Unix epoch as their reset time.
            let resets = b
                .reset_time
                .as_deref()
                .and_then(parse_time)
                .filter(|t| t.timestamp() > 0);
            let label = format!("{} {span}", short_group(&g.name));
            out.push(
                WindowSpec::percent(id, &label, Some(secs), (1.0 - frac) * 100.0, resets)
                    .build(now),
            );
        }
    }
    if out.is_empty() {
        return Err(FetchError::Other(
            "Antigravity reported no quota buckets".into(),
        ));
    }
    // Session windows first, then weekly, keeping group order within each.
    out.sort_by_key(|w| match w.window_id {
        WindowId::Session5h => 0,
        WindowId::Daily => 1,
        _ => 2,
    });
    Ok(out)
}

fn agy_path() -> Option<std::path::PathBuf> {
    find_program("agy").or_else(|| {
        let p = super::home().join(".local").join("bin").join("agy");
        p.is_file().then_some(p)
    })
}

#[async_trait]
impl ProviderCollector for Antigravity {
    fn key(&self) -> &'static str {
        KEY
    }

    async fn collect(&self, ctx: &CollectContext<'_>) -> Vec<ProviderEntry> {
        let Some(agy) = agy_path() else {
            return vec![];
        };
        let plan = || Plan::subscription("Antigravity", None);
        let out = run_cli(
            &agy.to_string_lossy(),
            &["-p", "/usage", "--output-format", "json"],
            Duration::from_secs(45),
        )
        .await;
        let result = match out {
            Some(raw) => windows_from(&raw, ctx.now),
            None => Err(FetchError::Auth(
                "Antigravity CLI didn't report usage. Run `agy` and sign in (CLI 1.1.11 or later)"
                    .into(),
            )),
        };
        vec![match result {
            Ok(w) => ok(KEY, plan(), DataMode::LiveCli, ctx.now, w),
            Err(e) => failed(KEY, plan(), DataMode::LiveCli, ctx.now, &e),
        }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Shape captured from `agy` 1.5.5.
    const REPORT: &str = r#"{"conversation_id":"","status":"SUCCESS","response":"Gemini Models\tWeekly Limit Remaining\t86%\t2026-12-08T08:42:48Z\n","usage":{"input_tokens":0},"command":{"name":"usage","data":{"description":"…","groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":0.8634077906608582,"reset_time":"2026-12-08T08:42:48Z"},{"id":"gemini-5h","name":"Five Hour Limit Remaining","window":"5h","remaining_fraction":0.9404529929161072,"reset_time":"2026-12-02T06:00:17Z"}]},{"name":"Claude and GPT models","buckets":[{"id":"3p-weekly","window":"weekly","remaining_fraction":1,"reset_time":"1970-01-01T00:00:00Z"},{"id":"3p-5h","window":"5h","remaining_fraction":1,"reset_time":"1970-01-01T00:00:00Z"}]}]}}}"#;

    #[test]
    fn maps_groups_and_buckets() {
        let now = parse_time("2026-12-02T04:00:00Z").unwrap();
        let w = windows_from(REPORT, now).unwrap();
        assert_eq!(w.len(), 4);
        assert_eq!(w[0].label, "Gemini 5-hour");
        assert_eq!(w[0].window_id, WindowId::Session5h);
        assert!((w[0].used_percent - 5.95).abs() < 0.01);
        assert_eq!(w[1].label, "Claude & GPT 5-hour");
        assert!(w[1].resets_at.is_none(), "epoch reset means untouched");
        assert_eq!(w[2].label, "Gemini weekly");
        assert_eq!(w[2].resets_at.as_deref(), Some("2026-12-08T08:42:48Z"));
        assert!(windows_from("{\"status\":\"ERROR\"}", now).is_err());
        assert!(windows_from("not json", now).is_err());
    }
}
