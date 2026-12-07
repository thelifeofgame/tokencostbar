//! GitHub Copilot premium-request quota. Reuses the OAuth token a Copilot
//! editor plugin already saved (`github-copilot/apps.json|hosts.json`), then
//! falls back to the GitHub CLI (`gh auth token`).

use std::collections::HashMap;
use std::path::PathBuf;

use async_trait::async_trait;
use chrono::{DateTime, Months, NaiveDate, Utc};
use serde::Deserialize;

use super::{
    home, parse_time, read_json_file, send_json, snapshot, CollectContext, FetchError, Plan,
    ProviderCollector, ProviderEntry, WindowSpec,
};
use crate::schema::{
    BillingType, DataMode, ProviderSnapshot, ProviderStatus, WindowId, WindowUnit,
};

const USER_URL: &str = "https://api.github.com/copilot_internal/user";
const KEY: &str = "copilot";

pub struct Copilot;

#[derive(Deserialize)]
struct HostEntry {
    oauth_token: Option<String>,
}

#[derive(Deserialize)]
struct CopilotUser {
    copilot_plan: Option<String>,
    quota_reset_date: Option<String>,
    quota_reset_date_utc: Option<String>,
    quota_snapshots: Option<Snapshots>,
}

#[derive(Deserialize)]
struct Snapshots {
    premium_interactions: Option<Quota>,
    chat: Option<Quota>,
}

#[derive(Deserialize)]
struct Quota {
    entitlement: Option<f64>,
    remaining: Option<f64>,
    percent_remaining: Option<f64>,
    unlimited: Option<bool>,
}

fn plan(copilot_plan: Option<&str>) -> Plan {
    let (name, billing, price) = match copilot_plan.map(str::to_ascii_lowercase).as_deref() {
        Some("free") => ("Copilot Free", BillingType::Free, Some(0.0)),
        Some("individual") => ("Copilot Pro", BillingType::Subscription, Some(10.0)),
        Some("individual_pro") => ("Copilot Pro+", BillingType::Subscription, Some(39.0)),
        Some("business") => ("Copilot Business", BillingType::Subscription, Some(19.0)),
        Some("enterprise") => ("Copilot Enterprise", BillingType::Subscription, Some(39.0)),
        _ => ("Copilot", BillingType::Subscription, None),
    };
    Plan {
        name: name.into(),
        billing,
        monthly_usd: price,
    }
}

fn config_dirs() -> Vec<PathBuf> {
    let mut v = vec![home().join(".config").join("github-copilot")];
    if cfg!(target_os = "windows") {
        if let Some(local) = dirs::data_local_dir() {
            v.insert(0, local.join("github-copilot"));
        }
    }
    v
}

fn editor_token() -> Option<String> {
    for dir in config_dirs() {
        for file in ["apps.json", "hosts.json"] {
            let Some(map) = read_json_file::<HashMap<String, HostEntry>>(&dir.join(file)) else {
                continue;
            };
            let token = map
                .into_iter()
                .filter(|(host, _)| host == "github.com" || host.starts_with("github.com:"))
                .find_map(|(_, e)| e.oauth_token.filter(|t| !t.is_empty()));
            if token.is_some() {
                return token;
            }
        }
    }
    None
}

async fn gh_token() -> Option<String> {
    let mut cmd = tokio::process::Command::new("gh");
    cmd.args(["auth", "token", "--hostname", "github.com"])
        .kill_on_drop(true);
    let out = tokio::time::timeout(std::time::Duration::from_secs(5), cmd.output())
        .await
        .ok()?
        .ok()?;
    let t = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (out.status.success() && !t.is_empty()).then_some(t)
}

async fn fetch_user(ctx: &CollectContext<'_>, token: &str) -> Result<CopilotUser, FetchError> {
    let req = ctx
        .http
        .get(USER_URL)
        .header(reqwest::header::AUTHORIZATION, format!("token {token}"));
    send_json(req, "Copilot quota").await
}

fn reset_time(u: &CopilotUser) -> Option<DateTime<Utc>> {
    u.quota_reset_date_utc
        .as_deref()
        .and_then(parse_time)
        .or_else(|| {
            let d = NaiveDate::parse_from_str(u.quota_reset_date.as_deref()?, "%Y-%m-%d").ok()?;
            Some(d.and_hms_opt(0, 0, 0)?.and_utc())
        })
}

