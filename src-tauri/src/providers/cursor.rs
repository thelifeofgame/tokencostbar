//! Cursor usage from one selected session. The desktop app and browser
//! may be signed in to different accounts, so never fail over between them.

use std::path::PathBuf;

use async_trait::async_trait;
use base64::Engine;
use chrono::{DateTime, Months, Utc};
use rusqlite::{types::Value, Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

use super::{
    failed, ok, parse_time, send_json, CollectContext, FetchError, Plan, ProviderCollector,
    ProviderEntry, WindowSpec,
};
use crate::prefs::{CursorLogin, Prefs};
use crate::schema::{BillingType, DataMode, ExtraCreditsUsd, QuotaWindow, WindowId, WindowUnit};

const KEY: &str = "cursor";
const SUMMARY_URL: &str = "https://cursor.com/api/usage-summary";

pub struct Cursor;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Summary {
    billing_cycle_start: Option<serde_json::Value>,
    billing_cycle_end: Option<serde_json::Value>,
    membership_type: Option<String>,
    individual_usage: Option<Usage>,
    team_usage: Option<Usage>,
    team_id: Option<serde_json::Value>,
    user_id: Option<serde_json::Value>,
    email: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Usage {
    plan: Option<Pool>,
    on_demand: Option<Pool>,
}

/// `used` / `limit` / `remaining` are in cents.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pool {
    enabled: Option<bool>,
    used: Option<f64>,
    limit: Option<f64>,
    remaining: Option<f64>,
    total_percent_used: Option<f64>,
}

struct Session {
    token: String,
    user_id: String,
    membership: Option<String>,
    email: Option<String>,
}

/// Local display and history metadata. Never persist a cookie or the raw user id.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct CursorSession {
    pub source: String,
    pub account_hint: Option<String>,
    pub history_key: String,
}

fn masked_email(email: &str) -> Option<String> {
    let (name, domain) = email.trim().split_once('@')?;
    if domain.is_empty()
        || !domain
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return None;
    }
    Some(format!("{}•••@{domain}", name.chars().next()?))
}

fn cookie_user_id(cookie: &str) -> Option<&str> {
    let value = cookie
        .split(';')
        .find_map(|part| part.trim().strip_prefix("WorkosCursorSessionToken="))?;
    let (id, _) = value
        .split_once("%3A%3A")
        .or_else(|| value.split_once("%3a%3a"))
        .or_else(|| value.split_once("::"))?;
    let suffix = id.strip_prefix("user_")?;
    (!suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_alphanumeric())).then_some(id)
}

pub(crate) fn selected_source(prefs: &Prefs, saved: bool) -> &str {
    if let Some(browser) = prefs.cookie_browser(KEY) {
        return browser;
    }
    match prefs.providers.get(KEY).and_then(|p| p.cursor_login) {
        Some(CursorLogin::Desktop) => "desktop",
        Some(CursorLogin::Saved) => "saved",
        None if saved => "saved",
        None => "desktop",
    }
}

fn plan(membership: Option<&str>) -> Plan {
    let (name, billing, price) = match membership.map(str::to_ascii_lowercase).as_deref() {
        Some("free" | "free_trial" | "hobby") => ("Cursor Hobby", BillingType::Free, Some(0.0)),
        Some("pro") => ("Cursor Pro", BillingType::Subscription, Some(20.0)),
        Some("pro_plus" | "pro-plus" | "pro+") => {
            ("Cursor Pro+", BillingType::Subscription, Some(60.0))
        }
        Some("ultra") => ("Cursor Ultra", BillingType::Subscription, Some(200.0)),
        Some("business" | "team" | "teams") => {
            ("Cursor Teams", BillingType::Subscription, Some(40.0))
        }
        Some("enterprise") => ("Cursor Enterprise", BillingType::Subscription, None),
        _ => ("Cursor", BillingType::Subscription, None),
    };
    Plan {
        name: name.into(),
        billing,
        monthly_usd: price,
    }
}

fn db_path() -> Option<PathBuf> {
    Some(
        dirs::config_dir()?
            .join("Cursor")
            .join("User")
            .join("globalStorage")
            .join("state.vscdb"),
    )
}

