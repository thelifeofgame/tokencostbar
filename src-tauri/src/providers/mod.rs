//! Live quota collectors. Each provider reuses credentials the user's own CLI,
//! IDE or browser already stored locally (or an API key the user entered);
//! tokens are sent only to that provider's API and are never refreshed,
//! rewritten or logged by TokenBar.

mod amp;
mod anthropic_api;
mod antigravity;
mod augment;
pub(crate) mod claude;
mod copilot;
mod cursor;
mod factory;
mod gemini;
mod generic;
mod grok;
mod jetbrains;
mod kiro;
mod openai;
mod openai_api;
mod openrouter;
mod sub2api;
mod warp;
mod windsurf;
mod zed;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};

pub use claude::{
    oauth_reset_auth as claude_oauth_reset_auth, redeem_reset as claude_redeem_reset, ResetAuth,
};
pub(crate) use cursor::selected_source as cursor_source;
pub use generic::{
    fetch as generic_fetch, templates as custom_templates, GenericSpec, SUB2API_BAR_CONFIG,
};
pub use openai::redeem_reset as codex_redeem_reset;

use crate::catalog;
use crate::prefs::Prefs;
use crate::schema::{
    BillingType, DataMode, ProviderSnapshot, ProviderStatus, QuotaWindow, WindowId, WindowUnit,
};
use crate::usage::CodexRateLimitSample;

/// A labelled value shown under a provider (balances, spend, plan facts) that
/// has no place in the v1 quota-window contract.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Detail {
    pub label: String,
    pub value: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DailySpend {
    /// Local calendar date, "YYYY-MM-DD".
    pub date: String,
    pub cost_usd: f64,
    pub requests: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ModelSpend {
    pub model: String,
    pub cost_usd: f64,
    pub requests: u64,
}

/// One provider account as the app sees it. `snap` is the v1 contract view.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ProviderEntry {
    /// Catalog key ("claude", "windsurf", "custom:my-proxy", ...).
    pub key: String,
    /// Extra account label; `None` for the primary account.
    pub account: Option<String>,
    #[serde(flatten)]
    pub snap: ProviderSnapshot,
    pub details: Vec<Detail>,
    /// Local source information only. The v1 snapshot carries no account identifiers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor_session: Option<cursor::CursorSession>,
    /// Selected Grok browser id or "cli". Never contains login data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grok_source: Option<String>,
    /// Prepaid balance in USD, for balance-only providers (gateways, credits).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub balance_usd: Option<f64>,
    /// Provider-reported daily spend (gateways that keep their own ledger).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub daily_spend: Vec<DailySpend>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub top_models: Vec<ModelSpend>,
    /// Banked quota resets the user can spend early (Codex).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_credits: Option<ResetCredits>,
}

/// What spending a banked reset did, the same words for every provider.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResetOutcome {
    Reset,
    /// Usage isn't limited yet; nothing was spent.
    NotNeeded,
    NoneLeft,
    AlreadyUsed,
    /// Too soon after the last reset.
    Cooldown,
    Unavailable,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ResetCredits {
    pub available: u32,
    /// When the soonest-expiring one lapses (RFC 3339).
    pub expires_at: Option<String>,
}

impl ProviderEntry {
    pub fn new(key: &str, snap: ProviderSnapshot) -> Self {
        ProviderEntry {
            key: key.to_string(),
            account: None,
            snap,
            details: Vec::new(),
            cursor_session: None,
            grok_source: None,
            balance_usd: None,
            daily_spend: Vec::new(),
            top_models: Vec::new(),
            reset_credits: None,
        }
    }

    pub fn account(mut self, account: Option<Arc<str>>) -> Self {
        self.account = account.map(|a| a.to_string());
        self
    }

    pub fn detail(mut self, label: &str, value: impl Into<String>) -> Self {
        self.details.push(Detail {
            label: label.into(),
            value: value.into(),
        });
        self
    }

    /// Stable identity across refreshes: key plus account.
    pub fn id(&self) -> String {
        match &self.account {
            Some(a) => format!("{}@{a}", self.key),
            None => self.key.clone(),
        }
    }

