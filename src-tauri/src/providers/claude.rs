//! Claude Pro/Max quotas. Sources, in order:
//! 1. the Claude Code OAuth login (macOS Keychain item `Claude Code-credentials`,
//!    or `<config dir>/.credentials.json`);
//! 2. a claude.ai browser session (`sessionKey` cookie), when the user pasted
//!    one or opted in to browser cookie import.
//!
//! Both usage endpoints also report "limit resets" (`cedar_ember`): grants the
//! user can spend to start their limits over, as on claude.ai Settings › Usage.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use super::{
    failed, needs_auth, ok, parse_time, read_json_file, send_json, CollectContext, FetchError,
    Plan, ProviderCollector, ProviderEntry, ResetCredits, ResetOutcome, WindowSpec,
};
use crate::schema::{DataMode, ExtraCreditsUsd, WindowId};

const KEY: &str = "claude";
const OAUTH_USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
const OAUTH_API: &str = "https://api.anthropic.com/api";
const OAUTH_BETA: &str = "oauth-2025-04-20";
const WEB_API: &str = "https://claude.ai/api";
/// The reset program Claude Code claims grants under.
const RESET_PROGRAM: &str = "cedar_ember";

pub struct Claude;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum KeychainLoginStatus {
    Readable,
    Expired,
    Invalid,
}

