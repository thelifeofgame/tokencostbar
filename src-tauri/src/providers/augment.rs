//! Augment Code credits from app.augmentcode.com, authenticated by the web
//! session cookies (pasted, or imported from a browser after opt-in).

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::Deserialize;

use super::{
    failed, ok, parse_time, send_json, CollectContext, FetchError, Plan, ProviderCollector,
    ProviderEntry, WindowSpec,
};
use crate::schema::{DataMode, QuotaWindow, WindowId, WindowUnit};

const KEY: &str = "augment";
const BASE: &str = "https://app.augmentcode.com";

pub struct Augment;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Credits {
    usage_units_remaining: Option<f64>,
    usage_units_consumed_this_billing_cycle: Option<f64>,
    usage_units_available: Option<f64>,
}

impl Credits {
    fn limit(&self) -> Option<f64> {
        self.usage_units_available.filter(|a| *a > 0.0).or_else(|| {
            Some(self.usage_units_remaining? + self.usage_units_consumed_this_billing_cycle?)
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Subscription {
    plan_name: Option<String>,
    billing_period_end: Option<String>,
}

fn window(c: &Credits, s: Option<&Subscription>, now: DateTime<Utc>) -> Option<QuotaWindow> {
    let limit = c.limit().filter(|l| *l > 0.0)?;
    let used = c
        .usage_units_consumed_this_billing_cycle
        .or_else(|| c.usage_units_remaining.map(|r| limit - r))?;
    let resets = s
        .and_then(|s| s.billing_period_end.as_deref())
        .and_then(parse_time);
    Some(
        WindowSpec::amount(
            WindowId::Monthly,
            "Monthly credits",
            Some(30 * 86_400),
            used,
            limit,
            WindowUnit::Credits,
            resets,
        )
        .build(now),
    )
}

async fn fetch(
    ctx: &CollectContext<'_>,
    cookie: &str,
) -> Result<(Credits, Option<Subscription>), FetchError> {
    let get = |path: &str| {
        ctx.http
            .get(format!("{BASE}{path}"))
            .header("Accept", "application/json")
            .header("Cookie", cookie)
    };
    let credits: Credits = send_json(get("/api/credits"), "Augment credits").await?;
    let sub: Option<Subscription> = send_json(get("/api/subscription"), "Augment subscription")
        .await
        .ok();
    Ok((credits, sub))
}

#[async_trait]
impl ProviderCollector for Augment {
    fn key(&self) -> &'static str {
        KEY
    }

    async fn collect(&self, ctx: &CollectContext<'_>) -> Vec<ProviderEntry> {
        let Some(cookie) = ctx
            .cookie_header(KEY, &["augmentcode.com", "app.augmentcode.com"])
            .await
        else {
            return vec![];
        };
        match fetch(ctx, &cookie).await {
            Ok((c, s)) => {
                let name = s
                    .as_ref()
                    .and_then(|s| s.plan_name.clone())
                    .map(|p| format!("Augment {p}"))
                    .unwrap_or_else(|| "Augment".into());
                let windows = window(&c, s.as_ref(), ctx.now).into_iter().collect();
                let mut e = ok(
                    KEY,
                    Plan::subscription(&name, None),
                    DataMode::LiveCookie,
                    ctx.now,
                    windows,
                );
                if let Some(r) = c.usage_units_remaining {
                    e = e.detail("Credits left", format!("{r:.0}"));
                }
                vec![e]
            }
            Err(e) => vec![failed(
                KEY,
                Plan::subscription("Augment", None),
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
    fn credit_limit_falls_back_to_remaining_plus_consumed() {
        let c: Credits = serde_json::from_str(r#"{"usageUnitsRemaining":15,"usageUnitsConsumedThisBillingCycle":10,"usageUnitsAvailable":0,"usageBalanceStatus":"active"}"#).unwrap();
        assert_eq!(c.limit(), Some(25.0));
        let s: Subscription = serde_json::from_str(
            r#"{"planName":"Developer","billingPeriodEnd":"2026-12-20T00:00:00Z"}"#,
        )
        .unwrap();
        let w = window(&c, Some(&s), Utc::now()).unwrap();
        assert_eq!(w.used_percent, 40.0);
        assert_eq!(w.resets_at.as_deref(), Some("2026-12-20T00:00:00Z"));
        let full: Credits = serde_json::from_str(r#"{"usageUnitsRemaining":15,"usageUnitsConsumedThisBillingCycle":10,"usageUnitsAvailable":100}"#).unwrap();
        assert_eq!(full.limit(), Some(100.0));
    }
}
