//! ChatGPT Plus/Pro/Business via the Codex CLI login (`~/.codex/auth.json`).
//! Falls back to the latest `rate_limits` seen in local Codex session logs.
//!
//! OpenAI also hands out banked "usage limit resets": credits that clear the
//! rate-limit windows when the user chooses to spend one (Codex CLI: `/usage`
//! → Redeem reset). TokenBar shows them and can spend one on request.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::Deserialize;

use super::{
    failed, from_epoch, ok, read_json_file, send_json, CollectContext, FetchError, Plan,
    ProviderCollector, ProviderEntry, ResetCredits, ResetOutcome, WindowSpec,
};
use crate::schema::{BillingType, DataMode, ProviderStatus, QuotaWindow, WindowId};
use crate::usage::CodexRateLimitSample;

const KEY: &str = "openai";
const USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";
const RESETS_URL: &str = "https://chatgpt.com/backend-api/wham/rate-limit-reset-credits";

pub struct Codex;

#[derive(Deserialize)]
struct AuthFile {
    tokens: Option<Tokens>,
}

#[derive(Deserialize)]
struct Tokens {
    access_token: Option<String>,
    account_id: Option<String>,
}

#[derive(Deserialize)]
struct UsageResp {
    plan_type: Option<String>,
    rate_limit: Option<RateLimit>,
    credits: Option<Credits>,
    rate_limit_reset_credits: Option<ResetSummary>,
}

#[derive(Deserialize)]
struct ResetSummary {
    available_count: Option<i64>,
}

#[derive(Deserialize)]
struct ResetList {
    #[serde(default)]
    credits: Vec<ResetCredit>,
}

#[derive(Deserialize)]
struct ResetCredit {
    id: String,
    status: String,
    expires_at: Option<String>,
}