fn read_item(conn: &Connection, key: &str) -> Option<String> {
    let v: Value = conn
        .query_row("SELECT value FROM ItemTable WHERE key = ?1", [key], |r| {
            r.get(0)
        })
        .ok()?;
    let s = match v {
        Value::Text(s) => s,
        Value::Blob(b) => String::from_utf8(b).ok()?,
        _ => return None,
    };
    let s = s.trim().trim_matches('"').to_string();
    (!s.is_empty()).then_some(s)
}

fn load_session(path: &PathBuf) -> Option<Session> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    let _ = conn.busy_timeout(std::time::Duration::from_secs(2));
    let token = read_item(&conn, "cursorAuth/accessToken")?;
    // Older sessions are JWTs carrying the auth id in `sub`; newer opaque
    // tokens rely on the cached profile Cursor stores next to them.
    let profile = read_item(&conn, "cursorAuth/cachedScopedProfile")
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
    let profile_id = profile
        .as_ref()
        .and_then(|p| p["authId"].as_str())
        .and_then(user_id_from_auth_id);
    let billing_id = read_item(&conn, "cursorAuth/stripeMembershipAuthId")
        .as_deref()
        .and_then(user_id_from_auth_id);
    let user_id = jwt_sub(&token)
        .as_deref()
        .and_then(user_id_from_auth_id)
        .or_else(|| profile_id.clone())
        .or_else(|| billing_id.clone())?;
    // A profile or subscription cache may outlive the previous desktop sign-in.
    let email = profile
        .filter(|_| profile_id.as_ref() == Some(&user_id))
        .and_then(|p| p["email"].as_str().map(str::to_owned));
    let membership = if billing_id.as_ref().is_some_and(|id| id != &user_id) {
        None
    } else {
        read_item(&conn, "cursorAuth/stripeMembershipType")
    };
    Some(Session {
        token,
        user_id,
        membership,
        email,
    })
}

fn jwt_sub(token: &str) -> Option<String> {
    let payload = token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .ok()?;
    let claims: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    claims.get("sub")?.as_str().map(str::to_string)
}

/// Auth ids look like `auth0|user_01ABC…`; the web session cookie wants the part after `|`.
fn user_id_from_auth_id(auth_id: &str) -> Option<String> {
    let id = auth_id.rsplit('|').next()?.trim();
    (!id.is_empty()).then(|| id.to_string())
}

fn cycle_time(v: Option<&serde_json::Value>) -> Option<DateTime<Utc>> {
    match v? {
        serde_json::Value::String(s) => parse_time(s).or_else(|| {
            s.parse::<i64>()
                .ok()
                .and_then(DateTime::from_timestamp_millis)
        }),
        serde_json::Value::Number(n) => DateTime::from_timestamp_millis(n.as_i64()?),
        _ => None,
    }
}

impl Pool {
    fn spent(&self) -> Option<f64> {
        self.used.filter(|u| *u >= 0.0).or_else(|| {
            let limit = self.limit.filter(|l| *l > 0.0)?;
            let remaining = self.remaining.filter(|r| (0.0..=limit).contains(r))?;
            Some(limit - remaining)
        })
    }

