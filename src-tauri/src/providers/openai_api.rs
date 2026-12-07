//! OpenAI API month-to-date spend from the organization Costs API
//! (`GET /v1/organization/costs`) with an Admin key (`sk-admin-…`).

use async_trait::async_trait;
use chrono::{Datelike, TimeZone, Utc};
use serde::Deserialize;

use super::{
    failed, ok, send_json, usd, CollectContext, FetchError, Plan, ProviderCollector, ProviderEntry,
};
use crate::catalog::OPENAI_ADMIN_KEY;
use crate::schema::{BillingType, DataMode};

const KEY: &str = "openai-api";
const URL: &str = "https://api.openai.com/v1/organization/costs";

pub struct OpenAiApi;

#[derive(Deserialize)]
struct Page {
    #[serde(default)]
    data: Vec<Bucket>,
    has_more: Option<bool>,
    next_page: Option<String>,
}

#[derive(Deserialize)]
struct Bucket {
    start_time: i64,
    #[serde(default)]
    results: Vec<CostResult>,
}

#[derive(Deserialize)]
struct CostResult {
    amount: Option<Amount>,
}

#[derive(Deserialize)]
struct Amount {
    value: Option<f64>,
}

fn bucket_total(b: &Bucket) -> f64 {
    b.results
        .iter()
        .filter_map(|r| r.amount.as_ref()?.value)
        .sum()
}

async fn month_to_date(ctx: &CollectContext<'_>, key: &str) -> Result<(f64, f64), FetchError> {
    let now = ctx.now;
    let start = Utc
        .with_ymd_and_hms(now.year(), now.month(), 1, 0, 0, 0)
        .single()
        .unwrap_or(now);
    let today = now
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .map(|d| d.and_utc().timestamp());
    let (mut month, mut day) = (0.0, 0.0);
    let mut page: Option<String> = None;
    for _ in 0..5 {
        let mut q = vec![
            ("start_time", start.timestamp().to_string()),
            ("bucket_width", "1d".to_string()),
            ("limit", "31".to_string()),
        ];
        if let Some(p) = &page {
            q.push(("page", p.clone()));
        }
        let p: Page =
            send_json(ctx.http.get(URL).query(&q).bearer_auth(key), "OpenAI costs").await?;
        for b in &p.data {
            let t = bucket_total(b);
            month += t;
            if Some(b.start_time) == today {
                day += t;
            }
        }
        match (p.has_more, p.next_page) {
            (Some(true), Some(next)) => page = Some(next),
            _ => break,
        }
    }
    Ok((month, day))
}

#[async_trait]
impl ProviderCollector for OpenAiApi {
    fn key(&self) -> &'static str {
        KEY
    }

    async fn collect(&self, ctx: &CollectContext<'_>) -> Vec<ProviderEntry> {
        let Some(key) = ctx.api_key(OPENAI_ADMIN_KEY, &["OPENAI_ADMIN_KEY"]) else {
            return vec![];
        };
        let plan = || Plan::api("Pay as you go", BillingType::ApiPostpaid);
        match month_to_date(ctx, &key).await {
            Ok((month, today)) => vec![ok(KEY, plan(), DataMode::LiveApiKey, ctx.now, vec![])
                .detail("Spend this month", usd(month))
                .detail("Today", usd(today))],
            Err(e) => vec![failed(KEY, plan(), DataMode::LiveApiKey, ctx.now, &e)],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_cost_buckets() {
        let p: Page = serde_json::from_str(r#"{"object":"page","data":[{"object":"bucket","start_time":1764547200,"end_time":1764633600,"results":[{"object":"organization.costs.result","amount":{"value":0.06,"currency":"usd"},"line_item":null,"project_id":null},{"amount":{"value":1.94,"currency":"usd"}}]}],"has_more":false,"next_page":null}"#).unwrap();
        assert!((bucket_total(&p.data[0]) - 2.0).abs() < 1e-9);
    }
}
