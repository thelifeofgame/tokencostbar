//! Warp monthly AI credits via Warp's GraphQL API and a user API key (`wk-…`).

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};

use super::{
    failed, ok, parse_time, send_json, CollectContext, FetchError, Plan, ProviderCollector,
    ProviderEntry, WindowSpec,
};
use crate::catalog::WARP_KEY;
use crate::schema::{DataMode, QuotaWindow, WindowId, WindowUnit};

const KEY: &str = "warp";
const URL: &str = "https://app.warp.dev/graphql/v2?op=GetRequestLimitInfo";
const QUERY: &str = "query GetRequestLimitInfo($requestContext: RequestContext!) {
  user(requestContext: $requestContext) {
    __typename
    ... on UserOutput {
      user {
        requestLimitInfo { isUnlimited nextRefreshTime requestLimit requestsUsedSinceLastRefresh }
        bonusGrants { requestCreditsGranted requestCreditsRemaining expiration }
        workspaces { bonusGrantsInfo { grants { requestCreditsGranted requestCreditsRemaining expiration } } }
      }
    }
  }
}";

pub struct Warp;

fn os_name() -> &'static str {
    match std::env::consts::OS {
        "macos" => "macOS",
        "windows" => "Windows",
        _ => "Linux",
    }
}

struct Parsed {
    unlimited: bool,
    window: Option<QuotaWindow>,
    bonus_remaining: f64,
}

fn parse(v: &Value, now: DateTime<Utc>) -> Result<Parsed, FetchError> {
    let user = &v["data"]["user"]["user"];
    let info = user
        .get("requestLimitInfo")
        .filter(|i| i.is_object())
        .ok_or_else(|| FetchError::Other("Warp response had no credit info".into()))?;
    let unlimited = info["isUnlimited"].as_bool().unwrap_or(false);
    let limit = info["requestLimit"].as_f64().unwrap_or(0.0);
    let used = info["requestsUsedSinceLastRefresh"].as_f64().unwrap_or(0.0);
    let resets = info["nextRefreshTime"].as_str().and_then(parse_time);
    let window = (!unlimited && limit > 0.0).then(|| {
        WindowSpec::amount(
            WindowId::Monthly,
            "Monthly credits",
            Some(30 * 86_400),
            used,
            limit,
            WindowUnit::Credits,
            resets,
        )
        .build(now)
    });
    let grants = user["bonusGrants"].as_array().into_iter().flatten().chain(
        user["workspaces"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|w| {
                w["bonusGrantsInfo"]["grants"]
                    .as_array()
                    .into_iter()
                    .flatten()
            }),
    );
    let bonus_remaining = grants
        .filter_map(|g| g["requestCreditsRemaining"].as_f64())
        .sum();
    Ok(Parsed {
        unlimited,
        window,
        bonus_remaining,
    })
}

#[async_trait]
impl ProviderCollector for Warp {
    fn key(&self) -> &'static str {
        KEY
    }

    async fn collect(&self, ctx: &CollectContext<'_>) -> Vec<ProviderEntry> {
        let Some(key) = ctx.api_key(WARP_KEY, &["WARP_API_KEY", "WARP_TOKEN"]) else {
            return vec![];
        };
        let body = json!({
            "query": QUERY,
            "operationName": "GetRequestLimitInfo",
            "variables": {"requestContext": {"clientContext": {}, "osContext": {"category": os_name(), "name": os_name(), "version": ""}}},
        });
        let req = ctx
            .http
            .post(URL)
            .bearer_auth(key)
            .header("x-warp-client-id", "warp-app")
            .header("x-warp-os-category", os_name())
            .header("x-warp-os-name", os_name())
            // Warp's edge limiter rejects clients that don't look like Warp.
            .header("User-Agent", "Warp/1.0")
            .json(&body);
        let plan = || Plan::subscription("Warp", None);
        let result = match send_json::<Value>(req, "Warp credits").await {
            Ok(v) => parse(&v, ctx.now),
            Err(e) => Err(e),
        };
        match result {
            Ok(p) => {
                let mut e = ok(
                    KEY,
                    plan(),
                    DataMode::LiveApiKey,
                    ctx.now,
                    p.window.into_iter().collect(),
                );
                if p.unlimited {
                    e = e.detail("Credits", "Unlimited");
                }
                if p.bonus_remaining > 0.0 {
                    e = e.detail("Add-on credits", format!("{:.0}", p.bonus_remaining));
                }
                vec![e]
            }
            Err(e) => vec![failed(KEY, plan(), DataMode::LiveApiKey, ctx.now, &e)],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_graphql_response() {
        let v: Value = serde_json::from_str(r#"{"data":{"user":{"__typename":"UserOutput","user":{"requestLimitInfo":{"isUnlimited":false,"nextRefreshTime":"2026-12-20T00:00:00Z","requestLimit":2500,"requestsUsedSinceLastRefresh":500},"bonusGrants":[{"requestCreditsGranted":100,"requestCreditsRemaining":40,"expiration":null}],"workspaces":[{"bonusGrantsInfo":{"grants":[{"requestCreditsGranted":50,"requestCreditsRemaining":10}]}}]}}}}"#).unwrap();
        let p = parse(&v, Utc::now()).unwrap();
        assert_eq!(p.window.unwrap().used_percent, 20.0);
        assert_eq!(p.bonus_remaining, 50.0);
        assert!(parse(&serde_json::json!({"data":{}}), Utc::now()).is_err());
    }
}
