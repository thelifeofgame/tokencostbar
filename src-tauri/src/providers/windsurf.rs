//! Windsurf plan usage from the cache the Windsurf app keeps in its
//! `state.vscdb` (`windsurf.settings.cachedPlanInfo`). The cache only moves
//! while Windsurf runs, so the entry carries its own freshness note.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::Deserialize;

use super::{
    failed, from_epoch, needs_auth, ok, vscdb_value, CollectContext, FetchError, Plan,
    ProviderCollector, ProviderEntry, WindowSpec,
};
use crate::schema::{DataMode, QuotaWindow, WindowId, WindowUnit};

const KEY: &str = "windsurf";

pub struct Windsurf;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlanInfo {
    plan_name: Option<String>,
    end_timestamp: Option<i64>,
    usage: Option<Usage>,
    quota_usage: Option<QuotaUsage>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Usage {
    messages: Option<f64>,
    used_messages: Option<f64>,
    remaining_messages: Option<f64>,
    flow_actions: Option<f64>,
    used_flow_actions: Option<f64>,
    remaining_flow_actions: Option<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct QuotaUsage {
    daily_remaining_percent: Option<f64>,
    weekly_remaining_percent: Option<f64>,
    daily_reset_at_unix: Option<i64>,
    weekly_reset_at_unix: Option<i64>,
}

fn price(plan: &str) -> Option<f64> {
    match plan.to_ascii_lowercase().as_str() {
        "pro" => Some(15.0),
        "teams" => Some(30.0),
        "free" => Some(0.0),
        _ => None,
    }
}

fn amount_window(
    label: &str,
    used: Option<f64>,
    remaining: Option<f64>,
    total: Option<f64>,
    resets: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<QuotaWindow> {
    let total = total.filter(|t| *t > 0.0)?;
    let used = used.or_else(|| remaining.map(|r| total - r))?;
    Some(
        WindowSpec::amount(
            WindowId::Monthly,
            label,
            None,
            used,
            total,
            WindowUnit::Requests,
            resets,
        )
        .build(now),
    )
}

fn windows_from(raw: &str, now: DateTime<Utc>) -> Result<(String, Vec<QuotaWindow>), FetchError> {
    let info: PlanInfo = serde_json::from_str(raw)
        .map_err(|_| FetchError::Other("Windsurf plan cache format changed".into()))?;
    let plan = info.plan_name.clone().unwrap_or_else(|| "Windsurf".into());
    let cycle_end = info.end_timestamp.and_then(|ms| from_epoch(ms / 1000));
    let mut windows = Vec::new();
    if let Some(q) = &info.quota_usage {
        if let Some(d) = q.daily_remaining_percent {
            let resets = q.daily_reset_at_unix.and_then(from_epoch);
            windows.push(
                WindowSpec::percent(WindowId::Daily, "Daily", Some(86_400), 100.0 - d, resets)
                    .build(now),
            );
        }
        if let Some(w) = q.weekly_remaining_percent {
            let resets = q.weekly_reset_at_unix.and_then(from_epoch);
            windows.push(
                WindowSpec::percent(WindowId::Weekly, "Weekly", Some(604_800), 100.0 - w, resets)
                    .build(now),
            );
        }
    }
    if windows.is_empty() {
        if let Some(u) = &info.usage {
            windows.extend(amount_window(
                "Prompt credits",
                u.used_messages,
                u.remaining_messages,
                u.messages,
                cycle_end,
                now,
            ));
            windows.extend(amount_window(
                "Flow action credits",
                u.used_flow_actions,
                u.remaining_flow_actions,
                u.flow_actions,
                cycle_end,
                now,
            ));
        }
    }
    Ok((plan, windows))
}

fn db_path() -> Option<std::path::PathBuf> {
    Some(
        dirs::config_dir()?
            .join("Windsurf")
            .join("User")
            .join("globalStorage")
            .join("state.vscdb"),
    )
}

#[async_trait]
impl ProviderCollector for Windsurf {
    fn key(&self) -> &'static str {
        KEY
    }

    async fn collect(&self, ctx: &CollectContext<'_>) -> Vec<ProviderEntry> {
        let Some(path) = db_path().filter(|p| p.is_file()) else {
            return vec![];
        };
        let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        let Some(raw) = vscdb_value(path, "windsurf.settings.cachedPlanInfo").await else {
            return vec![needs_auth(
                KEY,
                Plan::subscription("Windsurf", None),
                ctx.now,
                "Open Windsurf and sign in so it caches your plan usage",
            )];
        };
        match windows_from(&raw, ctx.now) {
            Ok((plan_name, windows)) => {
                let p = price(&plan_name);
                let mut e = ok(
                    KEY,
                    Plan::subscription(&format!("Windsurf {plan_name}"), p),
                    DataMode::LiveCookie,
                    ctx.now,
                    windows,
                );
                if let Some(m) = mtime {
                    let at: DateTime<Utc> = m.into();
                    // The cache reflects the last time Windsurf itself refreshed it.
                    e.snap.updated_at = super::iso(at);
                }
                vec![e]
            }
            Err(e) => vec![failed(
                KEY,
                Plan::subscription("Windsurf", None),
                DataMode::LiveCookie,
                ctx.now,
                &e,
            )],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_quota_percentages() {
        let now = Utc::now();
        let raw = r#"{"planName":"Pro","endTimestamp":1767225600000,"quotaUsage":{"dailyRemainingPercent":80,"weeklyRemainingPercent":35.5,"dailyResetAtUnix":1765000000,"weeklyResetAtUnix":1765500000},"usage":{"messages":500,"usedMessages":10}}"#;
        let (plan, w) = windows_from(raw, now).unwrap();
        assert_eq!(plan, "Pro");
        assert_eq!(w.len(), 2);
        assert_eq!(w[0].used_percent, 20.0);
        assert_eq!(w[1].used_percent, 64.5);
        assert_eq!(price(&plan), Some(15.0));
    }

    #[test]
    fn falls_back_to_credit_counters() {
        let now = Utc::now();
        let raw = r#"{"planName":"Free","usage":{"messages":25,"remainingMessages":20,"flowActions":100,"usedFlowActions":40}}"#;
        let (_, w) = windows_from(raw, now).unwrap();
        assert_eq!(w.len(), 2);
        assert_eq!(w[0].used_value, Some(5.0));
        assert_eq!(w[1].used_percent, 40.0);
        assert!(windows_from("[]", now).is_err());
    }
}
