//! Zed plan and edit-prediction quota. Sources: the zed.dev browser session
//! (billing + token spend, after opt-in or a pasted cookie), else the editor's
//! own GitHub sign-in stored in the macOS Keychain (`cloud.zed.dev/client/users/me`).

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::Value;

use super::{
    failed, ok, parse_time, send_json, usd, CollectContext, FetchError, Plan, ProviderCollector,
    ProviderEntry, WindowSpec,
};
use crate::schema::{DataMode, QuotaWindow, WindowId, WindowUnit};

const KEY: &str = "zed";
const WEB_URL: &str = "https://cloud.zed.dev/frontend/billing/usage";
const EDITOR_URL: &str = "https://cloud.zed.dev/client/users/me";

pub struct Zed;

#[derive(Deserialize)]
struct WebUsage {
    plan: Option<String>,
    current_usage: Option<WebCurrent>,
}

#[derive(Deserialize)]
struct WebCurrent {
    edit_predictions: Option<Predictions>,
    token_spend: Option<TokenSpend>,
}

#[derive(Deserialize)]
struct TokenSpend {
    spend_in_cents: Option<f64>,
    limit_in_cents: Option<f64>,
}

#[derive(Deserialize)]
struct Predictions {
    used: Option<f64>,
    limit: Option<Value>,
}

#[derive(Deserialize)]
struct EditorMe {
    plan: Option<EditorPlan>,
}

#[derive(Deserialize)]
struct EditorPlan {
    plan_v3: Option<String>,
    usage: Option<EditorUsage>,
    subscription_period: Option<Period>,
    has_overdue_invoices: Option<bool>,
}

#[derive(Deserialize)]
struct EditorUsage {
    edit_predictions: Option<Predictions>,
}

#[derive(Deserialize)]
struct Period {
    ended_at: Option<String>,
}

fn plan_label(raw: &str) -> String {
    let words: Vec<String> = raw
        .trim_start_matches("zed_")
        .split('_')
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().collect::<String>() + &c.as_str().to_lowercase())
                .unwrap_or_default()
        })
        .collect();
    format!("Zed {}", words.join(" "))
}