#[derive(Deserialize)]
struct CredFile {
    #[serde(rename = "claudeAiOauth")]
    oauth: Option<OAuth>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OAuth {
    access_token: String,
    /// Epoch milliseconds.
    expires_at: Option<i64>,
    subscription_type: Option<String>,
    rate_limit_tier: Option<String>,
}

#[derive(Deserialize)]
struct UsageResp {
    five_hour: Option<Utilization>,
    seven_day: Option<Utilization>,
    extra_usage: Option<ExtraUsage>,
    /// Limit resets; parsed on its own so a change there can't break the quota.
    #[serde(default)]
    cedar_ember: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct ResetStatus {
    #[serde(default)]
    eligible: bool,
    #[serde(default)]
    grants: Vec<ResetGrant>,
}

#[derive(Deserialize)]
struct ResetGrant {
    id: String,
    #[serde(default)]
    resets_left: u32,
    ends_at: Option<String>,
    #[serde(default)]
    paused: bool,
}

/// Grants with resets left, the soonest to end first (open-ended ones last).
fn live_grants(
    raw: Option<&serde_json::Value>,
    now: chrono::DateTime<chrono::Utc>,
) -> Vec<ResetGrant> {
    let Some(status) = raw.and_then(|v| serde_json::from_value::<ResetStatus>(v.clone()).ok())
    else {
        return Vec::new();
    };
    if !status.eligible {
        return Vec::new();
    }
    let end = |g: &ResetGrant| g.ends_at.as_deref().and_then(parse_time);
    let mut grants: Vec<ResetGrant> = status
        .grants
        .into_iter()
        .filter(|g| g.resets_left > 0 && !g.paused && end(g).map_or(true, |e| e > now))
        .collect();
    grants.sort_by_key(|g| end(g).map_or(i64::MAX, |e| e.timestamp()));
    grants
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum ClaimResult {
    Reset,
    AlreadyUsed,
    NotLimited,
    Cooldown,
    Ineligible,
    #[serde(other)]
    Unavailable,
}

impl From<ClaimResult> for ResetOutcome {
    fn from(r: ClaimResult) -> Self {
        match r {
            ClaimResult::Reset => ResetOutcome::Reset,
            ClaimResult::AlreadyUsed => ResetOutcome::AlreadyUsed,
            ClaimResult::NotLimited => ResetOutcome::NotNeeded,
            ClaimResult::Cooldown => ResetOutcome::Cooldown,
            ClaimResult::Ineligible | ClaimResult::Unavailable => ResetOutcome::Unavailable,
        }
    }
}

#[derive(Deserialize)]
struct ClaimResp {
    result: ClaimResult,
}

/// How a reset claim reaches Anthropic: the same way the quota is read.
pub enum ResetAuth {
    OAuth { token: String, org: String },
    Cookie(String),
}

impl ResetAuth {
    fn sign(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match self {
            ResetAuth::OAuth { token, .. } => {
                req.bearer_auth(token).header("anthropic-beta", OAUTH_BETA)
            }
            ResetAuth::Cookie(c) => req.header("Cookie", c).header("Accept", "application/json"),
        }
    }
}

/// The Claude Code login for `dir` (the Keychain copy first for the main
/// account) with its organization, when it's current.
pub fn oauth_reset_auth(
    keychain: Option<&str>,
    dir: &Path,
    primary: bool,
    now: chrono::DateTime<chrono::Utc>,
) -> Option<ResetAuth> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Config {
        oauth_account: Option<Account>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Account {
        organization_uuid: Option<String>,
    }
    let cred = keychain
        .filter(|_| primary)
        .and_then(parse_credentials)
        .or_else(|| {
            read_json_file::<CredFile>(&dir.join(".credentials.json")).and_then(|f| f.oauth)
        })
        .filter(|c| !c.expired_at(now))?;
    // Claude Code keeps `.claude.json` in its config dir, or in the home folder by default.
    let mut configs = vec![dir.join(".claude.json")];
    if primary {
        configs.push(super::home().join(".claude.json"));
    }
    let org = configs.iter().find_map(|p| {
        read_json_file::<Config>(p)?
            .oauth_account?
            .organization_uuid
            .filter(|o| !o.is_empty())
    })?;
    Some(ResetAuth::OAuth {
        token: cred.access_token,
        org,
    })
}

/// Spends one limit reset, the grant that ends soonest first. Reads the grants
/// fresh so it never claims one that was used elsewhere in the meantime.
pub async fn redeem_reset(
    http: &reqwest::Client,
    auth: &ResetAuth,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<ResetOutcome, String> {
    let (base, org, usage_url) = match auth {
        ResetAuth::OAuth { org, .. } => (
            OAUTH_API,
            org.clone(),
            format!("{OAUTH_USAGE_URL}?cedar_ember=1"),
        ),
        ResetAuth::Cookie(cookie) => {
            let org = web_org(http, cookie).await.map_err(|e| e.message())?;
            let url = format!("{WEB_API}/organizations/{org}/usage?cedar_ember=1");
            (WEB_API, org, url)
        }
    };
    let usage: UsageResp = send_json(auth.sign(http.get(usage_url)), "Claude usage")
        .await
        .map_err(|e| e.message())?;
    let Some(grant) = live_grants(usage.cedar_ember.as_ref(), now)
        .into_iter()
        .next()
    else {
        return Ok(ResetOutcome::NoneLeft);
    };
    let body = serde_json::json!({
        "program": RESET_PROGRAM,
        "grant_id": grant.id,
        "request_id": uuid::Uuid::new_v4().to_string(),
    });
    let req = auth
        .sign(http.post(format!("{base}/organizations/{org}/reset_rate_limits")))
        .json(&body)
        .timeout(Duration::from_secs(25));
    let r: ClaimResp = send_json(req, "Claude limit reset")
        .await
        .map_err(|e| e.message())?;
    log::info!("claude reset: {:?}", r.result);
    Ok(r.result.into())
}

fn reset_credits(
    raw: Option<&serde_json::Value>,
    now: chrono::DateTime<chrono::Utc>,
) -> Option<ResetCredits> {
    let grants = live_grants(raw, now);
    let available: u32 = grants.iter().map(|g| g.resets_left).sum();
    (available > 0).then(|| ResetCredits {
        available,
        expires_at: grants.first().and_then(|g| g.ends_at.clone()),
    })
}

#[derive(Deserialize)]
struct Utilization {
    utilization: Option<f64>,
    resets_at: Option<String>,
}

/// Amounts are in cents.
#[derive(Deserialize)]
struct ExtraUsage {
    is_enabled: Option<bool>,
    #[serde(alias = "monthly_credit_limit")]
    monthly_limit: Option<f64>,
    used_credits: Option<f64>,
}

#[derive(Deserialize)]
struct Organization {
    uuid: String,
    #[serde(default)]
    capabilities: Vec<String>,
}

fn plan(sub: Option<&str>, tier: Option<&str>) -> Plan {
    let tier = tier.unwrap_or_default().to_ascii_lowercase();
    let (name, price) = match sub.map(str::to_ascii_lowercase).as_deref() {
        Some("max") if tier.contains("20x") => ("Claude Max 20x", Some(200.0)),
        Some("max") if tier.contains("5x") => ("Claude Max 5x", Some(100.0)),
        Some("max") => ("Claude Max", None),
        Some("pro") => ("Claude Pro", Some(20.0)),
        Some("team") => ("Claude Team", None),
        Some("enterprise") => ("Claude Enterprise", None),
        _ => ("Claude", None),
    };
    Plan::subscription(name, price)
}

fn parse_credentials(json: &str) -> Option<OAuth> {
    serde_json::from_str::<CredFile>(json.trim())
        .ok()?
        .oauth
        .filter(|oauth| !oauth.access_token.trim().is_empty())
}

impl OAuth {
    fn expired_at(&self, now: chrono::DateTime<chrono::Utc>) -> bool {
        self.expires_at
            .is_some_and(|ms| ms <= now.timestamp_millis())
    }
}

/// `None` when the item holds no Claude account login: Claude Code keeps MCP
/// logins there too, and blanks the token when a login ends. Neither is damage.
pub fn keychain_login_status(json: &str) -> Option<KeychainLoginStatus> {
    let Ok(file) = serde_json::from_str::<serde_json::Value>(json.trim()) else {
        return Some(KeychainLoginStatus::Invalid);
    };
    let token = file["claudeAiOauth"]["accessToken"]
        .as_str()
        .unwrap_or_default();
    if file["claudeAiOauth"].is_null() || token.trim().is_empty() {
        return None;
    }
    Some(match parse_credentials(json) {
        Some(creds) if creds.expired_at(chrono::Utc::now()) => KeychainLoginStatus::Expired,
        Some(_) => KeychainLoginStatus::Readable,
        None => KeychainLoginStatus::Invalid,
    })
}

fn windows_from(
    usage: UsageResp,
    now: chrono::DateTime<chrono::Utc>,
) -> (Vec<crate::schema::QuotaWindow>, Option<ExtraCreditsUsd>) {
    let mut windows = Vec::new();
    for (wid, label, secs, u) in [
        (
            WindowId::Session5h,
            "5-hour session",
            18_000,
            usage.five_hour,
        ),
        (WindowId::Weekly, "Weekly", 604_800, usage.seven_day),
    ] {
        if let Some(u) = u {
            let resets = u.resets_at.as_deref().and_then(parse_time);
            windows.push(
                WindowSpec::percent(wid, label, Some(secs), u.utilization.unwrap_or(0.0), resets)
                    .build(now),
            );
        }
    }
    let extra = usage
        .extra_usage
        .filter(|x| x.is_enabled == Some(true))
        .map(|x| {
            let used = x.used_credits.unwrap_or(0.0) / 100.0;
            let limit = x.monthly_limit.map(|c| c / 100.0);
            ExtraCreditsUsd {
                used_usd: used,
                remaining_usd: limit.map(|l| (l - used).max(0.0)),
                limit_usd: limit,
            }
        });
    (windows, extra)
}

async fn oauth_usage(ctx: &CollectContext<'_>, cred: &OAuth) -> Result<UsageResp, FetchError> {
    let req = ctx
        .http
        .get(format!("{OAUTH_USAGE_URL}?cedar_ember=1"))
        .bearer_auth(&cred.access_token)
        .header("anthropic-beta", OAUTH_BETA);
    send_json(req, "Claude usage").await
}

/// claude.ai web API with the browser session cookie.
async fn web_usage(ctx: &CollectContext<'_>, cookie: &str) -> Result<UsageResp, FetchError> {
    let org = web_org(ctx.http, cookie).await?;
    send_json(
        ctx.http
            .get(format!("{WEB_API}/organizations/{org}/usage?cedar_ember=1"))
            .header("Cookie", cookie)
            .header("Accept", "application/json"),
        "claude.ai usage",
    )
    .await
}

/// The claude.ai organization that has chat (the one the subscription quota is on).
async fn web_org(http: &reqwest::Client, cookie: &str) -> Result<String, FetchError> {
    let orgs: Vec<Organization> = send_json(
        http.get(format!("{WEB_API}/organizations"))
            .header("Cookie", cookie)
            .header("Accept", "application/json"),
        "claude.ai",
    )
    .await?;
    orgs.iter()
        .find(|o| {
            o.capabilities
                .iter()
                .any(|c| c.eq_ignore_ascii_case("chat"))
        })
        .or_else(|| orgs.first())
        .map(|o| o.uuid.clone())
        .ok_or_else(|| FetchError::Other("claude.ai: no organization on this account".into()))
}

fn entry(
    ctx: &CollectContext<'_>,
    plan: Plan,
    mode: DataMode,
    usage: UsageResp,
    account: Option<Arc<str>>,
) -> ProviderEntry {
    let resets = reset_credits(usage.cedar_ember.as_ref(), ctx.now);
    let (windows, extra) = windows_from(usage, ctx.now);
    let mut e = ok(KEY, plan, mode, ctx.now, windows).account(account);
    e.snap.extra_credits_usd = extra;
    e.reset_credits = resets;
    e
}

async fn collect_account(
    ctx: &CollectContext<'_>,
    dir: PathBuf,
    account: Option<Arc<str>>,
) -> Option<ProviderEntry> {
    let primary = account.is_none();
    let cred = ctx
        .claude_credentials
        .filter(|_| primary)
        .and_then(parse_credentials)
        .or_else(|| {
            read_json_file::<CredFile>(&dir.join(".credentials.json")).and_then(|f| f.oauth)
        });
    let expired = cred.as_ref().is_some_and(|c| c.expired_at(ctx.now));
    let plan_of = |c: Option<&OAuth>| {
        plan(
            c.and_then(|c| c.subscription_type.as_deref()),
            c.and_then(|c| c.rate_limit_tier.as_deref()),
        )
    };

    let mut oauth_err = None;
    if let Some(c) = cred.as_ref().filter(|_| !expired) {
        match oauth_usage(ctx, c).await {
            Ok(u) => {
                return Some(entry(
                    ctx,
                    plan_of(Some(c)),
                    DataMode::LiveOauth,
                    u,
                    account,
                ))
            }
            Err(e) if !primary => {
                return Some(
                    failed(KEY, plan_of(Some(c)), DataMode::LiveOauth, ctx.now, &e)
                        .account(account),
                )
            }
            Err(e) => {
                log::info!(
                    "claude oauth usage failed, trying web session: {}",
                    e.message()
                );
                oauth_err = Some(e);
            }
        }
    }

    if primary {
        if let Some(cookie) = ctx.cookie_header(KEY, &["claude.ai"]).await {
            return Some(match web_usage(ctx, &cookie).await {
                Ok(u) => entry(ctx, plan_of(cred.as_ref()), DataMode::LiveCookie, u, None),
                Err(e) => failed(
                    KEY,
                    plan_of(cred.as_ref()),
                    DataMode::LiveCookie,
                    ctx.now,
                    &e,
                ),
            });
        }
    }

    let has_logs = dir.join("projects").is_dir();
    match (&cred, expired) {
        (Some(c), true) => Some(
            needs_auth(
                KEY,
                plan_of(Some(c)),
                ctx.now,
                "Claude Code login expired. Run `claude` once to refresh it",
            )
            .account(account),
        ),
        (Some(c), false) => {
            let e = oauth_err.unwrap_or_else(|| {
                FetchError::Other("Claude usage is unavailable right now".into())
            });
            Some(failed(KEY, plan_of(Some(c)), DataMode::LiveOauth, ctx.now, &e).account(account))
        }
        (None, _) if has_logs => Some(
            needs_auth(
                KEY,
                plan(None, None),
                ctx.now,
                "Sign in to Claude Code (`claude` → /login) to see live quota",
            )
            .account(account),
        ),
        (None, _) => None,
    }
}

#[async_trait]
impl ProviderCollector for Claude {
    fn key(&self) -> &'static str {
        KEY
    }

    async fn collect(&self, ctx: &CollectContext<'_>) -> Vec<ProviderEntry> {
        let dirs = crate::usage::claude_dirs(&ctx.prefs.accounts.claude_config_dirs);
        let mut out = Vec::new();
        let mut primary_done = false;
        for (dir, account) in dirs {
            // The default and XDG locations are one account; report it once.
            if account.is_none() && primary_done {
                continue;
            }
            let is_primary = account.is_none();
            if let Some(e) = collect_account(ctx, dir, account).await {
                if is_primary {
                    primary_done = true;
                }
                out.push(e);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_subscription_tiers() {
        assert_eq!(
            plan(Some("max"), Some("default_claude_max_20x")).name,
            "Claude Max 20x"
        );
        assert_eq!(
            plan(Some("max"), Some("default_claude_max_5x")).monthly_usd,
            Some(100.0)
        );
        assert_eq!(plan(Some("pro"), None).monthly_usd, Some(20.0));
        assert_eq!(plan(None, None).name, "Claude");
    }

    #[test]
    fn limit_resets_count_live_grants_and_survive_odd_shapes() {
        let now = chrono::Utc::now();
        let at = |h: i64| super::super::iso(now + chrono::Duration::hours(h));
        let raw = format!(
            r#"{{"five_hour":{{"utilization":20}},"cedar_ember":{{"eligible":true,"next_grant_id":"free_nov","grants":[
                {{"id":"free_nov","resets_total":1,"resets_left":1,"ends_at":"{week}","clears":["five_hour","seven_day"],"paused":false,"usable_now":true}},
                {{"id":"duet","resets_total":3,"resets_left":2,"ends_at":"{soon}","paused":false}},
                {{"id":"spent","resets_total":1,"resets_left":0,"ends_at":"{week}"}},
                {{"id":"held","resets_total":1,"resets_left":1,"paused":true}},
                {{"id":"gone","resets_total":1,"resets_left":1,"ends_at":"{past}"}}
            ]}}}}"#,
            week = at(24 * 7),
            soon = at(48),
            past = at(-1),
        );
        let u: UsageResp = serde_json::from_str(&raw).unwrap();
        let ids: Vec<String> = live_grants(u.cedar_ember.as_ref(), now)
            .into_iter()
            .map(|g| g.id)
            .collect();
        assert_eq!(ids, ["duet", "free_nov"]);
        let rc = reset_credits(u.cedar_ember.as_ref(), now).unwrap();
        assert_eq!(rc.available, 3);
        assert_eq!(rc.expires_at, Some(at(48)));

        // Ineligible accounts, missing blocks and unexpected shapes show nothing
        // and leave the quota itself readable.
        for body in [
            r#"{"five_hour":{"utilization":20},"cedar_ember":{"eligible":false,"grants":[{"id":"x","resets_left":1}]}}"#,
            r#"{"five_hour":{"utilization":20}}"#,
            r#"{"five_hour":{"utilization":20},"cedar_ember":"surprise"}"#,
        ] {
            let u: UsageResp = serde_json::from_str(body).unwrap();
            assert!(u.five_hour.is_some());
            assert_eq!(reset_credits(u.cedar_ember.as_ref(), now), None, "{body}");
        }
    }

