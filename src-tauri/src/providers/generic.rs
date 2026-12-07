//! User-declared balance providers: a URL, how to authenticate, and where the
//! numbers sit in the JSON reply. Covers the long tail of services that only
//! expose "how much is left" without a dedicated collector.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    failed, ok, usd, CollectContext, FetchError, Plan, ProviderCollector, ProviderEntry, WindowSpec,
};
use crate::schema::{BillingType, DataMode, WindowId, WindowUnit};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct GenericSpec {
    /// Slug, unique among custom providers; the provider key is `custom:<id>`.
    pub id: String,
    pub name: String,
    pub url: String,
    /// "GET" or "POST".
    pub method: String,
    /// "bearer", "none", or "header:<Header-Name>" (key sent as that header).
    pub auth: String,
    pub body: Option<String>,
    /// Dotted paths into the JSON reply, e.g. "data.total_credits" or "items.0.balance".
    pub balance_path: Option<String>,
    pub used_path: Option<String>,
    pub limit_path: Option<String>,
    /// "usd", "credits", "tokens" or "requests".
    pub unit: String,
    /// Multiplier applied to every number (0.01 turns cents into dollars).
    pub scale: f64,
    /// "json" (paths into any JSON reply) or "sub2api" (a Sub2API gateway's `/v1/usage`).
    pub kind: String,
}

impl Default for GenericSpec {
    fn default() -> Self {
        GenericSpec {
            id: String::new(),
            name: String::new(),
            url: String::new(),
            method: "GET".into(),
            auth: "bearer".into(),
            body: None,
            balance_path: None,
            used_path: None,
            limit_path: None,
            unit: "usd".into(),
            scale: 1.0,
            kind: "json".into(),
        }
    }
}

/// Where Sub2API Bar keeps its gateway address and key (relative to home).
pub const SUB2API_BAR_CONFIG: &str = "Library/Application Support/Sub2APIBar/config.json";

impl GenericSpec {
    pub fn key(&self) -> String {
        format!("custom:{}", self.id)
    }

    pub fn secret_name(&self) -> String {
        format!("{}:api-key", self.key())
    }

    /// HTTPS only, except loopback gateways (LiteLLM and similar run locally).
    pub fn validate(&self) -> Result<(), String> {
        if self.id.is_empty()
            || !self
                .id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err("ID may only contain letters, digits, '-' and '_'".into());
        }
        let url = reqwest::Url::parse(&self.url).map_err(|_| "URL is not valid".to_string())?;
        let loopback = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
        if url.scheme() != "https" && !(url.scheme() == "http" && loopback) {
            return Err("URL must use https (http is allowed only for localhost)".into());
        }
        if self.kind == "sub2api" {
            return Ok(());
        }
        if self.balance_path.is_none() && (self.used_path.is_none() || self.limit_path.is_none()) {
            return Err("Set a balance path, or both used and limit paths".into());
        }
        Ok(())
    }
}

/// Templates offered in Settings; the user fills in the key (and the URL for gateways).
/// Only services whose balance endpoints are publicly documented are listed.
pub fn templates() -> Vec<GenericSpec> {
    let t = |id: &str,
             name: &str,
             url: &str,
             balance: Option<&str>,
             used: Option<&str>,
             limit: Option<&str>,
             unit: &str| GenericSpec {
        id: id.into(),
        name: name.into(),
        url: url.into(),
        balance_path: balance.map(Into::into),
        used_path: used.map(Into::into),
        limit_path: limit.map(Into::into),
        unit: unit.into(),
        ..Default::default()
    };
    vec![
        GenericSpec {
            id: "sub2api".into(),
            name: "Sub2API".into(),
            url: "https://".into(),
            kind: "sub2api".into(),
            ..Default::default()
        },
        t(
            "litellm",
            "LiteLLM proxy key",
            "http://localhost:4000/key/info",
            None,
            Some("info.spend"),
            Some("info.max_budget"),
            "usd",
        ),
        t(
            "openrouter-key",
            "OpenRouter key limit",
            "https://openrouter.ai/api/v1/key",
            None,
            Some("data.usage"),
            Some("data.limit"),
            "usd",
        ),
        t(
            "poe",
            "Poe points",
            "https://api.poe.com/usage/current_balance",
            Some("current_point_balance"),
            None,
            None,
            "credits",
        ),
    ]
}

