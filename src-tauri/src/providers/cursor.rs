//! Cursor Pro/Pro+/Ultra via the session Cursor itself stores in
//! `<config>/Cursor/User/globalStorage/state.vscdb` (opened read-only).

use std::path::PathBuf;

use async_trait::async_trait;
use base64::Engine;
use chrono::{DateTime, Months, Utc};
use rusqlite::{types::Value, Connection, OpenFlags};
use serde::Deserialize;

use super::{
    failed, needs_auth, ok, parse_time, send_json, CollectContext, FetchError, Plan,
    ProviderCollector, ProviderEntry, WindowSpec,
};
use crate::schema::{BillingType, DataMode, ExtraCreditsUsd, WindowId, WindowUnit};

const KEY: &str = "cursor";
const SUMMARY_URL: &str = "https://cursor.com/api/usage-summary";

pub struct Cursor;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Summary {
    billing_cycle_start: Option<serde_json::Value>,
    billing_cycle_end: Option<serde_json::Value>,
    membership_type: Option<String>,
    individual_usage: Option<Individual>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Individual {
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
    let auth_id = jwt_sub(&token)
        .or_else(|| {
            let profile = read_item(&conn, "cursorAuth/cachedScopedProfile")?;
            let v: serde_json::Value = serde_json::from_str(&profile).ok()?;
            v.get("authId")?.as_str().map(str::to_string)
        })
        .or_else(|| read_item(&conn, "cursorAuth/stripeMembershipAuthId"))?;
    Some(Session {
        token,
        user_id: user_id_from_auth_id(&auth_id)?,
        membership: read_item(&conn, "cursorAuth/stripeMembershipType"),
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

fn entry_from(sum: Summary, membership: Option<&str>, now: DateTime<Utc>) -> ProviderEntry {
    let plan = plan(sum.membership_type.as_deref().or(membership));
    let end = cycle_time(sum.billing_cycle_end.as_ref());
    let start = cycle_time(sum.billing_cycle_start.as_ref())
        .or_else(|| end.and_then(|e| e.checked_sub_months(Months::new(1))));
    let duration = match (start, end) {
        (Some(s), Some(e)) if e > s => Some((e - s).num_seconds() as u64),
        _ => None,
    };

    let individual = sum.individual_usage;
    let mut windows = Vec::new();
    if let Some(p) = individual.as_ref().and_then(|i| i.plan.as_ref()) {
        let used = p.used.unwrap_or(0.0);
        let percent = p
            .total_percent_used
            .or_else(|| p.limit.filter(|l| *l > 0.0).map(|l| used / l * 100.0))
            .unwrap_or(0.0);
        windows.push(
            WindowSpec {
                id: WindowId::Monthly,
                label: "Monthly included usage".into(),
                duration_secs: duration,
                used_percent: percent,
                resets_at: end,
                used_value: Some(used / 100.0),
                limit_value: p.limit.map(|l| l / 100.0),
                unit: Some(WindowUnit::Usd),
            }
            .build(now),
        );
    }
    let mut e = ok(KEY, plan, DataMode::LiveCookie, now, windows);
    e.snap.extra_credits_usd = individual
        .and_then(|i| i.on_demand)
        .filter(|p| p.enabled == Some(true))
        .map(|p| ExtraCreditsUsd {
            used_usd: p.used.unwrap_or(0.0) / 100.0,
            remaining_usd: p.remaining.map(|c| c / 100.0),
            limit_usd: p.limit.map(|c| c / 100.0),
        });
    e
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
        let app_session = match db_path().filter(|p| p.is_file()) {
            Some(path) => tokio::task::spawn_blocking(move || load_session(&path))
                .await
                .ok()
                .flatten(),
            None => None,
        };
        let browser = ctx.prefs.cookie_browser(KEY);
        let browser_cookie = if browser.is_some() {
            ctx.browser_cookie_header(KEY, &["cursor.com"]).await
        } else {
            ctx.cookie_header(KEY, &["cursor.com"]).await
        };
        if app_session.is_none() && browser_cookie.is_none() {
            if browser.is_some() {
                return vec![needs_auth(
                    KEY,
                    plan(None),
                    ctx.now,
                    "Sign in at cursor.com in the selected browser to see plan usage",
                )];
            }
            return match db_path().filter(|p| p.is_file()) {
                Some(_) => vec![needs_auth(
                    KEY,
                    plan(None),
                    ctx.now,
                    "Sign in to the Cursor app to see plan usage",
                )],
                None => vec![],
            };
        }
        let membership = app_session.as_ref().and_then(|s| s.membership.clone());

        let mut browser_error = None;
        if let Some(cookie) = browser_cookie {
            match fetch_summary(ctx, &cookie, "Cursor browser session").await {
                Ok(sum) => return vec![entry_from(sum, None, ctx.now)],
                Err(e) => browser_error = Some(e),
            }
        }
        let mut app_error = None;
        if let Some(s) = &app_session {
            let cookie = format!("WorkosCursorSessionToken={}%3A%3A{}", s.user_id, s.token);
            match fetch_summary(ctx, &cookie, "Cursor desktop session").await {
                Ok(sum) => return vec![entry_from(sum, membership.as_deref(), ctx.now)],
                Err(e) => app_error = Some(e),
            }
        }
        let e = browser_error
            .or(app_error)
            .unwrap_or_else(|| FetchError::Other("Cursor usage unavailable".into()));
        vec![failed(
            KEY,
            plan(membership.as_deref()),
            DataMode::LiveCookie,
            ctx.now,
            &e,
        )]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