    fn window(
        &self,
        label: &str,
        duration: Option<u64>,
        end: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> Option<QuotaWindow> {
        if self.enabled == Some(false) {
            return None;
        }
        let limit = self.limit.filter(|l| *l > 0.0);
        let used = self.spent();
        let percent = self
            .total_percent_used
            .filter(|p| *p >= 0.0)
            .or_else(|| Some(used? / limit? * 100.0))?;
        Some(
            WindowSpec {
                id: WindowId::Monthly,
                label: label.into(),
                duration_secs: duration,
                used_percent: percent,
                resets_at: end,
                used_value: used.map(|u| u / 100.0),
                limit_value: limit.map(|l| l / 100.0),
                unit: Some(WindowUnit::Usd),
            }
            .build(now),
        )
    }
}

fn entry_from(sum: Summary, membership: Option<&str>, now: DateTime<Utc>) -> ProviderEntry {
    let plan = plan(sum.membership_type.as_deref().or(membership));
    let end = cycle_time(sum.billing_cycle_end.as_ref());
    let start = cycle_time(sum.billing_cycle_start.as_ref())
        .or_else(|| end.and_then(|e| e.checked_sub_months(Months::new(1))));
    let duration = match (start, end) {
        (Some(s), Some(e)) if e > s => Some((e - s).num_seconds() as u64),
        _ => None,
    };
    // A member's allowance may be part of a company plan. On-demand spend
    // is a separate bill, never a substitute for the included quota.
    let mut windows = Vec::new();
    for (usage, label) in [
        (&sum.individual_usage, "Monthly member usage"),
        (&sum.team_usage, "Monthly team usage"),
    ] {
        if let Some(w) = usage
            .as_ref()
            .and_then(|u| u.plan.as_ref())
            .and_then(|p| p.window(label, duration, end, now))
        {
            windows.push(w);
        }
    }
    let mut e = ok(KEY, plan, DataMode::LiveCookie, now, windows);
    e.snap.extra_credits_usd = sum
        .individual_usage
        .and_then(|i| i.on_demand)
        .filter(|p| p.enabled == Some(true))
        .and_then(|p| {
            Some(ExtraCreditsUsd {
                used_usd: p.spent()? / 100.0,
                remaining_usd: p.remaining.map(|c| c / 100.0),
                limit_usd: p.limit.map(|c| c / 100.0),
            })
        });
    e
}

fn session_entry(
    response: Result<Summary, FetchError>,
    source: &str,
    user_id: Option<&str>,
    desktop: Option<&Session>,
    privacy: bool,
    now: DateTime<Utc>,
) -> ProviderEntry {
    let mut session = CursorSession {
        source: source.into(),
        account_hint: None,
        history_key: String::new(),
    };
    let mut entry = match response {
        Ok(sum) => {
            let id = sum
                .user_id
                .as_ref()
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .or(user_id);
            let app = desktop.filter(|s| id == Some(&s.user_id));
            let email = sum
                .email
                .as_deref()
                .filter(|s| !s.is_empty())
                .or_else(|| app.and_then(|s| s.email.as_deref()));
            let membership = app.and_then(|s| s.membership.as_deref());
            if let Some(account) = id.or(email) {
                // Local grouping only. A token refresh must not split the history.
                let team = sum
                    .team_id
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_default();
                let tier = sum
                    .membership_type
                    .as_deref()
                    .or(membership)
                    .unwrap_or_default();
                let hash = format!("{:x}", Sha1::digest(format!("{account}\0{team}\0{tier}")));
                session.history_key = format!("{source}:{hash}");
                if !privacy {
                    session.account_hint = Some(
                        email
                            .and_then(masked_email)
                            .unwrap_or_else(|| format!("#{}", &hash[..6])),
                    );
                }
            }
            entry_from(sum, membership, now)
        }
        Err(e) => failed(KEY, plan(None), DataMode::LiveCookie, now, &e),
    };
    entry.cursor_session = Some(session);
    entry
}

async fn fetch_summary(
    ctx: &CollectContext<'_>,
    cookie: &str,
    source: &str,
) -> Result<Summary, FetchError> {
    let req = ctx
        .http
        .get(SUMMARY_URL)
        .header(reqwest::header::COOKIE, cookie);
    send_json::<Summary>(req, source).await
}

#[async_trait]
impl ProviderCollector for Cursor {
    fn key(&self) -> &'static str {
        KEY
    }