    /// Separate quota history without changing the primary entry's tray or bridge id.
    pub fn quota_account(&self) -> &str {
        self.cursor_session
            .as_ref()
            .map(|s| s.history_key.as_str())
            .or(self.grok_source.as_deref())
            .or(self.account.as_deref())
            .unwrap_or_default()
    }
}

/// Reads session cookies for a provider: a pasted header from the keychain,
/// or (only when the user opted in) the cookie store of a local browser.
pub type CookieSource = dyn Fn(&str, &[&str]) -> Option<String> + Send + Sync;

pub struct CollectContext<'a> {
    pub http: &'a reqwest::Client,
    pub now: DateTime<Utc>,
    /// Providers whose local CLI log directory exists.
    pub detected_logs: &'a HashSet<&'static str>,
    pub codex_rate_limits: Option<&'a CodexRateLimitSample>,
    /// Keychain secrets (API keys, pasted cookies) loaded for this refresh.
    pub secrets: &'a HashMap<String, String>,
    pub claude_credentials: Option<&'a str>,
    pub prefs: &'a Prefs,
    pub cookies: &'a CookieSource,
}

impl CollectContext<'_> {
    pub fn secret(&self, name: &str) -> Option<&str> {
        self.secrets
            .get(name)
            .map(String::as_str)
            .filter(|s| !s.is_empty())
    }

    /// API key from the keychain, else from the conventional environment variable.
    pub fn api_key(&self, secret: &str, env: &[&str]) -> Option<String> {
        self.secret(secret).map(str::to_string).or_else(|| {
            env.iter()
                .filter_map(|v| std::env::var(v).ok())
                .find(|v| !v.trim().is_empty())
        })
    }

    /// `Cookie:` header for `key`, from a pasted header or an opted-in browser.
    pub async fn cookie_header(&self, key: &str, domains: &[&str]) -> Option<String> {
        if let Some(manual) = self.secret(&catalog::cookie_secret(key)) {
            return Some(manual.to_string());
        }
        self.browser_cookie_header(key, domains).await
    }

    pub async fn browser_cookie_header(&self, key: &str, domains: &[&str]) -> Option<String> {
        self.prefs.cookie_browser(key)?;
        let cookies = self.cookies;
        let key = key.to_string();
        let domains: Vec<String> = domains.iter().map(|d| d.to_string()).collect();
        // Cookie stores are files (and on macOS a Keychain lookup): keep them off the async runtime.
        tokio::task::block_in_place(|| {
            let refs: Vec<&str> = domains.iter().map(String::as_str).collect();
            cookies(&key, &refs)
        })
    }
}

#[async_trait]
pub trait ProviderCollector: Send + Sync {
    fn key(&self) -> &'static str;

    /// Empty when the provider is not present on this machine at all
    /// (no credentials, no local logs, nothing configured).
    async fn collect(&self, ctx: &CollectContext<'_>) -> Vec<ProviderEntry>;
}

pub fn all() -> Vec<Box<dyn ProviderCollector>> {
    vec![
        Box::new(claude::Claude),
        Box::new(openai::Codex),
        Box::new(grok::Grok),
        Box::new(cursor::Cursor),
        Box::new(copilot::Copilot),
        Box::new(gemini::Gemini),
        Box::new(antigravity::Antigravity),
        Box::new(windsurf::Windsurf),
        Box::new(kiro::Kiro),
        Box::new(jetbrains::JetBrains),
        Box::new(amp::Amp),
        Box::new(factory::Factory),
        Box::new(augment::Augment),
        Box::new(zed::Zed),
        Box::new(warp::Warp),
        Box::new(openrouter::OpenRouter),
        Box::new(openai_api::OpenAiApi),
        Box::new(anthropic_api::AnthropicApi),
        Box::new(generic::Generic),
    ]
}

/// Plan facts shared by every snapshot a provider emits.
pub struct Plan {
    pub name: String,
    pub billing: BillingType,
    pub monthly_usd: Option<f64>,
}

impl Plan {
    pub fn subscription(name: &str, monthly_usd: Option<f64>) -> Self {
        Plan {
            name: name.into(),
            billing: BillingType::Subscription,
            monthly_usd,
        }
    }

