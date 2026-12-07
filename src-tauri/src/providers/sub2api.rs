//! Sub2API gateways: `GET {base}/v1/usage` with the gateway API key. These
//! keys have a prepaid balance rather than a quota limit, so the entry shows
//! the balance, today's spend and the gateway's own daily/model ledger.

use chrono::{DateTime, Duration, Local, Utc};
use serde::Deserialize;

use super::{
    failed, ok, send_json, usd, CollectContext, DailySpend, FetchError, GenericSpec, ModelSpend,
    Plan, ProviderEntry,
};
use crate::schema::{BillingType, DataMode, ProviderStatus};

const DAYS: i64 = 7;

#[derive(Deserialize, Default)]
#[serde(default)]
struct Usage {
    balance: Option<f64>,
    remaining: Option<f64>,
    plan_name: Option<String>,
    is_valid: Option<bool>,
    usage: Option<Block>,
    daily_usage: Option<Vec<Day>>,
    model_stats: Option<Vec<Model>>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Block {
    today: Option<Tally>,
    total: Option<Tally>,
    rpm: Option<f64>,
    tpm: Option<f64>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Tally {
    requests: Option<u64>,
    total_tokens: Option<u64>,
    actual_cost: Option<f64>,
}

#[derive(Deserialize)]
struct Day {
    date: String,
    requests: Option<u64>,
    actual_cost: Option<f64>,
}

#[derive(Deserialize)]
struct Model {
    model: String,
    requests: Option<u64>,
    actual_cost: Option<f64>,
}

/// IANA name of the local time zone (the gateway buckets days by it).
fn local_tz_name() -> Option<String> {
    if let Ok(tz) = std::env::var("TZ") {
        if !tz.is_empty() {
            return Some(tz);
        }
    }
    let target = std::fs::read_link("/etc/localtime").ok()?;
    let s = target.to_string_lossy();
    s.split_once("zoneinfo/").map(|(_, name)| name.to_string())
}

fn tokens(n: u64) -> String {
    match n {
        n if n >= 1_000_000_000 => format!("{:.1}B", n as f64 / 1e9),
        n if n >= 1_000_000 => format!("{:.1}M", n as f64 / 1e6),
        n if n >= 1_000 => format!("{:.1}K", n as f64 / 1e3),
        n => n.to_string(),
    }
}

fn entry(spec: &GenericSpec, u: Usage, now: DateTime<Utc>) -> ProviderEntry {
    let plan = Plan::api(
        u.plan_name
            .as_deref()
            .filter(|p| !p.is_empty())
            .unwrap_or(&spec.name),
        BillingType::ApiPrepaid,
    );
    let key = spec.key();
    if u.is_valid == Some(false) {
        let mut e = failed(
            &key,
            plan,
            DataMode::LiveApiKey,
            now,
            &FetchError::Auth("This gateway key is disabled or expired".into()),
        );
        e.snap.status = ProviderStatus::AuthRequired;
        return e;
    }
    let balance = u.balance.or(u.remaining);
    let block = u.usage.unwrap_or_default();
    let today = block.today.unwrap_or_default();
    let daily: Vec<DailySpend> = u
        .daily_usage
        .unwrap_or_default()
        .into_iter()
        .map(|d| DailySpend {
            date: d.date,
            cost_usd: d.actual_cost.unwrap_or(0.0),
            requests: d.requests.unwrap_or(0),
        })
        .collect();
    let week: f64 = daily.iter().map(|d| d.cost_usd).sum();
    let mut models: Vec<ModelSpend> = u
        .model_stats
        .unwrap_or_default()
        .into_iter()
        .map(|m| ModelSpend {
            model: m.model,
            cost_usd: m.actual_cost.unwrap_or(0.0),
            requests: m.requests.unwrap_or(0),
        })
        .collect();
    models.sort_by(|a, b| b.cost_usd.total_cmp(&a.cost_usd));
    models.truncate(5);

    let mut e = ok(&key, plan, DataMode::LiveApiKey, now, vec![]);
    if let Some(b) = balance {
        e = e.detail("Balance", usd(b));
    }
    e = e.detail(
        "Today",
        format!(
            "{} · {} req · {} tok",
            usd(today.actual_cost.unwrap_or(0.0)),
            today.requests.unwrap_or(0),
            tokens(today.total_tokens.unwrap_or(0))
        ),
    );
    if !daily.is_empty() {
        e = e.detail("Last 7 days", usd(week));
        let avg = week / DAYS as f64;
        if let (Some(b), true) = (balance, avg > 0.0) {
            e = e.detail(
                "Days left at this pace",
                format!("{:.0}", (b / avg).floor()),
            );
        }
    }
    if let Some(total) = block.total.and_then(|t| t.actual_cost) {
        e = e.detail("All time", usd(total));
    }
    if let (Some(rpm), Some(tpm)) = (block.rpm, block.tpm) {
        e = e.detail("Rate", format!("{rpm:.0} RPM · {} TPM", tokens(tpm as u64)));
    }
    e.balance_usd = balance;
    e.daily_spend = daily;
    e.top_models = models;
    e
}

pub async fn fetch(
    ctx: &CollectContext<'_>,
    spec: &GenericSpec,
    key: &str,
) -> Result<ProviderEntry, FetchError> {
    let base = spec.url.trim_end_matches('/');
    let today = Local::now().date_naive();
    let start = today - Duration::days(DAYS - 1);
    let mut q = vec![
        ("days", DAYS.to_string()),
        ("start_date", start.format("%Y-%m-%d").to_string()),
        ("end_date", today.format("%Y-%m-%d").to_string()),
    ];
    if let Some(tz) = local_tz_name() {
        q.push(("timezone", tz));
    }
    let req = ctx
        .http
        .get(format!("{base}/v1/usage"))
        .query(&q)
        .bearer_auth(key)
        .header("Accept", "application/json");
    let u: Usage = send_json(req, &spec.name).await?;
    Ok(entry(spec, u, ctx.now))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_balance_today_and_ledger() {
        let raw = r#"{"balance":128.4,"plan_name":"Pro","is_valid":true,"usage":{"today":{"requests":42,"input_tokens":1,"total_tokens":1250000,"actual_cost":3.2},"total":{"actual_cost":512.75},"rpm":12,"tpm":45000},"daily_usage":[{"date":"2026-12-01","requests":10,"total_tokens":5,"actual_cost":7.0},{"date":"2026-12-02","requests":42,"actual_cost":3.2}],"model_stats":[{"model":"claude-sonnet-5","requests":30,"actual_cost":2.0},{"model":"gpt-6","requests":12,"actual_cost":5.5}]}"#;
        let spec = GenericSpec {
            id: "sub2api".into(),
            name: "Sub2API".into(),
            kind: "sub2api".into(),
            url: "https://g.example".into(),
            ..Default::default()
        };
        let e = entry(&spec, serde_json::from_str(raw).unwrap(), Utc::now());
        assert_eq!(e.key, "custom:sub2api");
        assert_eq!(e.balance_usd, Some(128.4));
        assert!(e.snap.windows.is_empty(), "no limit, no quota window");
        assert_eq!(e.snap.plan_name, "Pro");
        let d = |l: &str| {
            e.details
                .iter()
                .find(|d| d.label == l)
                .map(|d| d.value.clone())
        };
        assert_eq!(d("Balance").as_deref(), Some("$128.40"));
        assert_eq!(d("Today").as_deref(), Some("$3.20 · 42 req · 1.2M tok"));
        assert_eq!(d("Last 7 days").as_deref(), Some("$10.20"));
        assert_eq!(d("Days left at this pace").as_deref(), Some("88"));
        assert_eq!(e.daily_spend.len(), 2);
        assert_eq!(e.top_models[0].model, "gpt-6");

        let off = entry(
            &spec,
            serde_json::from_str(r#"{"is_valid":false}"#).unwrap(),
            Utc::now(),
        );
        assert_eq!(off.snap.status, ProviderStatus::AuthRequired);
        let remaining = entry(
            &spec,
            serde_json::from_str(r#"{"remaining":5}"#).unwrap(),
            Utc::now(),
        );
        assert_eq!(remaining.balance_usd, Some(5.0));
    }
}