    async fn collect(&self, ctx: &CollectContext<'_>) -> Vec<ProviderEntry> {
        let saved = ctx.secret(&crate::catalog::cookie_secret(KEY));
        let source = selected_source(ctx.prefs, saved.is_some());
        let sign_in = |message: &str| {
            vec![session_entry(
                Err(FetchError::Auth(message.into())),
                source,
                None,
                None,
                ctx.prefs.privacy_mode,
                ctx.now,
            )]
        };
        let mut desktop = None;
        let (cookie, description) = match source {
            "desktop" => {
                let Some(path) = db_path().filter(|p| p.is_file()) else {
                    if ctx
                        .prefs
                        .providers
                        .get(KEY)
                        .and_then(|p| p.cursor_login)
                        .is_some()
                    {
                        return sign_in("Sign in to the Cursor app to see plan usage");
                    }
                    return vec![];
                };
                desktop = tokio::task::spawn_blocking(move || load_session(&path))
                    .await
                    .ok()
                    .flatten();
                let Some(s) = &desktop else {
                    return sign_in("Sign in to the Cursor app to see plan usage");
                };
                (
                    format!("WorkosCursorSessionToken={}%3A%3A{}", s.user_id, s.token),
                    "Cursor desktop session",
                )
            }
            "saved" => {
                let Some(cookie) = saved else {
                    return sign_in("No saved Cursor session. Choose a quota source in Settings");
                };
                (cookie.to_owned(), "Cursor saved session")
            }
            _ => {
                let Some(cookie) = ctx.browser_cookie_header(KEY, &["cursor.com"]).await else {
                    return sign_in(
                        "Sign in at cursor.com in the selected browser to see plan usage",
                    );
                };
                (cookie, "Cursor browser session")
            }
        };
        let response = fetch_summary(ctx, &cookie, description).await;
        let user_id = desktop
            .as_ref()
            .map(|s| s.user_id.as_str())
            .or_else(|| cookie_user_id(&cookie));
        let entry = session_entry(
            response,
            source,
            user_id,
            desktop.as_ref(),
            ctx.prefs.privacy_mode,
            ctx.now,
        );
        vec![entry]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_uses_only_the_selected_source() {
        let mut prefs = Prefs::default();
        assert_eq!(selected_source(&prefs, false), "desktop");
        assert_eq!(selected_source(&prefs, true), "saved");
        prefs.providers.entry(KEY.into()).or_default().cursor_login = Some(CursorLogin::Desktop);
        assert_eq!(selected_source(&prefs, true), "desktop");
        prefs.providers.get_mut(KEY).unwrap().cookie_browser = Some("safari".into());
        assert_eq!(selected_source(&prefs, true), "safari");
        prefs.providers.get_mut(KEY).unwrap().cookie_browser = None;
        prefs.providers.get_mut(KEY).unwrap().cursor_login = Some(CursorLogin::Saved);
        assert_eq!(selected_source(&prefs, false), "saved");
    }

    #[test]
    fn distinguishes_member_and_team_limits_from_on_demand_spend() {
        let sum: Summary = serde_json::from_value(serde_json::json!({
            "membershipType":"enterprise",
            "individualUsage":{"plan":{"used":0,"limit":1040}},
            "teamUsage":{"plan":{"remaining":3000,"limit":10000},
                         "onDemand":{"enabled":true,"used":0,"limit":20000}}
        }))
        .unwrap();
        let e = entry_from(sum, None, Utc::now());
        assert_eq!(e.snap.plan_name, "Cursor Enterprise");
        assert_eq!(e.snap.windows.len(), 2);
        let member = &e.snap.windows[0];
        assert_eq!(member.label, "Monthly member usage");
        assert_eq!(member.limit_value, Some(10.4));
        assert_eq!(member.remaining_percent, 100.0);
        let team = &e.snap.windows[1];
        assert_eq!(team.label, "Monthly team usage");
        assert_eq!(team.remaining_percent, 30.0);
        assert!(e.snap.extra_credits_usd.is_none());
    }

    #[test]
    fn missing_or_disabled_allowance_does_not_mean_full() {
        for pool in [
            serde_json::json!({"limit":1040}),
            serde_json::json!({"enabled":false, "used":0, "limit":1040}),
            serde_json::json!({"limit":0, "used":0}),
            serde_json::json!({"remaining":1041, "limit":1040}),
        ] {
            let sum = serde_json::from_value(serde_json::json!({
                "individualUsage":{"plan":pool},
                "teamUsage":{"onDemand":{"enabled":true,"used":0,"limit":1040}}
            }))
            .unwrap();
            assert!(entry_from(sum, None, Utc::now()).snap.windows.is_empty());
        }
        let sum = serde_json::from_str(
            r#"{"individualUsage":{"plan":{"totalPercentUsed":12,"limit":1040}}}"#,
        )
        .unwrap();
        let w = &entry_from(sum, None, Utc::now()).snap.windows[0];
        assert_eq!(w.remaining_percent, 88.0);
        assert_eq!(w.used_value, None);
    }

    #[test]
    fn account_hints_are_masked_and_do_not_follow_another_login() {
        let cookie = "other=x; WorkosCursorSessionToken=user_personal%3A%3Asensitive";
        assert_eq!(cookie_user_id(cookie), Some("user_personal"));
        assert_eq!(cookie_user_id("WorkosCursorSessionToken=unknown"), None);
        let desktop = Session {
            token: "secret".into(),
            user_id: "user_work".into(),
            membership: Some("enterprise".into()),
            email: Some("employee@company.example".into()),
        };
        let collect = |id: &str, privacy: bool| {
            let sum = serde_json::from_str("{}").unwrap();
            session_entry(
                Ok(sum),
                "desktop",
                Some(id),
                Some(&desktop),
                privacy,
                Utc::now(),
            )
        };
        let work = collect("user_work", false);
        let personal = collect("user_personal", false);
        assert_eq!(work.snap.plan_name, "Cursor Enterprise");
        assert_eq!(personal.snap.plan_name, "Cursor");
        assert_ne!(work.quota_account(), personal.quota_account());
        assert_eq!(
            work.cursor_session
                .as_ref()
                .unwrap()
                .account_hint
                .as_deref(),
            Some("e•••@company.example")
        );
        assert!(collect("user_work", true)
            .cursor_session
            .unwrap()
            .account_hint
            .is_none());
        let public = serde_json::to_string(&work.snap).unwrap();
        assert!(!public.contains("company.example"));
        let local = serde_json::to_string(&work).unwrap();
        for secret in ["user_work", "employee@", "secret"] {
            assert!(!local.contains(secret));
        }
    }

    #[test]
    fn extracts_user_id_from_jwt_sub() {
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(br#"{"sub":"auth0|user_01ABC","exp":1}"#);
        let token = format!("eyJhbGciOiJIUzI1NiJ9.{payload}.sig");
        let sub = jwt_sub(&token).unwrap();
        assert_eq!(user_id_from_auth_id(&sub).as_deref(), Some("user_01ABC"));
        assert!(jwt_sub("cursor-opaque-token").is_none());
        assert!(user_id_from_auth_id("auth0|").is_none());
    }

    #[test]
    fn reads_session_from_state_db_with_opaque_token() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.vscdb");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            r#"CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB);
               INSERT INTO ItemTable VALUES ('cursorAuth/accessToken', 'opaque-token');
               INSERT INTO ItemTable VALUES ('cursorAuth/cachedScopedProfile', '{"authId":"auth0|user_42","displayName":"x"}');
               INSERT INTO ItemTable VALUES ('cursorAuth/stripeMembershipType', 'pro');"#,
        )
        .unwrap();
        drop(conn);
        let s = load_session(&path).unwrap();
        assert_eq!(s.user_id, "user_42");
        assert_eq!(s.token, "opaque-token");
        assert_eq!(s.membership.as_deref(), Some("pro"));
    }

    #[test]
    fn parses_summary_and_cycle_dates() {
        let raw = r#"{"billingCycleStart":"2026-11-15T00:00:00.000Z","billingCycleEnd":"2026-12-15T00:00:00.000Z","membershipType":"pro","limitType":"user","individualUsage":{"plan":{"enabled":true,"used":1234,"limit":2000,"remaining":766,"totalPercentUsed":61.7},"onDemand":{"enabled":false,"used":0,"limit":null,"remaining":null}}}"#;
        let s: Summary = serde_json::from_str(raw).unwrap();
        assert_eq!(
            cycle_time(s.billing_cycle_end.as_ref())
                .unwrap()
                .to_rfc3339(),
            "2026-12-15T00:00:00+00:00"
        );
        assert_eq!(
            cycle_time(Some(&serde_json::json!(1765756800000i64)))
                .unwrap()
                .timestamp(),
            1765756800
        );
        assert_eq!(plan(s.membership_type.as_deref()).name, "Cursor Pro");
        assert_eq!(
            s.individual_usage.unwrap().plan.unwrap().total_percent_used,
            Some(61.7)
        );
    }
}