/// Spendable credits, the soonest to expire first (those that never expire last).
fn spendable(list: ResetList, now: DateTime<Utc>) -> Vec<(ResetCredit, Option<DateTime<Utc>>)> {
    let mut v: Vec<_> = list
        .credits
        .into_iter()
        .filter(|c| c.status == "available")
        .map(|c| {
            let exp = c.expires_at.as_deref().and_then(super::parse_time);
            (c, exp)
        })
        .filter(|(_, exp)| exp.map_or(true, |e| e > now))
        .collect();
    v.sort_by_key(|(_, exp)| exp.map_or(i64::MAX, |e| e.timestamp()));
    v
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum RedeemCode {
    Reset,
    NothingToReset,
    NoCredit,
    AlreadyRedeemed,
}

impl From<RedeemCode> for ResetOutcome {
    fn from(c: RedeemCode) -> Self {
        match c {
            RedeemCode::Reset => ResetOutcome::Reset,
            RedeemCode::NothingToReset => ResetOutcome::NotNeeded,
            RedeemCode::NoCredit => ResetOutcome::NoneLeft,
            RedeemCode::AlreadyRedeemed => ResetOutcome::AlreadyUsed,
        }
    }
}

#[derive(Deserialize)]
struct ConsumeResp {
    code: RedeemCode,
    #[serde(default)]
    windows_reset: i64,
}

struct Login {
    token: String,
    account_id: Option<String>,
}

impl Login {
    fn read(dir: &Path) -> Option<Login> {
        let t = read_json_file::<AuthFile>(&dir.join("auth.json"))?.tokens?;
        Some(Login {
            token: t.access_token.filter(|t| !t.is_empty())?,
            account_id: t.account_id,
        })
    }

    fn sign(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let req = req.bearer_auth(&self.token);
        match &self.account_id {
            Some(a) => req.header("ChatGPT-Account-Id", a),
            None => req,
        }
    }
}

async fn list_resets(http: &reqwest::Client, login: &Login) -> Result<ResetList, FetchError> {
    let req = login
        .sign(http.get(RESETS_URL))
        .timeout(Duration::from_secs(5));
    send_json(req, "Codex usage resets").await
}

/// Spends one banked reset for the Codex login in `dir`, the soonest to
/// expire first. A fresh request id per call; the server makes it count once.
pub async fn redeem_reset(
    http: &reqwest::Client,
    dir: &Path,
    now: DateTime<Utc>,
) -> Result<ResetOutcome, String> {
    let login = Login::read(dir).ok_or("Codex isn't signed in; run `codex login`")?;
    let list = list_resets(http, &login).await.map_err(|e| e.message())?;
    let Some((credit, _)) = spendable(list, now).into_iter().next() else {
        return Ok(ResetOutcome::NoneLeft);
    };
    let body = serde_json::json!({
        "redeem_request_id": uuid::Uuid::new_v4().to_string(),
        "credit_id": credit.id,
    });
    let req = login
        .sign(http.post(format!("{RESETS_URL}/consume")))
        .json(&body)
        .timeout(Duration::from_secs(10));
    let r: ConsumeResp = send_json(req, "Codex usage reset")
        .await
        .map_err(|e| e.message())?;
    log::info!("codex reset: {:?}, {} windows", r.code, r.windows_reset);
    Ok(r.code.into())
}

#[derive(Deserialize)]
struct Credits {
    has_credits: Option<bool>,
    unlimited: Option<bool>,
    balance: Option<serde_json::Value>,
}

impl Credits {
    fn display(&self) -> Option<String> {
        if self.unlimited == Some(true) {
            return Some("Unlimited".into());
        }
        if self.has_credits != Some(true) {
            return None;
        }
        let v = match self.balance.as_ref()? {
            serde_json::Value::String(s) => s.parse::<f64>().ok()?,
            serde_json::Value::Number(n) => n.as_f64()?,
            _ => return None,
        };
        (v > 0.0).then(|| format!("{v:.0}"))
    }
}

#[derive(Deserialize)]
struct RateLimit {
    primary_window: Option<Window>,
    secondary_window: Option<Window>,
}

#[derive(Deserialize)]
struct Window {
    used_percent: Option<f64>,
    limit_window_seconds: Option<u64>,
    reset_after_seconds: Option<i64>,
    reset_at: Option<i64>,
}

fn plan(plan_type: Option<&str>) -> Plan {
    let (name, billing, price) = match plan_type.map(str::to_ascii_lowercase).as_deref() {
        Some("plus") => ("ChatGPT Plus", BillingType::Subscription, Some(20.0)),
        Some("pro") => ("ChatGPT Pro", BillingType::Subscription, Some(200.0)),
        Some("team" | "business") => ("ChatGPT Business", BillingType::Subscription, None),
        Some("enterprise" | "edu") => ("ChatGPT Enterprise", BillingType::Subscription, None),
        Some("go") => ("ChatGPT Go", BillingType::Subscription, None),
        Some("free") => ("ChatGPT Free", BillingType::Free, Some(0.0)),
        _ => ("ChatGPT", BillingType::Subscription, None),
    };
    Plan {
        name: name.into(),
        billing,
        monthly_usd: price,
    }
}

/// Codex reports a short (5h) and a long (weekly) window; classify by length.
fn window(
    used: f64,
    secs: Option<u64>,
    is_primary: bool,
    resets_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> QuotaWindow {
    let (id, label) = match secs {
        Some(s) if s <= 6 * 3600 => (WindowId::Session5h, "5-hour session"),
        Some(s) if s >= 6 * 86_400 => (WindowId::Weekly, "Weekly"),
        Some(s) if (20 * 3600..=30 * 3600).contains(&s) => (WindowId::Daily, "Daily"),
        _ if is_primary => (WindowId::Session5h, "5-hour session"),
        _ => (WindowId::Weekly, "Weekly"),
    };
    // A window that already reset with no newer sample has had no usage since.
    let (used, resets_at) = match resets_at {
        Some(r) if r <= now => (0.0, None),
        r => (used, r),
    };
    WindowSpec::percent(id, label, secs, used, resets_at).build(now)
}

struct Live {
    plan_type: Option<String>,
    windows: Vec<QuotaWindow>,
    credits: Option<String>,
    resets: Option<ResetCredits>,
}

async fn fetch_live(ctx: &CollectContext<'_>, login: &Login) -> Result<Live, FetchError> {
    let u: UsageResp = send_json(login.sign(ctx.http.get(USAGE_URL)), "ChatGPT usage").await?;
    let rl = u
        .rate_limit
        .ok_or_else(|| FetchError::Other("ChatGPT usage: no rate_limit in response".into()))?;
    let windows = [(rl.primary_window, true), (rl.secondary_window, false)]
        .into_iter()
        .filter_map(|(w, primary)| {
            let w = w?;
            let resets = w.reset_at.and_then(from_epoch).or_else(|| {
                w.reset_after_seconds
                    .map(|s| ctx.now + chrono::Duration::seconds(s))
            });
            Some(window(
                w.used_percent?,
                w.limit_window_seconds,
                primary,
                resets,
                ctx.now,
            ))
        })
        .collect();
    let credits = u.credits.as_ref().and_then(Credits::display);
    let available = u
        .rate_limit_reset_credits
        .and_then(|r| r.available_count)
        .unwrap_or(0);
    // The list only adds expiry dates; the count alone is enough if it fails.
    let resets = if available > 0 {
        let expires_at = match list_resets(ctx.http, login).await {
            Ok(list) => spendable(list, ctx.now)
                .first()
                .and_then(|(c, _)| c.expires_at.clone()),
            Err(e) => {
                log::warn!("codex resets list: {}", e.message());
                None
            }
        };
        Some(ResetCredits {
            available: u32::try_from(available).unwrap_or(u32::MAX),
            expires_at,
        })
    } else {
        None
    };
    Ok(Live {
        plan_type: u.plan_type,
        windows,
        credits,
        resets,
    })
}

fn from_logs(sample: &CodexRateLimitSample, now: DateTime<Utc>) -> Vec<QuotaWindow> {
    sample
        .windows
        .iter()
        .enumerate()
        .map(|(i, w)| {
            window(
                w.used_percent,
                w.window_seconds,
                i == 0,
                w.resets_at.and_then(from_epoch),
                now,
            )
        })
        .collect()
}

async fn collect_account(
    ctx: &CollectContext<'_>,
    dir: &std::path::Path,
    account: Option<Arc<str>>,
) -> Option<ProviderEntry> {
    let primary = account.is_none();
    let login = Login::read(dir);
    // Log-derived limits are pooled across sessions, so they describe the primary login only.
    let sample = ctx.codex_rate_limits.filter(|_| primary);
    let has_logs = dir.join("sessions").is_dir();
    if login.is_none() && !has_logs {
        return None;
    }

    let failure = match &login {
        Some(login) => match fetch_live(ctx, login).await {
            Ok(live) => {
                let plan_type = live
                    .plan_type
                    .or_else(|| sample.and_then(|s| s.plan_type.clone()));
                let mut e = ok(
                    KEY,
                    plan(plan_type.as_deref()),
                    DataMode::LiveOauth,
                    ctx.now,
                    live.windows,
                )
                .account(account);
                if let Some(c) = live.credits {
                    e = e.detail("Credits", c);
                }
                e.reset_credits = live.resets;
                return Some(e);
            }
            Err(e) => e,
        },
        None => {
            FetchError::Auth("Run `codex login` with your ChatGPT account to see live quota".into())
        }
    };

    let plan = plan(sample.and_then(|s| s.plan_type.as_deref()));
    let Some(sample) = sample else {
        let mut e = failed(KEY, plan, DataMode::LocalLogsOnly, ctx.now, &failure).account(account);
        if login.is_some() {
            e.snap.data_mode = DataMode::LiveOauth;
        }
        return Some(e);
    };
    let status = if failure.status() == ProviderStatus::Error {
        ProviderStatus::Stale
    } else {
        failure.status()
    };
    let seen = from_epoch(sample.observed_at)
        .map(super::iso)
        .unwrap_or_default();
    let msg = format!(
        "{}. Showing limits from local Codex logs (last seen {seen})",
        failure.message().trim_end_matches('.')
    );
    let mut e = ok(
        KEY,
        plan,
        DataMode::LocalLogsOnly,
        ctx.now,
        from_logs(sample, ctx.now),
    );
    e.snap.status = status;
    e.snap.status_message = Some(msg);
    e.snap.updated_at = seen;
    Some(e)
}

#[async_trait]
impl ProviderCollector for Codex {
    fn key(&self) -> &'static str {
        KEY
    }

    async fn collect(&self, ctx: &CollectContext<'_>) -> Vec<ProviderEntry> {
        let mut out = Vec::new();
        for (dir, account) in crate::usage::codex_dirs(&ctx.prefs.accounts.codex_homes) {
            if let Some(e) = collect_account(ctx, &dir, account).await {
                out.push(e);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::CodexRateLimitWindow;

    #[test]
    fn classifies_windows_by_length() {
        let now = Utc::now();
        let soon = Some(now + chrono::Duration::hours(2));
        assert_eq!(
            window(10.0, Some(18000), false, soon, now).window_id,
            WindowId::Session5h
        );
        assert_eq!(
            window(10.0, Some(604800), true, soon, now).window_id,
            WindowId::Weekly
        );
        assert_eq!(
            window(10.0, None, true, soon, now).window_id,
            WindowId::Session5h
        );
    }

    #[test]
    fn log_windows_that_already_reset_read_as_unused() {
        let now = Utc::now();
        let sample = CodexRateLimitSample {
            observed_at: now.timestamp() - 7200,
            plan_type: Some("plus".into()),
            windows: vec![
                CodexRateLimitWindow {
                    used_percent: 80.0,
                    window_seconds: Some(18000),
                    resets_at: Some(now.timestamp() - 60),
                },
                CodexRateLimitWindow {
                    used_percent: 46.0,
                    window_seconds: Some(604800),
                    resets_at: Some(now.timestamp() + 86400),
                },
            ],
        };
        let w = from_logs(&sample, now);
        assert_eq!(w[0].used_percent, 0.0);
        assert!(w[0].resets_at.is_none());
        assert_eq!(w[1].used_percent, 46.0);
        assert_eq!(w[1].window_id, WindowId::Weekly);
    }

    #[test]
    fn reset_credits_pick_the_soonest_to_expire() {
        let now = Utc::now();
        let at = |h: i64| super::super::iso(now + chrono::Duration::hours(h));
        let raw = format!(
            r#"{{"available_count":3,"credits":[
                {{"id":"late","reset_type":"codex_rate_limits","status":"available","granted_at":"{g}","expires_at":"{late}","title":null,"description":null}},
                {{"id":"forever","reset_type":"codex_rate_limits","status":"available","granted_at":"{g}","expires_at":null}},
                {{"id":"used","reset_type":"codex_rate_limits","status":"redeemed","granted_at":"{g}","expires_at":"{soon}"}},
                {{"id":"lapsed","reset_type":"codex_rate_limits","status":"available","granted_at":"{g}","expires_at":"{past}"}},
                {{"id":"soon","reset_type":"codex_rate_limits","status":"available","granted_at":"{g}","expires_at":"{soon}"}}
            ]}}"#,
            g = at(-48),
            late = at(72),
            soon = at(5),
            past = at(-1),
        );
        let list: ResetList = serde_json::from_str(&raw).unwrap();
        let ids: Vec<String> = spendable(list, now)
            .into_iter()
            .map(|(c, _)| c.id)
            .collect();
        assert_eq!(ids, ["soon", "late", "forever"]);

        let usage: UsageResp = serde_json::from_str(
            r#"{"plan_type":"plus","rate_limit_reset_credits":{"available_count":2}}"#,
        )
        .unwrap();
        assert_eq!(
            usage
                .rate_limit_reset_credits
                .and_then(|r| r.available_count),
            Some(2)
        );
        for (wire, outcome) in [
            ("reset", ResetOutcome::Reset),
            ("nothing_to_reset", ResetOutcome::NotNeeded),
            ("no_credit", ResetOutcome::NoneLeft),
            ("already_redeemed", ResetOutcome::AlreadyUsed),
        ] {
            let r: ConsumeResp =
                serde_json::from_str(&format!(r#"{{"code":"{wire}","windows_reset":2}}"#)).unwrap();
            assert_eq!(ResetOutcome::from(r.code), outcome);
        }
    }

    #[test]
    fn parses_usage_payload() {
        let raw = r#"{"plan_type":"pro","rate_limit":{"allowed":true,"limit_reached":false,"primary_window":{"used_percent":12,"limit_window_seconds":18000,"reset_after_seconds":3600,"reset_at":1788592843},"secondary_window":{"used_percent":40,"limit_window_seconds":604800,"reset_after_seconds":86400,"reset_at":1788749307}},"credits":{"has_credits":false,"unlimited":false,"balance":"0"}}"#;
        let u: UsageResp = serde_json::from_str(raw).unwrap();
        assert_eq!(plan(u.plan_type.as_deref()).monthly_usd, Some(200.0));
        assert_eq!(u.credits.as_ref().and_then(Credits::display), None);
        let c: Credits =
            serde_json::from_str(r#"{"has_credits":true,"unlimited":false,"balance":"120.5"}"#)
                .unwrap();
        assert_eq!(c.display().as_deref(), Some("120"));
        assert_eq!(
            u.rate_limit
                .unwrap()
                .secondary_window
                .unwrap()
                .limit_window_seconds,
            Some(604800)
        );
    }
}