    pub fn api(name: &str, billing: BillingType) -> Self {
        Plan {
            name: name.into(),
            billing,
            monthly_usd: None,
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn snapshot(
    key: &str,
    plan: Plan,
    mode: DataMode,
    status: ProviderStatus,
    message: Option<String>,
    now: DateTime<Utc>,
    windows: Vec<QuotaWindow>,
) -> ProviderSnapshot {
    ProviderSnapshot {
        provider_id: catalog::v1_id(key),
        display_name: catalog::display_name(key),
        plan_name: plan.name,
        billing_type: plan.billing,
        monthly_price_usd: plan.monthly_usd,
        data_mode: mode,
        status,
        status_message: message,
        updated_at: iso(now),
        windows,
        extra_credits_usd: None,
    }
}

pub fn ok(
    key: &str,
    plan: Plan,
    mode: DataMode,
    now: DateTime<Utc>,
    windows: Vec<QuotaWindow>,
) -> ProviderEntry {
    ProviderEntry::new(
        key,
        snapshot(key, plan, mode, ProviderStatus::Ok, None, now, windows),
    )
}

/// Entry for a provider whose tool is installed but has no usable credentials.
pub fn needs_auth(key: &str, plan: Plan, now: DateTime<Utc>, message: &str) -> ProviderEntry {
    ProviderEntry::new(
        key,
        snapshot(
            key,
            plan,
            DataMode::LocalLogsOnly,
            ProviderStatus::AuthRequired,
            Some(message.into()),
            now,
            vec![],
        ),
    )
}

/// Entry for a failed fetch; the core keeps the last good windows around it.
pub fn failed(
    key: &str,
    plan: Plan,
    mode: DataMode,
    now: DateTime<Utc>,
    e: &FetchError,
) -> ProviderEntry {
    ProviderEntry::new(
        key,
        snapshot(key, plan, mode, e.status(), Some(e.message()), now, vec![]),
    )
}

pub fn iso(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

pub fn parse_time(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|d| d.with_timezone(&Utc))
}

pub fn from_epoch(secs: i64) -> Option<DateTime<Utc>> {
    DateTime::from_timestamp(secs, 0)
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

pub fn usd(v: f64) -> String {
    if v.abs() >= 1000.0 {
        format!("${:.0}", v)
    } else {
        format!("${:.2}", v)
    }
}

pub struct WindowSpec {
    pub id: WindowId,
    pub label: String,
    pub duration_secs: Option<u64>,
    pub used_percent: f64,
    pub resets_at: Option<DateTime<Utc>>,
    pub used_value: Option<f64>,
    pub limit_value: Option<f64>,
    pub unit: Option<WindowUnit>,
}

impl WindowSpec {
    pub fn percent(
        id: WindowId,
        label: &str,
        duration_secs: Option<u64>,
        used: f64,
        resets_at: Option<DateTime<Utc>>,
    ) -> Self {
        WindowSpec {
            id,
            label: label.into(),
            duration_secs,
            used_percent: used,
            resets_at,
            used_value: None,
            limit_value: None,
            unit: Some(WindowUnit::Percent),
        }
    }

    /// A window measured in absolute units; the percentage is derived.
    pub fn amount(
        id: WindowId,
        label: &str,
        duration_secs: Option<u64>,
        used: f64,
        limit: f64,
        unit: WindowUnit,
        resets_at: Option<DateTime<Utc>>,
    ) -> Self {
        let pct = if limit > 0.0 {
            used / limit * 100.0
        } else {
            0.0
        };
        WindowSpec {
            id,
            label: label.into(),
            duration_secs,
            used_percent: pct,
            resets_at,
            used_value: Some(round2(used)),
            limit_value: Some(round2(limit)),
            unit: Some(unit),
        }
    }

    pub fn build(self, now: DateTime<Utc>) -> QuotaWindow {
        let used = round2(self.used_percent.clamp(0.0, 100.0));
        QuotaWindow {
            window_id: self.id,
            label: self.label,
            duration_seconds: self.duration_secs,
            used_percent: used,
            remaining_percent: round2(100.0 - used),
            used_value: self.used_value,
            limit_value: self.limit_value,
            unit: self.unit,
            resets_at: self.resets_at.map(iso),
            pace_ratio: pace_ratio(used, self.duration_secs, self.resets_at, now),
        }
    }
}

/// Share of quota used divided by share of the window elapsed.
/// 1.0 = on track to land exactly at 100% on reset; >1 = burning faster.
pub fn pace_ratio(
    used_percent: f64,
    duration: Option<u64>,
    resets_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<f64> {
    let duration = duration? as f64;
    let remaining = (resets_at? - now).num_seconds() as f64;
    let elapsed = (duration - remaining).clamp(0.0, duration) / duration;
    if elapsed < 0.05 {
        return None; // too early in the window to say anything useful
    }
    Some(round2(used_percent / 100.0 / elapsed))
}

#[derive(Debug)]
pub enum FetchError {
    Auth(String),
    RateLimited,
    Other(String),
}

impl FetchError {
    pub fn from_status(code: StatusCode, what: &str) -> Self {
        match code {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                FetchError::Auth(format!("{what}: sign-in expired ({code})"))
            }
            StatusCode::TOO_MANY_REQUESTS => FetchError::RateLimited,
            _ => FetchError::Other(format!("{what}: HTTP {code}")),
        }
    }

    pub fn status(&self) -> ProviderStatus {
        match self {
            FetchError::Auth(_) => ProviderStatus::AuthRequired,
            FetchError::RateLimited => ProviderStatus::RateLimited,
            FetchError::Other(_) => ProviderStatus::Error,
        }
    }

    pub fn message(&self) -> String {
        match self {
            FetchError::Auth(m) | FetchError::Other(m) => m.clone(),
            FetchError::RateLimited => "Provider rate-limited the usage request; will retry".into(),
        }
    }
}

impl From<reqwest::Error> for FetchError {
    fn from(e: reqwest::Error) -> Self {
        match e.status() {
            Some(code) => FetchError::from_status(code, "request failed"),
            None if e.is_decode() => FetchError::Other("unexpected response format".into()),
            None => FetchError::Other("network unavailable".into()),
        }
    }
}

/// GET/POST helper: maps HTTP failures to `FetchError` and decodes JSON.
pub async fn send_json<T: serde::de::DeserializeOwned>(
    req: reqwest::RequestBuilder,
    what: &str,
) -> Result<T, FetchError> {
    let resp = req.send().await?;
    let code = resp.status();
    if !code.is_success() {
        if code == StatusCode::FORBIDDEN {
            let headers = resp.headers().clone();
            let body = resp.text().await.unwrap_or_default();
            if bot_check(&headers, &body) {
                return Err(FetchError::Other(format!(
                    "{what}: the site's bot check turned TokenBar's request away. This isn't a sign-in problem; it usually clears later"
                )));
            }
        }
        return Err(FetchError::from_status(code, what));
    }
    Ok(resp.json::<T>().await?)
}

/// A 403 from a site's bot protection (Vercel, Cloudflare) rather than from
/// the account: signing in again wouldn't help, so it mustn't read as one.
fn bot_check(headers: &reqwest::header::HeaderMap, body: &str) -> bool {
    headers.contains_key("x-vercel-mitigated")
        || headers.contains_key("cf-mitigated")
        || [
            "Vercel Security Checkpoint",
            "challenge-platform",
            "Just a moment...",
        ]
        .iter()
        .any(|m| body.contains(m))
}

pub fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_default()
}

pub fn read_json_file<T: serde::de::DeserializeOwned>(path: &std::path::Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// Runs a local CLI with a deadline; `None` when it is missing, fails or hangs.
/// Browser launches are disabled so a signed-out CLI can't pop a login page.
pub async fn run_cli(program: &str, args: &[&str], timeout: Duration) -> Option<String> {
    let mut cmd = tokio::process::Command::new(program);
    cmd.args(args)
        .env(
            "BROWSER",
            if cfg!(windows) {
                "rem"
            } else {
                "/usr/bin/false"
            },
        )
        .env("NO_COLOR", "1")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = tokio::time::timeout(timeout, cmd.output())
        .await
        .ok()?
        .ok()?;
    if !out.status.success() {
        log::debug!("{program} exited with {}", out.status);
        return None;
    }
    String::from_utf8(out.stdout).ok()
}

/// Finds an executable on PATH (already extended for GUI launches).
pub fn find_program(name: &str) -> Option<PathBuf> {
    let exts: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd", ".bat", ""]
    } else {
        &[""]
    };
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths).find_map(|dir| {
            exts.iter()
                .map(|ext| dir.join(format!("{name}{ext}")))
                .find(|p| p.is_file())
        })
    })
}

/// Strips ANSI escape sequences from CLI output.
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.peek() {
            Some('[') => {
                chars.next();
                for n in chars.by_ref() {
                    if n.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            Some(']') => {
                for n in chars.by_ref() {
                    if n == '\u{7}' {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// Opens a SQLite file read-only without touching its WAL (the owning app may hold it).
pub fn open_sqlite_ro(path: &std::path::Path) -> Option<rusqlite::Connection> {
    rusqlite::Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()
}

/// Reads `ItemTable[key]` from a VS Code–style `state.vscdb`.
pub async fn vscdb_value(path: PathBuf, key: &'static str) -> Option<String> {
    tokio::task::spawn_blocking(move || {
        let conn = open_sqlite_ro(&path)?;
        conn.query_row("SELECT value FROM ItemTable WHERE key = ?1", [key], |r| {
            r.get::<_, String>(0)
        })
        .ok()
    })
    .await
    .ok()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration as CDuration;

    #[test]
    fn bot_checks_are_told_apart_from_expired_sign_ins() {
        use reqwest::header::{HeaderMap, HeaderValue};
        let none = HeaderMap::new();
        let page = r#"<!DOCTYPE html><html><head><title>Vercel Security Checkpoint</title>"#;
        assert!(bot_check(&none, page));
        let mut vercel = HeaderMap::new();
        vercel.insert("x-vercel-mitigated", HeaderValue::from_static("challenge"));
        assert!(bot_check(&vercel, ""));
        assert!(!bot_check(&none, r#"{"error":"not_authenticated"}"#));
    }

    #[test]
    fn pace_ratio_compares_usage_to_elapsed_time() {
        let now = Utc::now();
        // Half of a 5h window elapsed.
        let resets = now + CDuration::seconds(9000);
        assert_eq!(pace_ratio(50.0, Some(18000), Some(resets), now), Some(1.0));
        assert_eq!(pace_ratio(75.0, Some(18000), Some(resets), now), Some(1.5));
        // Too early in the window.
        assert_eq!(
            pace_ratio(3.0, Some(18000), Some(now + CDuration::seconds(17900)), now),
            None
        );
        assert_eq!(pace_ratio(30.0, None, Some(resets), now), None);
        assert_eq!(pace_ratio(30.0, Some(18000), None, now), None);
    }

    #[test]
    fn window_clamps_and_derives_remaining() {
        let now = Utc::now();
        let w =
            WindowSpec::percent(WindowId::Weekly, "Weekly", Some(604800), 112.0, None).build(now);
        assert_eq!(w.used_percent, 100.0);
        assert_eq!(w.remaining_percent, 0.0);
        let w = WindowSpec::percent(WindowId::Session5h, "5-hour", Some(18000), 33.333, None)
            .build(now);
        assert_eq!(w.used_percent + w.remaining_percent, 100.0);
        let a = WindowSpec::amount(
            WindowId::Monthly,
            "Credits",
            None,
            25.0,
            200.0,
            WindowUnit::Credits,
            None,
        )
        .build(now);
        assert_eq!(a.used_percent, 12.5);
        assert_eq!(a.limit_value, Some(200.0));
    }

    #[test]
    fn strips_ansi_sequences() {
        assert_eq!(strip_ansi("\u{1b}[1;32mKIRO\u{1b}[0m 25%"), "KIRO 25%");
        assert_eq!(strip_ansi("a\u{1b}]0;title\u{7}b"), "ab");
    }
}
