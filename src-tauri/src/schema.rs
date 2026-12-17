//! `tokenbar-schema/v1` — the wire contract shared by the local HTTP bridge,
//! the exported `tokenbar-snapshot.json` and the TokenCosts web dashboard.
//! Field names and enum spellings here must match `src/types/tokenbar-schema.ts`.

use serde::{Deserialize, Serialize};

pub const SCHEMA_VERSION: &str = "tokenbar-schema/v1";
pub const APP_NAME: &str = "tokenbar-desktop";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderId {
    Claude,
    Openai,
    Grok,
    Cursor,
    Copilot,
    Gemini,
    Openrouter,
    AnthropicApi,
    OpenaiApi,
    Windsurf,
    Kiro,
    Antigravity,
    Deepseek,
    Glm,
    Kimi,
    Minimax,
    Custom,
}

impl ProviderId {
    pub fn as_str(self) -> &'static str {
        match self {
            ProviderId::Claude => "claude",
            ProviderId::Openai => "openai",
            ProviderId::Grok => "grok",
            ProviderId::Cursor => "cursor",
            ProviderId::Copilot => "copilot",
            ProviderId::Gemini => "gemini",
            ProviderId::Openrouter => "openrouter",
            ProviderId::AnthropicApi => "anthropic-api",
            ProviderId::OpenaiApi => "openai-api",
            ProviderId::Windsurf => "windsurf",
            ProviderId::Kiro => "kiro",
            ProviderId::Antigravity => "antigravity",
            ProviderId::Deepseek => "deepseek",
            ProviderId::Glm => "glm",
            ProviderId::Kimi => "kimi",
            ProviderId::Minimax => "minimax",
            ProviderId::Custom => "custom",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Macos,
    Windows,
    Linux,
}

impl Platform {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Platform::Macos
        } else if cfg!(target_os = "windows") {
            Platform::Windows
        } else {
            Platform::Linux
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BillingType {
    Subscription,
    ApiPrepaid,
    ApiPostpaid,
    Free,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DataMode {
    LiveOauth,
    LiveCli,
    LiveCookie,
    LiveApiKey,
    LocalLogsOnly,
    Manual,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProviderStatus {
    Ok,
    Stale,
    AuthRequired,
    RateLimited,
    Error,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowId {
    #[serde(rename = "session_5h")]
    Session5h,
    #[serde(rename = "weekly")]
    Weekly,
    #[serde(rename = "monthly")]
    Monthly,
    #[serde(rename = "daily")]
    Daily,
    #[serde(rename = "credits")]
    Credits,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum WindowUnit {
    Percent,
    Requests,
    Usd,
    Tokens,
    Credits,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Granularity {
    Hour,
    Day,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct TokenBarSnapshotV1 {
    pub schema_version: String,
    pub generated_at: String,
    pub source: SnapshotSource,
    pub providers: Vec<ProviderSnapshot>,
    pub usage_buckets: Vec<UsageBucket>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotSource {
    pub app: String,
    pub app_version: String,
    pub platform: Platform,
    pub device_id: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSnapshot {
    pub provider_id: ProviderId,
    pub display_name: String,
    pub plan_name: String,
    pub billing_type: BillingType,
    pub monthly_price_usd: Option<f64>,
    pub data_mode: DataMode,
    pub status: ProviderStatus,
    pub status_message: Option<String>,
    pub updated_at: String,
    pub windows: Vec<QuotaWindow>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub extra_credits_usd: Option<ExtraCreditsUsd>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct QuotaWindow {
    pub window_id: WindowId,
    pub label: String,
    pub duration_seconds: Option<u64>,
    pub used_percent: f64,
    pub remaining_percent: f64,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub used_value: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub limit_value: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub unit: Option<WindowUnit>,
    pub resets_at: Option<String>,
    pub pace_ratio: Option<f64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ExtraCreditsUsd {
    pub used_usd: f64,
    pub remaining_usd: Option<f64>,
    pub limit_usd: Option<f64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UsageBucket {
    pub bucket_start: String,
    pub granularity: Granularity,
    pub provider_id: String,
    pub model_id: String,
    pub requests: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub reasoning_tokens: u64,
    pub estimated_api_cost_usd: Option<f64>,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct HealthV1 {
    pub ok: bool,
    pub app: &'static str,
    pub version: &'static str,
    pub schema_version: &'static str,
    pub platform: Platform,
}

impl HealthV1 {
    pub fn current() -> Self {
        HealthV1 {
            ok: true,
            app: APP_NAME,
            version: APP_VERSION,
            schema_version: SCHEMA_VERSION,
            platform: Platform::current(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn enums_use_contract_spellings() {
        assert_eq!(json!(ProviderId::AnthropicApi), json!("anthropic-api"));
        assert_eq!(json!(ProviderId::OpenaiApi), json!("openai-api"));
        assert_eq!(json!(ProviderId::Openrouter), json!("openrouter"));
        assert_eq!(json!(WindowId::Session5h), json!("session_5h"));
        assert_eq!(json!(DataMode::LocalLogsOnly), json!("local_logs_only"));
        assert_eq!(json!(DataMode::LiveApiKey), json!("live_api_key"));
        assert_eq!(json!(ProviderStatus::AuthRequired), json!("auth_required"));
        assert_eq!(json!(BillingType::ApiPrepaid), json!("api_prepaid"));
        assert_eq!(json!(Platform::Macos), json!("macos"));
        assert_eq!(json!(Granularity::Hour), json!("hour"));
        assert_eq!(json!(WindowUnit::Usd), json!("usd"));
        for id in [
            ProviderId::Claude,
            ProviderId::Openai,
            ProviderId::Grok,
            ProviderId::Antigravity,
            ProviderId::Minimax,
            ProviderId::Custom,
        ] {
            assert_eq!(json!(id), json!(id.as_str()));
        }
    }

    #[test]
    fn health_matches_contract() {
        let v = serde_json::to_value(HealthV1::current()).unwrap();
        assert_eq!(v["ok"], json!(true));
        assert_eq!(v["app"], json!("tokenbar-desktop"));
        assert_eq!(v["version"], json!(env!("CARGO_PKG_VERSION")));
        assert_eq!(v["schemaVersion"], json!("tokenbar-schema/v1"));
        assert!(matches!(
            v["platform"].as_str(),
            Some("macos" | "windows" | "linux")
        ));
        assert_eq!(v.as_object().unwrap().len(), 5);
    }

    #[test]
    fn provider_omits_absent_optional_fields_and_keeps_nullable_ones() {
        let p = ProviderSnapshot {
            provider_id: ProviderId::Claude,
            display_name: "Claude".into(),
            plan_name: "Claude Max 20x".into(),
            billing_type: BillingType::Subscription,
            monthly_price_usd: None,
            data_mode: DataMode::LiveOauth,
            status: ProviderStatus::Ok,
            status_message: None,
            updated_at: "2026-12-01T00:00:00Z".into(),
            windows: vec![QuotaWindow {
                window_id: WindowId::Session5h,
                label: "5-hour".into(),
                duration_seconds: Some(18000),
                used_percent: 40.0,
                remaining_percent: 60.0,
                used_value: None,
                limit_value: None,
                unit: None,
                resets_at: None,
                pace_ratio: None,
            }],
            extra_credits_usd: None,
        };
        let v = serde_json::to_value(&p).unwrap();
        let o = v.as_object().unwrap();
        assert!(o.contains_key("monthlyPriceUsd") && v["monthlyPriceUsd"].is_null());
        assert!(o.contains_key("statusMessage"));
        assert!(!o.contains_key("extraCreditsUsd"));
        let w = v["windows"][0].as_object().unwrap();
        assert!(w["resetsAt"].is_null() && w["paceRatio"].is_null());
        assert!(!w.contains_key("unit") && !w.contains_key("usedValue"));
        assert_eq!(w["windowId"], json!("session_5h"));
        assert_eq!(w["durationSeconds"], json!(18000));
    }
}
