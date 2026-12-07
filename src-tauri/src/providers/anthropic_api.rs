//! Claude API (Console) month-to-date spend from the Usage and Cost Analytics
//! API (`GET /v1/organizations/analytics/cost`) with an Admin API key.
//! Amounts are decimal strings in cents; data lands 4–24 hours late.

use async_trait::async_trait;
use chrono::{DateTime, Datelike, TimeZone, Utc};
use serde::Deserialize;

use super::{
    failed, ok, send_json, usd, CollectContext, FetchError, Plan, ProviderCollector, ProviderEntry,
};
use crate::catalog::ANTHROPIC_ADMIN_KEY;
use crate::schema::{BillingType, DataMode};

const KEY: &str = "anthropic-api";
const URL: &str = "https://api.anthropic.com/v1/organizations/analytics/cost";

pub struct AnthropicApi;

#[derive(Deserialize)]
struct CostPage {
    #[serde(default)]
    data: Vec<CostRow>,
    has_more: Option<bool>,
    next_page: Option<String>,
    data_refreshed_at: Option<String>,
}

#[derive(Deserialize)]
struct CostRow {
    amount: Option<String>,
}

fn month_start(now: DateTime<Utc>) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(now.year(), now.month(), 1, 0, 0, 0)
        .single()
        .unwrap_or(now)
}

fn sum_cents(rows: &[CostRow]) -> f64 {
    rows.iter()
        .filter_map(|r| r.amount.as_deref()?.parse::<f64>().ok())
        .sum()
}

async fn month_to_date(
    ctx: &CollectContext<'_>,
    key: &str,
) -> Result<(f64, Option<String>), FetchError> {
    let start = super::iso(month_start(ctx.now));
    let mut cents = 0.0;
    let mut refreshed = None;
    let mut page: Option<String> = None;
    for _ in 0..10 {
        let mut q = vec![
            ("starting_at", start.clone()),
            ("limit", "1000".to_string()),
        ];
        if let Some(p) = &page {
            q.push(("page", p.clone()));
        }
        let req = ctx
            .http
            .get(URL)
            .query(&q)
            .header("x-api-key", key)
            .header("anthropic-version", "2026-10-21")
            .header("anthropic-beta", "analytics-usage-cost-2026-08-24");
        let p: CostPage = send_json(req, "Claude API cost").await?;
        cents += sum_cents(&p.data);
        refreshed = refreshed.or(p.data_refreshed_at);
        match (p.has_more, p.next_page) {
            (Some(true), Some(next)) => page = Some(next),
            _ => break,
        }
    }
    Ok((cents / 100.0, refreshed))
}

#[async_trait]
impl ProviderCollector for AnthropicApi {
    fn key(&self) -> &'static str {
        KEY
    }

    async fn collect(&self, ctx: &CollectContext<'_>) -> Vec<ProviderEntry> {
        let Some(key) = ctx.api_key(ANTHROPIC_ADMIN_KEY, &["ANTHROPIC_ADMIN_KEY"]) else {
            return vec![];
        };
        let plan = || Plan::api("Pay as you go", BillingType::ApiPostpaid);
        match month_to_date(ctx, &key).await {
            Ok((spend, refreshed)) => {
                let mut e = ok(KEY, plan(), DataMode::LiveApiKey, ctx.now, vec![])
                    .detail("Spend this month", usd(spend));
                if let Some(r) = refreshed {
                    e = e.detail("Data through", r);
                }
                vec![e]
            }
            Err(e) => vec![failed(KEY, plan(), DataMode::LiveApiKey, ctx.now, &e)],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_cent_strings() {
        let p: CostPage = serde_json::from_str(r#"{"data":[{"amount":"1234.5","list_amount":"1500","model":null},{"amount":"10"}],"has_more":false,"next_page":null,"data_refreshed_at":"2026-12-02T00:00:00Z"}"#).unwrap();
        assert_eq!(sum_cents(&p.data), 1244.5);
        let now = Utc.with_ymd_and_hms(2026, 12, 2, 15, 0, 0).unwrap();
        assert_eq!(super::super::iso(month_start(now)), "2026-12-01T00:00:00Z");
    }
}
