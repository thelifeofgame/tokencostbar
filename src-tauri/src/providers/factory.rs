//! Factory (Droid) token-rate limits. Auth: a Factory API key (`fk-…`), or
//! the app.factory.ai session cookies (pasted or opted-in browser import).

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;

use super::{
    failed, ok, send_json, CollectContext, FetchError, Plan, ProviderCollector, ProviderEntry,
    WindowSpec,
};
use crate::catalog::FACTORY_KEY;
use crate::schema::{DataMode, QuotaWindow, WindowId};

const KEY: &str = "factory";
const API: &str = "https://api.factory.ai";
const APP: &str = "https://app.factory.ai";

pub struct Factory;

#[derive(Deserialize)]
struct Me {
    organization: Option<Org>,
}

#[derive(Deserialize)]
struct Org {
    subscription: Option<Subscription>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Subscription {
    factory_tier: Option<String>,
    orb_subscription: Option<OrbSubscription>,
}

#[derive(Deserialize)]
struct OrbSubscription {
    plan: Option<OrbPlan>,
}

#[derive(Deserialize)]
struct OrbPlan {
    name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Limits {
    limits: Option<LimitSet>,
    extra_usage_balance_cents: Option<f64>,
}

#[derive(Deserialize)]
struct LimitSet {
    standard: Option<Windows>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Windows {
    five_hour: Option<Lim>,
    weekly: Option<Lim>,
    monthly: Option<Lim>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Lim {
    used_percent: Option<f64>,
    seconds_remaining: Option<i64>,
}

fn windows_from(l: &Limits, now: DateTime<Utc>) -> Vec<QuotaWindow> {
    let Some(w) = l.limits.as_ref().and_then(|s| s.standard.as_ref()) else {
        return vec![];
    };
    [
        (&w.five_hour, WindowId::Session5h, "5-hour", 18_000u64),
        (&w.weekly, WindowId::Weekly, "Weekly", 604_800),
        (&w.monthly, WindowId::Monthly, "Monthly", 30 * 86_400),
    ]
    .into_iter()
    .filter_map(|(lim, id, label, secs)| {
        let lim = lim.as_ref()?;
        let resets = lim.seconds_remaining.map(|s| now + Duration::seconds(s));
        Some(WindowSpec::percent(id, label, Some(secs), lim.used_percent?, resets).build(now))
    })
    .collect()
}

enum Auth {
    Key(String),
    Cookie(String),
}

impl Auth {
    fn apply(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let req = req
            .header("Accept", "application/json")
            .header("Origin", APP)
            .header("Referer", format!("{APP}/"))
            .header("x-factory-client", "web-app");
        match self {
            Auth::Key(k) => req.bearer_auth(k),
            Auth::Cookie(c) => req.header("Cookie", c),
        }
    }
}

async fn fetch(
    ctx: &CollectContext<'_>,
    auth: &Auth,
) -> Result<(Option<String>, Limits), FetchError> {
    let limits: Limits = send_json(
        auth.apply(ctx.http.get(format!("{API}/api/billing/limits"))),
        "Factory limits",
    )
    .await?;
    let me: Option<Me> = send_json(
        auth.apply(ctx.http.get(format!("{API}/api/app/auth/me"))),
        "Factory account",
    )
    .await
    .ok();
    let plan = me
        .and_then(|m| m.organization)
        .and_then(|o| o.subscription)
        .and_then(|s| {
            s.orb_subscription
                .and_then(|o| o.plan)
                .and_then(|p| p.name)
                .or(s.factory_tier)
        });
    Ok((plan, limits))
}

#[async_trait]
impl ProviderCollector for Factory {
    fn key(&self) -> &'static str {
        KEY
    }

    async fn collect(&self, ctx: &CollectContext<'_>) -> Vec<ProviderEntry> {
        let (auth, mode) = if let Some(k) = ctx.api_key(FACTORY_KEY, &["FACTORY_API_KEY"]) {
            (Auth::Key(k), DataMode::LiveApiKey)
        } else if let Some(c) = ctx
            .cookie_header(KEY, &["factory.ai", "app.factory.ai"])
            .await
        {
            (Auth::Cookie(c), DataMode::LiveCookie)
        } else {
            return vec![];
        };
        match fetch(ctx, &auth).await {
            Ok((plan, limits)) => {
                let name = plan
                    .map(|p| format!("Factory {p}"))
                    .unwrap_or_else(|| "Factory".into());
                let mut e = ok(
                    KEY,
                    Plan::subscription(&name, None),
                    mode,
                    ctx.now,
                    windows_from(&limits, ctx.now),
                );
                if let Some(c) = limits.extra_usage_balance_cents.filter(|c| *c > 0.0) {
                    e = e.detail("Extra usage balance", super::usd(c / 100.0));
                }
                vec![e]
            }
            Err(e) => vec![failed(
                KEY,
                Plan::subscription("Factory", None),
                mode,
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
    fn parses_billing_limits() {
        let raw = r#"{"usesTokenRateLimitsBilling":true,"limits":{"standard":{"fiveHour":{"usedPercent":12,"secondsRemaining":3600},"weekly":{"usedPercent":34,"secondsRemaining":86400},"monthly":{"usedPercent":56,"secondsRemaining":604800}}},"extraUsageBalanceCents":0,"extraUsageAllowed":false}"#;
        let l: Limits = serde_json::from_str(raw).unwrap();
        let now = Utc::now();
        let w = windows_from(&l, now);
        assert_eq!(w.len(), 3);
        assert_eq!(w[0].window_id, WindowId::Session5h);
        assert_eq!(w[2].used_percent, 56.0);
        let me: Me = serde_json::from_str(r#"{"organization":{"id":"org_1","subscription":{"factoryTier":"team","orbSubscription":{"plan":{"name":"Team"},"status":"active"}}}}"#).unwrap();
        assert_eq!(
            me.organization
                .unwrap()
                .subscription
                .unwrap()
                .orb_subscription
                .unwrap()
                .plan
                .unwrap()
                .name
                .as_deref(),
            Some("Team")
        );
    }
}