    #[test]
    fn limit_reset_claims_map_to_shared_outcomes() {
        for (wire, outcome) in [
            ("reset", ResetOutcome::Reset),
            ("already_used", ResetOutcome::AlreadyUsed),
            ("not_limited", ResetOutcome::NotNeeded),
            ("cooldown", ResetOutcome::Cooldown),
            ("ineligible", ResetOutcome::Unavailable),
            ("something_new", ResetOutcome::Unavailable),
        ] {
            let r: ClaimResp = serde_json::from_str(&format!(
                r#"{{"result":"{wire}","resets_left":0,"cleared":["five_hour"]}}"#
            ))
            .unwrap();
            assert_eq!(ResetOutcome::from(r.result), outcome, "{wire}");
        }
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(".credentials.json"),
            r#"{"claudeAiOauth":{"accessToken":"fixture"}}"#,
        )
        .unwrap();
        // No organization on file: can't address the claim.
        assert!(oauth_reset_auth(None, dir.path(), false, chrono::Utc::now()).is_none());
        std::fs::write(
            dir.path().join(".claude.json"),
            r#"{"oauthAccount":{"organizationUuid":"org-1"}}"#,
        )
        .unwrap();
        assert!(matches!(
            oauth_reset_auth(None, dir.path(), false, chrono::Utc::now()),
            Some(ResetAuth::OAuth { ref org, .. }) if org == "org-1"
        ));
    }

