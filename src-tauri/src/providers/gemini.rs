//! Gemini CLI (Code Assist) daily request quota via the Gemini CLI OAuth
//! login in `~/.gemini/oauth_creds.json`.

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::json;

use super::{
    home, needs_auth, parse_time, read_json_file, send_json, snapshot, CollectContext, Plan,
    ProviderCollector, ProviderEntry, WindowSpec,
};
use crate::schema::{BillingType, DataMode, ProviderSnapshot, ProviderStatus, WindowId};

const LOAD_URL: &str = "https://cloudcode-pa.googleapis.com/v1internal:loadCodeAssist";
const QUOTA_URL: &str = "https://cloudcode-pa.googleapis.com/v1internal:retrieveUserQuota";
const KEY: &str = "gemini";

pub struct Gemini;

#[derive(Deserialize)]
struct Creds {
    access_token: Option<String>,
    /// Epoch milliseconds.
    expiry_date: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoadResp {
    current_tier: Option<Tier>,
    cloudaicompanion_project: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct Tier {
    id: Option<String>,
    name: Option<String>,
}

#[derive(Deserialize)]
struct QuotaResp {
    #[serde(default)]
    buckets: Vec<Bucket>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Bucket {
    remaining_fraction: Option<f64>,
    reset_time: Option<String>,
    model_id: Option<String>,
}

fn plan(tier: Option<&Tier>) -> Plan {
    match tier.and_then(|t| t.id.as_deref()) {
        Some("free-tier") => Plan {
            name: "Gemini Code Assist (free)".into(),
            billing: BillingType::Free,
            monthly_usd: Some(0.0),
        },
        _ => Plan {
            name: tier
                .and_then(|t| t.name.clone())
                .unwrap_or_else(|| "Gemini Code Assist".into()),
            billing: BillingType::Subscription,
            monthly_usd: None,
        },
    }
}

fn project_id(v: Option<&serde_json::Value>) -> Option<String> {
    match v? {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Object(o) => o.get("id")?.as_str().map(str::to_string),
        _ => None,
    }
}

/// The most constrained model bucket drives the daily window.
fn tightest(buckets: &[Bucket]) -> Option<&Bucket> {
    buckets
        .iter()
        .filter(|b| b.remaining_fraction.is_some())
        .min_by(|a, b| {
            a.remaining_fraction
                .partial_cmp(&b.remaining_fraction)
                .unwrap_or(std::cmp::Ordering::Equal)
        })
}

impl Gemini {
    async fn collect_one(&self, ctx: &CollectContext<'_>) -> Option<ProviderSnapshot> {
        let id = KEY;
        let creds = read_json_file::<Creds>(&home().join(".gemini").join("oauth_creds.json"));
        let token = creds
            .as_ref()
            .and_then(|c| c.access_token.clone())
            .filter(|t| !t.is_empty());
        let Some(token) = token else {
            return ctx.detected_logs.contains(id).then(|| {
                needs_auth(
                    id,
                    plan(None),
                    ctx.now,
                    "Run `gemini` and sign in with Google to see quota",
                )
                .snap
            });
        };
        if creds
            .and_then(|c| c.expiry_date)
            .is_some_and(|ms| ms <= ctx.now.timestamp_millis())
        {
            let msg = "Gemini CLI login expired — run `gemini` once to refresh it";
            return Some(snapshot(
                id,
                plan(None),
                DataMode::LiveOauth,
                ProviderStatus::AuthRequired,
                Some(msg.into()),
                ctx.now,
                vec![],
            ));
        }

        let body = json!({"metadata": {"ideType": "IDE_UNSPECIFIED", "platform": "PLATFORM_UNSPECIFIED", "pluginType": "GEMINI"}});
        let load = match send_json::<LoadResp>(
            ctx.http.post(LOAD_URL).bearer_auth(&token).json(&body),
            "Gemini tier",
        )
        .await
        {
            Ok(l) => l,
            Err(e) => {
                return Some(snapshot(
                    id,
                    plan(None),
                    DataMode::LiveOauth,
                    e.status(),
                    Some(e.message()),
                    ctx.now,
                    vec![],
                ))
            }
        };
        let plan = plan(load.current_tier.as_ref());
        let project = project_id(load.cloudaicompanion_project.as_ref())
            .or_else(|| std::env::var("GOOGLE_CLOUD_PROJECT").ok());
        let quota_req = ctx
            .http
            .post(QUOTA_URL)
            .bearer_auth(&token)
            .json(&json!({ "project": project }));
        let quota = match send_json::<QuotaResp>(quota_req, "Gemini quota").await {
            Ok(q) => q,
            Err(e) => {
                return Some(snapshot(
                    id,
                    plan,
                    DataMode::LiveOauth,
                    e.status(),
                    Some(e.message()),
                    ctx.now,
                    vec![],
                ))
            }
        };

        let windows = tightest(&quota.buckets)
            .map(|b| {
                let label = match &b.model_id {
                    Some(m) => format!("Daily · {m}"),
                    None => "Daily".into(),
                };
                let used = (1.0 - b.remaining_fraction.unwrap_or(1.0)) * 100.0;
                let resets = b.reset_time.as_deref().and_then(parse_time);
                WindowSpec::percent(WindowId::Daily, &label, Some(86_400), used, resets)
                    .build(ctx.now)
            })
            .into_iter()
            .collect();
        Some(snapshot(
            id,
            plan,
            DataMode::LiveOauth,
            ProviderStatus::Ok,
            None,
            ctx.now,
            windows,
        ))
    }
}

#[async_trait]
impl ProviderCollector for Gemini {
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
    fn picks_most_constrained_bucket() {
        let q: QuotaResp = serde_json::from_str(
            r#"{"buckets":[{"remainingFraction":0.9,"resetTime":"2026-12-02T00:00:00Z","modelId":"gemini-2.5-flash","tokenType":"REQUESTS"},{"remainingFraction":0.4,"resetTime":"2026-12-02T00:00:00Z","modelId":"gemini-2.5-pro","tokenType":"REQUESTS"}]}"#,
        )
        .unwrap();
        assert_eq!(
            tightest(&q.buckets).unwrap().model_id.as_deref(),
            Some("gemini-2.5-pro")
        );
        assert_eq!(
            project_id(Some(&json!({"id": "p-1"}))).as_deref(),
            Some("p-1")
        );
        assert_eq!(
            plan(Some(&Tier {
                id: Some("free-tier".into()),
                name: None
            }))
            .billing,
            BillingType::Free
        );
    }
}