/// Edit-prediction window; `None` limit or "unlimited" means no cap.
fn predictions_window(
    p: &Predictions,
    resets: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<QuotaWindow> {
    let used = p.used?;
    let limit = match p.limit.as_ref()? {
        Value::Number(n) => n.as_f64()?,
        Value::Object(o) => o.get("limited")?.as_f64()?,
        _ => return None, // "unlimited" or null
    };
    (limit > 0.0).then(|| {
        WindowSpec::amount(
            WindowId::Monthly,
            "Edit predictions",
            None,
            used.min(limit),
            limit,
            WindowUnit::Requests,
            resets,
        )
        .build(now)
    })
}

#[cfg(target_os = "macos")]
async fn editor_credentials() -> Option<(String, String)> {
    use std::time::Duration;
    let attrs = super::run_cli(
        "/usr/bin/security",
        &["find-internet-password", "-s", "zed.dev"],
        Duration::from_secs(10),
    )
    .await?;
    let acct = attrs.lines().find_map(|l| {
        let l = l.trim();
        let rest = l.strip_prefix("\"acct\"<blob>=\"")?;
        Some(rest.trim_end_matches('"').to_string())
    })?;
    let token = super::run_cli(
        "/usr/bin/security",
        &["find-internet-password", "-s", "zed.dev", "-w"],
        Duration::from_secs(10),
    )
    .await?;
    Some((acct, token.trim().to_string()))
}

#[cfg(not(target_os = "macos"))]
async fn editor_credentials() -> Option<(String, String)> {
    None
}

async fn from_web(ctx: &CollectContext<'_>, cookie: &str) -> Result<ProviderEntry, FetchError> {
    let u: WebUsage = send_json(
        ctx.http
            .get(WEB_URL)
            .header("Cookie", cookie)
            .header("Accept", "application/json"),
        "Zed billing",
    )
    .await?;
    let plan = Plan::subscription(&plan_label(u.plan.as_deref().unwrap_or("zed")), None);
    let cur = u.current_usage;
    let windows = cur
        .as_ref()
        .and_then(|c| c.edit_predictions.as_ref())
        .and_then(|p| predictions_window(p, None, ctx.now))
        .into_iter()
        .collect();
    let mut e = ok(KEY, plan, DataMode::LiveCookie, ctx.now, windows);
    if let Some(s) = cur.and_then(|c| c.token_spend) {
        if let Some(spent) = s.spend_in_cents {
            e = e.detail("Token spend", usd(spent / 100.0));
        }
        if let Some(limit) = s.limit_in_cents {
            e = e.detail("Spend limit", usd(limit / 100.0));
        }
    }
    Ok(e)
}

async fn from_editor(
    ctx: &CollectContext<'_>,
    user: &str,
    token: &str,
) -> Result<ProviderEntry, FetchError> {
    let me: EditorMe = send_json(
        ctx.http
            .get(EDITOR_URL)
            .header("Authorization", format!("{user} {token}"))
            .header("Accept", "application/json"),
        "Zed account",
    )
    .await?;
    let p = me
        .plan
        .ok_or_else(|| FetchError::Other("Zed account response had no plan".into()))?;
    let resets = p
        .subscription_period
        .as_ref()
        .and_then(|s| s.ended_at.as_deref())
        .and_then(parse_time);
    let windows = p
        .usage
        .as_ref()
        .and_then(|u| u.edit_predictions.as_ref())
        .and_then(|e| predictions_window(e, resets, ctx.now))
        .into_iter()
        .collect();
    let plan = Plan::subscription(&plan_label(p.plan_v3.as_deref().unwrap_or("zed")), None);
    let mut e = ok(KEY, plan, DataMode::LiveOauth, ctx.now, windows);
    if p.has_overdue_invoices == Some(true) {
        e = e.detail("Billing", "Overdue invoices");
    }
    Ok(e)
}

#[async_trait]
impl ProviderCollector for Zed {
    fn key(&self) -> &'static str {
        KEY
    }

    async fn collect(&self, ctx: &CollectContext<'_>) -> Vec<ProviderEntry> {
        if let Some(cookie) = ctx.cookie_header(KEY, &["zed.dev"]).await {
            return vec![match from_web(ctx, &cookie).await {
                Ok(e) => e,
                Err(e) => failed(
                    KEY,
                    Plan::subscription("Zed", None),
                    DataMode::LiveCookie,
                    ctx.now,
                    &e,
                ),
            }];
        }
        // Only probe the Keychain when Zed is installed: the lookup can prompt.
        let installed = dirs::config_dir().is_some_and(|d| d.join("Zed").is_dir())
            || super::home().join(".config").join("zed").is_dir();
        if !installed {
            return vec![];
        }
        let Some((user, token)) = editor_credentials().await else {
            return vec![];
        };
        vec![match from_editor(ctx, &user, &token).await {
            Ok(e) => e,
            Err(e) => failed(
                KEY,
                Plan::subscription("Zed", None),
                DataMode::LiveOauth,
                ctx.now,
                &e,
            ),
        }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_editor_and_web_payloads() {
        let now = Utc::now();
        let me: EditorMe = serde_json::from_str(r#"{"user":{"id":1,"github_login":"x","name":null},"plan":{"plan_v3":"zed_pro","usage":{"edit_predictions":{"used":120,"limit":{"limited":2000}}},"subscription_period":{"started_at":"2026-11-15T00:00:00Z","ended_at":"2026-12-15T00:00:00Z"},"has_overdue_invoices":false}}"#).unwrap();
        let p = me.plan.unwrap();
        assert_eq!(plan_label(p.plan_v3.as_deref().unwrap()), "Zed Pro");
        let w = predictions_window(
            p.usage.unwrap().edit_predictions.as_ref().unwrap(),
            None,
            now,
        )
        .unwrap();
        assert_eq!(w.used_percent, 6.0);

        let web: WebUsage = serde_json::from_str(r#"{"plan":"pro","current_usage":{"edit_predictions":{"used":5,"limit":"unlimited"},"token_spend":{"spend_in_cents":1234,"limit_in_cents":null}}}"#).unwrap();
        assert_eq!(plan_label(web.plan.as_deref().unwrap()), "Zed Pro");
        let cur = web.current_usage.unwrap();
        assert!(predictions_window(cur.edit_predictions.as_ref().unwrap(), None, now).is_none());
        assert_eq!(cur.token_spend.unwrap().spend_in_cents, Some(1234.0));
    }
}