    #[test]
    fn parses_usage_payload_from_oauth_and_web() {
        let raw = r#"{"five_hour":{"utilization":6.0,"resets_at":"2025-11-04T04:59:59.943648+00:00"},"seven_day":{"utilization":35.0,"resets_at":"2025-11-06T03:59:59+00:00"},"seven_day_opus":{"utilization":0.0,"resets_at":null},"extra_usage":{"is_enabled":true,"monthly_limit":5000,"used_credits":1234.0,"utilization":24.68}}"#;
        let u: UsageResp = serde_json::from_str(raw).unwrap();
        let (w, extra) = windows_from(u, chrono::Utc::now());
        assert_eq!(w.len(), 2);
        assert_eq!(w[0].used_percent, 6.0);
        assert_eq!(w[1].window_id, WindowId::Weekly);
        let extra = extra.unwrap();
        assert_eq!(extra.used_usd, 12.34);
        assert_eq!(extra.limit_usd, Some(50.0));

        let web = r#"{"five_hour":{"utilization":40,"resets_at":"2026-12-02T08:00:00Z"},"seven_day":null,"extra_usage":{"is_enabled":false,"monthly_credit_limit":1000,"used_credits":0}}"#;
        let (w, extra) = windows_from(serde_json::from_str(web).unwrap(), chrono::Utc::now());
        assert_eq!(w.len(), 1);
        assert!(extra.is_none());
        let orgs: Vec<Organization> =
            serde_json::from_str(r#"[{"uuid":"a","capabilities":["api"]},{"uuid":"b","name":"x","capabilities":["chat","claude_max"]}]"#)
                .unwrap();
        assert_eq!(orgs.len(), 2);
    }
}