/// Looks up "a.b.0.c" in a JSON value; numbers may also arrive as strings.
pub fn lookup(v: &Value, path: &str) -> Option<f64> {
    let mut cur = v;
    for part in path.split('.').filter(|p| !p.is_empty()) {
        cur = match cur {
            Value::Array(a) => a.get(part.parse::<usize>().ok()?)?,
            Value::Object(o) => o.get(part)?,
            _ => return None,
        };
    }
    match cur {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn unit_of(s: &str) -> WindowUnit {
    match s {
        "credits" => WindowUnit::Credits,
        "tokens" => WindowUnit::Tokens,
        "requests" => WindowUnit::Requests,
        _ => WindowUnit::Usd,
    }
}

fn format_amount(v: f64, unit: &str) -> String {
    match unit {
        "usd" => usd(v),
        _ => format!("{v:.2} {unit}"),
    }
}

fn entry_from(
    spec: &GenericSpec,
    reply: &Value,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<ProviderEntry, FetchError> {
    let scale = if spec.scale > 0.0 { spec.scale } else { 1.0 };
    let get = |p: &Option<String>| {
        p.as_deref()
            .and_then(|p| lookup(reply, p))
            .map(|v| v * scale)
    };
    let key = spec.key();
    let plan = Plan::api(&spec.name, BillingType::ApiPrepaid);
    let (used, limit, balance) = (
        get(&spec.used_path),
        get(&spec.limit_path),
        get(&spec.balance_path),
    );
    if used.is_none() && limit.is_none() && balance.is_none() {
        return Err(FetchError::Other(format!(
            "{}: none of the configured paths matched the reply",
            spec.name
        )));
    }
    let mut windows = Vec::new();
    if let (Some(u), Some(l)) = (used, limit.filter(|l| *l > 0.0)) {
        windows.push(
            WindowSpec::amount(
                WindowId::Credits,
                "Balance",
                None,
                u,
                l,
                unit_of(&spec.unit),
                None,
            )
            .build(now),
        );
    }
    let mut e = ok(&key, plan, DataMode::LiveApiKey, now, windows);
    if let Some(b) = balance {
        e = e.detail("Balance", format_amount(b, &spec.unit));
        if spec.unit == "usd" {
            e.balance_usd = Some(b);
        }
    }
    if let (Some(u), None) = (used, limit) {
        e = e.detail("Used", format_amount(u, &spec.unit));
    }
    Ok(e)
}

pub async fn fetch(
    ctx: &CollectContext<'_>,
    spec: &GenericSpec,
    key: Option<&str>,
) -> Result<ProviderEntry, FetchError> {
    spec.validate().map_err(FetchError::Other)?;
    if spec.kind == "sub2api" {
        let key = key.ok_or_else(|| {
            FetchError::Auth(format!(
                "{}: add the gateway API key in Settings",
                spec.name
            ))
        })?;
        return super::sub2api::fetch(ctx, spec, key).await;
    }
    let mut req = if spec.method.eq_ignore_ascii_case("POST") {
        ctx.http
            .post(&spec.url)
            .body(spec.body.clone().unwrap_or_default())
            .header("Content-Type", "application/json")
    } else {
        ctx.http.get(&spec.url)
    };
    req = req.header("Accept", "application/json");
    match (spec.auth.as_str(), key) {
        ("none", _) => {}
        ("bearer", Some(k)) => req = req.bearer_auth(k),
        (a, Some(k)) if a.starts_with("header:") => {
            req = req.header(a.trim_start_matches("header:").trim(), k)
        }
        _ => {
            return Err(FetchError::Auth(format!(
                "{}: add an API key in Settings",
                spec.name
            )))
        }
    }
    let reply: Value = super::send_json(req, &spec.name).await?;
    entry_from(spec, &reply, ctx.now)
}

pub struct Generic;

#[async_trait]
impl ProviderCollector for Generic {
    fn key(&self) -> &'static str {
        "custom"
    }

    async fn collect(&self, ctx: &CollectContext<'_>) -> Vec<ProviderEntry> {
        let mut out = Vec::new();
        for spec in &ctx.prefs.custom_providers {
            let key = ctx.secret(&spec.secret_name()).map(str::to_string);
            out.push(match fetch(ctx, spec, key.as_deref()).await {
                Ok(e) => e,
                Err(e) => failed(
                    &spec.key(),
                    Plan::api(&spec.name, BillingType::ApiPrepaid),
                    DataMode::LiveApiKey,
                    ctx.now,
                    &e,
                ),
            });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    #[test]
    fn looks_up_paths_and_builds_entries() {
        let v: Value = serde_json::from_str(
            r#"{"info":{"spend":"2.5","max_budget":10},"items":[{"balance":7}]}"#,
        )
        .unwrap();
        assert_eq!(lookup(&v, "info.spend"), Some(2.5));
        assert_eq!(lookup(&v, "items.0.balance"), Some(7.0));
        assert_eq!(lookup(&v, "items.3.balance"), None);

        let all = templates();
        let lite = all.iter().find(|t| t.id == "litellm").unwrap();
        assert!(lite.validate().is_ok(), "loopback http is allowed");
        let e = entry_from(lite, &v, Utc::now()).unwrap();
        assert_eq!(e.key, "custom:litellm");
        assert_eq!(e.snap.windows[0].used_percent, 25.0);
        assert_eq!(e.snap.provider_id, crate::schema::ProviderId::Custom);

        let cents = GenericSpec {
            id: "x".into(),
            name: "X".into(),
            url: "https://example.com/b".into(),
            balance_path: Some("items.0.balance".into()),
            scale: 0.01,
            ..Default::default()
        };
        let e = entry_from(&cents, &v, Utc::now()).unwrap();
        assert_eq!(e.details[0].value, "$0.07");
        assert!(entry_from(
            &GenericSpec {
                balance_path: Some("nope".into()),
                ..cents.clone()
            },
            &v,
            Utc::now()
        )
        .is_err());
    }

    #[test]
    fn rejects_plain_http_and_bad_ids() {
        let mut s = GenericSpec {
            id: "ok".into(),
            url: "http://example.com/x".into(),
            balance_path: Some("a".into()),
            ..Default::default()
        };
        assert!(s.validate().is_err());
        s.url = "https://example.com/x".into();
        assert!(s.validate().is_ok());
        s.id = "bad id".into();
        assert!(s.validate().is_err());
    }
}
