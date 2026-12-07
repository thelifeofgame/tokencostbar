//! OpenRouter prepaid credit balance (API key stored in the OS keychain).

use async_trait::async_trait;
use serde::Deserialize;

use super::{
    failed, ok, send_json, CollectContext, Plan, ProviderCollector, ProviderEntry, WindowSpec,
};
use crate::catalog::OPENROUTER_KEY;
use crate::schema::{BillingType, DataMode, WindowId, WindowUnit};

const KEY: &str = "openrouter";
const CREDITS_URL: &str = "https://openrouter.ai/api/v1/credits";

pub struct OpenRouter;

#[derive(Deserialize)]
struct CreditsResp {
    data: Credits,
}

#[derive(Deserialize)]
struct Credits {
    total_credits: f64,
    total_usage: f64,
}

fn plan() -> Plan {
    Plan::api("Prepaid credits", BillingType::ApiPrepaid)
}

#[async_trait]
impl ProviderCollector for OpenRouter {
    fn key(&self) -> &'static str {
        KEY
    }

    async fn collect(&self, ctx: &CollectContext<'_>) -> Vec<ProviderEntry> {
        let Some(key) = ctx.api_key(OPENROUTER_KEY, &["OPENROUTER_API_KEY"]) else {
            return vec![];
        };
        let c = match send_json::<CreditsResp>(
            ctx.http.get(CREDITS_URL).bearer_auth(key),
            "OpenRouter credits",
        )
        .await
        {
            Ok(r) => r.data,
            Err(e) => return vec![failed(KEY, plan(), DataMode::LiveApiKey, ctx.now, &e)],
        };
        let window = WindowSpec::amount(
            WindowId::Credits,
            "Credit balance",
            None,
            c.total_usage,
            c.total_credits,
            WindowUnit::Usd,
            None,
        )
        .build(ctx.now);
        let remaining = (c.total_credits - c.total_usage).max(0.0);
        let mut e = ok(KEY, plan(), DataMode::LiveApiKey, ctx.now, vec![window])
            .detail("Remaining", super::usd(remaining));
        e.balance_usd = Some(remaining);
        vec![e]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_credits() {
        let r: CreditsResp =
            serde_json::from_str(r#"{"data":{"total_credits":50,"total_usage":12.5}}"#).unwrap();
        assert_eq!(r.data.total_credits - r.data.total_usage, 37.5);
    }
}