impl Copilot {
    async fn collect_one(&self, ctx: &CollectContext<'_>) -> Option<ProviderSnapshot> {
        let id = KEY;
        let editor_installed = config_dirs().iter().any(|d| d.is_dir());

        // Editor plugin tokens expire when the editor hasn't run for a while,
        // so a rejected one falls through to the GitHub CLI login.
        let mut outcome = None;
        if let Some(t) = editor_token() {
            outcome = Some((fetch_user(ctx, &t).await, DataMode::LiveOauth));
        }
        if !matches!(outcome, Some((Ok(_), _))) {
            if let Some(t) = gh_token().await {
                let r = fetch_user(ctx, &t).await;
                if r.is_ok() || outcome.is_none() {
                    outcome = Some((r, DataMode::LiveCli));
                }
            }
        }

        let (user, mode) = match outcome {
            Some((Ok(u), mode)) => (u, mode),
            None if editor_installed => {
                return Some(
                    super::needs_auth(
                        id,
                        plan(None),
                        ctx.now,
                        "Sign in to Copilot in your editor, or run `gh auth login`",
                    )
                    .snap,
                );
            }
            None => return None,
            // A plain `gh` login on an account without Copilot is not worth surfacing.
            Some((Err(_), DataMode::LiveCli)) if !editor_installed => return None,
            Some((Err(e), mode)) => {
                return Some(snapshot(
                    id,
                    plan(None),
                    mode,
                    e.status(),
                    Some(e.message()),
                    ctx.now,
                    vec![],
                ))
            }
        };

        let resets = reset_time(&user);
        let duration = resets.and_then(|r| {
            r.checked_sub_months(Months::new(1))
                .map(|s| (r - s).num_seconds() as u64)
        });
        let snaps = user.quota_snapshots.as_ref();
        let quota = [
            (
                "Premium requests",
                snaps.and_then(|s| s.premium_interactions.as_ref()),
            ),
            ("Chat messages", snaps.and_then(|s| s.chat.as_ref())),
        ]
        .into_iter()
        .find_map(|(label, q)| {
            q.filter(|q| q.unlimited != Some(true) && q.entitlement.is_some_and(|e| e > 0.0))
                .map(|q| (label, q))
        });

        let windows = quota
            .map(|(label, q)| {
                let limit = q.entitlement.unwrap_or(0.0);
                let remaining = q.remaining.unwrap_or(limit).max(0.0);
                let used_pct = q
                    .percent_remaining
                    .map(|p| 100.0 - p)
                    .unwrap_or(if limit > 0.0 {
                        (limit - remaining) / limit * 100.0
                    } else {
                        0.0
                    });
                WindowSpec {
                    id: WindowId::Monthly,
                    label: label.into(),
                    duration_secs: duration,
                    used_percent: used_pct,
                    resets_at: resets,
                    used_value: Some((limit - remaining).max(0.0)),
                    limit_value: Some(limit),
                    unit: Some(WindowUnit::Requests),
                }
                .build(ctx.now)
            })
            .into_iter()
            .collect();
        Some(snapshot(
            id,
            plan(user.copilot_plan.as_deref()),
            mode,
            ProviderStatus::Ok,
            None,
            ctx.now,
            windows,
        ))
    }
}

#[async_trait]
impl ProviderCollector for Copilot {
    fn key(&self) -> &'static str {
        KEY
    }

    async fn collect(&self, ctx: &CollectContext<'_>) -> Vec<ProviderEntry> {
        self.collect_one(ctx)
            .await
            .map(|s| ProviderEntry::new(KEY, s))
            .into_iter()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_quota_snapshot() {
        let raw = r#"{"copilot_plan":"individual","quota_reset_date":"2026-12-31","quota_snapshots":{"premium_interactions":{"entitlement":300,"remaining":210,"percent_remaining":70.0,"unlimited":false,"overage_count":0},"chat":{"unlimited":true},"completions":{"unlimited":true}}}"#;
        let u: CopilotUser = serde_json::from_str(raw).unwrap();
        assert_eq!(
            reset_time(&u).unwrap().to_rfc3339(),
            "2026-12-31T00:00:00+00:00"
        );
        assert_eq!(plan(u.copilot_plan.as_deref()).name, "Copilot Pro");
        let q = u.quota_snapshots.unwrap().premium_interactions.unwrap();
        assert_eq!(q.entitlement, Some(300.0));
    }
}
