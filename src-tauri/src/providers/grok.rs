//! Grok's included weekly allowance, separate from prepaid and on-demand spend.
//! Only use the chosen browser or the Grok Build CLI. The two logins may differ.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

use super::{
    failed, find_program, ok, parse_time, run_cli, send_json, CollectContext, Detail, FetchError,
    Plan, ProviderCollector, ProviderEntry, WindowSpec,
};
use crate::schema::{DataMode, WindowId};

const KEY: &str = "grok";
const WEEK: u64 = 7 * 86_400;
const SIGN_IN: &str = "Sign in to grok.com in the selected browser. If browser access is blocked, select Grok CLI in Settings";
const CLI_LOGIN: &str = "Grok CLI could not read usage. Update Grok Build and run `grok login`";
const NO_WEEK: &str = "Grok did not report a current weekly allowance";

pub struct Grok;

fn tier_name(tier: &str) -> Option<&'static str> {
    match tier.trim().to_ascii_lowercase().as_str() {
        "plus" | "grok plus" | "tier_plus" | "tier_grok_plus" => Some("Grok Plus"),
        "super" | "supergrok" | "tier_supergrok" => Some("SuperGrok"),
        "heavy" | "supergrok heavy" | "tier_supergrok_heavy" => Some("SuperGrok Heavy"),
        "supergrok lite" | "tier_supergrok_lite" => Some("SuperGrok Lite"),
        "premium" | "x premium" | "tier_premium" => Some("Grok Premium"),
        "premium+" | "x premium+" | "tier_premium_plus" => Some("Grok Premium+"),
        _ => None,
    }
}

fn active_plan(data: &Value) -> Option<&'static str> {
    data["subscriptions"].as_array()?.iter().find_map(|s| {
        if !s["status"].as_str()?.eq_ignore_ascii_case("active") {
            return None;
        }
        ["displayName", "tier"]
            .iter()
            .find_map(|k| s[k].as_str().and_then(tier_name))
    })
}

fn percent(v: &Value) -> Option<f64> {
    v.as_f64().filter(|p| (0.0..=100.0).contains(p))
}

// Shares describe the same weekly pool. Only show a breakdown that adds up.
fn breakdown(items: &Value, used: f64) -> Option<Vec<Detail>> {
    let mut details = Vec::new();
    let mut sum = 0.0;
    for item in items.as_array()? {
        let value = percent(&item["usagePercent"])?;
        if value == 0.0 {
            continue;
        }
        let label = match item["product"].as_str()? {
            "PRODUCT_GROK_IMAGINE" => "Imagine",
            "PRODUCT_GROK_BOT" => "Grok Bot",
            "PRODUCT_GROK_BUILD" => "Grok Build",
            "PRODUCT_GROK_CHAT" => "Grok Chat",
            "PRODUCT_GROK_VOICE" => "Grok Voice",
            "PRODUCT_GROK_TASKS" => "Grok Tasks",
            "PRODUCT_GROK_APP_BUILDER" => "Grok App Builder",
            "PRODUCT_GROK_PLUGINS" => "Grok Plugins",
            "PRODUCT_CURSOR" => "Cursor",
            "PRODUCT_BUGBOT" => "Bugbot",
            "PRODUCT_API" => "API",
            _ => return None,
        };
        if details.iter().any(|d: &Detail| d.label == label) {
            return None;
        }
        sum += value;
        details.push(Detail {
            label: label.into(),
            value: format!("{}%", (value * 100.0).round() / 100.0),
        });
    }
    ((sum - used).abs() <= 1.0).then_some(details)
}

fn weekly(data: &Value, mode: DataMode, now: DateTime<Utc>) -> Option<ProviderEntry> {
    let cfg = &data["config"];
    let period = &cfg["currentPeriod"];
    let (used, end, plan) = if mode == DataMode::LiveCli && data.get("status").is_some() {
        // Newer CLI versions can answer directly via grok usage --json.
        if data["status"] != "ok" || data["period"] != "weekly" || !data["partialFailure"].is_null()
        {
            return None;
        }
        (
            percent(&data["usedPercent"])?,
            &data["resetsAt"],
            data["plan"].as_str(),
        )
    } else {
        // The website and the ACP _x.ai/billing result use the same credits shape.
        if period["type"] != "USAGE_PERIOD_TYPE_WEEKLY" && period["type"] != 2 {
            return None;
        }
        let plan = data["subscription_tier"]
            .as_str()
            .or_else(|| data["subscriptionTier"].as_str())
            .or_else(|| cfg["subscriptionTier"].as_str());
        (percent(&cfg["creditUsagePercent"])?, &period["end"], plan)
    };
    let reset = parse_time(end.as_str()?)?;
    if reset <= now || (reset - now).num_seconds() > WEEK as i64 + 300 {
        return None;
    }
    if !period["start"].is_null() {
        let start = parse_time(period["start"].as_str()?)?;
        if start > now || start >= reset {
            return None;
        }
    }
    let window = WindowSpec::percent(
        WindowId::Weekly,
        "Weekly included usage",
        Some(WEEK),
        used,
        Some(reset),
    )
    .build(now);
    let name = plan.and_then(tier_name).unwrap_or("Grok");
    let mut entry = ok(KEY, Plan::subscription(name, None), mode, now, vec![window]);
    entry.details = breakdown(&cfg["productUsage"], used).unwrap_or_default();
    Some(entry)
}

async fn browser(ctx: &CollectContext<'_>) -> Result<ProviderEntry, FetchError> {
    let cookie = ctx
        .browser_cookie_header(KEY, &["grok.com"])
        .await
        .ok_or_else(|| FetchError::Auth(SIGN_IN.into()))?;
    web_credits("https://grok.com", &cookie, ctx.now).await
}

async fn web_credits(
    origin: &str,
    cookie: &str,
    now: DateTime<Utc>,
) -> Result<ProviderEntry, FetchError> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .user_agent(concat!("tokenbar-desktop/", env!("CARGO_PKG_VERSION")))
        .build()?;
    let request = |path: &str| {
        client
            .get(format!("{origin}{path}"))
            .header(reqwest::header::ACCEPT, "application/json")
            .header(reqwest::header::COOKIE, cookie)
    };
    let data: Value = send_json(request("/rest/grok/credits"), "Grok weekly usage")
        .await
        .map_err(|err| match err {
            FetchError::Auth(_) => FetchError::Auth(SIGN_IN.into()),
            other => other,
        })?;
    let mut entry = weekly(&data, DataMode::LiveCookie, now)
        .ok_or_else(|| FetchError::Other(NO_WEEK.into()))?;
    if entry.snap.plan_name == "Grok" {
        // Optional plan metadata must use the very same session as the quota.
        if let Ok(plans) = send_json::<Value>(
            request("/rest/subscriptions").timeout(Duration::from_secs(3)),
            "Grok subscription",
        )
        .await
        {
            if let Some(name) = active_plan(&plans) {
                entry.snap.plan_name = name.into();
            }
        }
    }
    Ok(entry)
}

// Grok Build's ACP extension needs only initialization and billing, no chat session.
// Ignore notifications and never relay process output or RPC errors to logs or UI.
async fn billing_rpc(
    input: &mut (impl AsyncWrite + Unpin),
    output: impl AsyncRead + Unpin,
) -> Option<Value> {
    let mut lines = BufReader::new(output.take(256 * 1024)).lines();
    let init = json!({"protocolVersion":1, "clientCapabilities":{}});
    for (id, method, params) in [(1, "initialize", init), (2, "_x.ai/billing", json!({}))] {
        let request = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        input
            .write_all(format!("{request}\n").as_bytes())
            .await
            .ok()?;
        input.flush().await.ok()?;
        loop {
            let line = lines.next_line().await.ok()??;
            let reply: Value = serde_json::from_str(&line).ok()?;
            if reply["id"] != id || reply.get("method").is_some() {
                continue;
            }
            let result = reply.get("result")?;
            if id == 2 {
                return Some(result.clone());
            }
            break;
        }
    }
    None
}

async fn cli_billing(program: &Path) -> Option<Value> {
    let mut cmd = tokio::process::Command::new(program);
    cmd.args(["agent", "stdio"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let mut child = cmd.spawn().ok()?;
    let mut input = child.stdin.take()?;
    let output = child.stdout.take()?;
    let result =
        tokio::time::timeout(Duration::from_secs(12), billing_rpc(&mut input, output)).await;
    drop(input);
    let _ = child.kill().await;
    result.ok().flatten()
}

async fn cli(now: DateTime<Utc>) -> Result<ProviderEntry, FetchError> {
    let program = find_program("grok")
        .ok_or_else(|| FetchError::Other("Install Grok Build to use Grok CLI".into()))?;
    let data = match cli_billing(&program).await {
        Some(data) => data,
        None => {
            let raw = run_cli(
                &program.to_string_lossy(),
                &["usage", "--json"],
                Duration::from_secs(12),
            )
            .await
            .ok_or_else(|| FetchError::Auth(CLI_LOGIN.into()))?;
            serde_json::from_str(&raw).map_err(|_| FetchError::Other(NO_WEEK.into()))?
        }
    };
    weekly(&data, DataMode::LiveCli, now).ok_or_else(|| FetchError::Other(NO_WEEK.into()))
}

#[async_trait]
impl ProviderCollector for Grok {
    fn key(&self) -> &'static str {
        KEY
    }

    async fn collect(&self, ctx: &CollectContext<'_>) -> Vec<ProviderEntry> {
        let Some(source) = ctx.prefs.grok_source() else {
            return vec![];
        };
        let (mode, result) = if source == "cli" {
            (DataMode::LiveCli, cli(ctx.now).await)
        } else {
            (DataMode::LiveCookie, browser(ctx).await)
        };
        let mut entry = result.unwrap_or_else(|err| {
            failed(KEY, Plan::subscription("Grok", None), mode, ctx.now, &err)
        });
        entry.grok_source = Some(source.into());
        vec![entry]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::ProviderId;

    fn now() -> DateTime<Utc> {
        parse_time("2026-12-17T00:00:00Z").unwrap()
    }

    fn credits() -> Value {
        json!({"config":{
            "creditUsagePercent":63,
            "currentPeriod":{"type":"USAGE_PERIOD_TYPE_WEEKLY",
                "start":"2026-12-14T00:00:00Z", "end":"2026-12-21T00:00:00Z"},
            "billingPeriodEnd":"2027-01-16T00:00:00Z",
            "productUsage":[{"product":"PRODUCT_GROK_IMAGINE","usagePercent":47},
                            {"product":"PRODUCT_GROK_BOT","usagePercent":16}],
            "prepaidBalance":{"val":"50000"},"onDemandUsed":{"val":"100"},"onDemandCap":{"val":"100"}
        }})
    }

    #[tokio::test]
    async fn rejects_expired_sessions_without_exposing_the_response() {
        use axum::{http::StatusCode, routing::get, Router};
        let app = Router::new().route(
            "/rest/grok/credits",
            get(|| async { (StatusCode::UNAUTHORIZED, "private response") }),
        );
        let socket = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let origin = format!("http://{}", socket.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        let error = web_credits(&origin, "test=fixture", now())
            .await
            .unwrap_err();
        server.abort();
        assert_eq!(error.status(), crate::schema::ProviderStatus::AuthRequired);
        assert_eq!(error.message(), SIGN_IN);
    }

    #[tokio::test]
    async fn reads_weekly_pool_and_plan_from_one_browser_login() {
        use axum::{http::HeaderMap, routing::get, Router};
        let assert_session = |headers: HeaderMap| {
            assert_eq!(headers["cookie"], "test=fixture");
            assert!(headers.get("authorization").is_none());
        };
        let app = Router::new()
            .route(
                "/rest/grok/credits",
                get(move |headers: HeaderMap| async move {
                    assert_session(headers);
                    credits().to_string()
                }),
            )
            .route(
                "/rest/subscriptions",
                get(move |headers: HeaderMap| async move {
                    assert_session(headers);
                    json!({"subscriptions":[
                    {"displayName":"SuperGrok","status":"expired"},
                    {"displayName":"Plus","status":"active"}]})
                    .to_string()
                }),
            );
        let socket = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let origin = format!("http://{}", socket.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        let entry = web_credits(&origin, "test=fixture", now()).await.unwrap();
        server.abort();
        assert_eq!(entry.snap.provider_id, ProviderId::Grok);
        assert_eq!(entry.snap.plan_name, "Grok Plus");
        assert_eq!(entry.snap.windows.len(), 1);
        let w = &entry.snap.windows[0];
        assert_eq!(w.window_id, WindowId::Weekly);
        assert_eq!(w.duration_seconds, Some(WEEK));
        assert_eq!(w.used_percent, 63.0);
        assert_eq!(w.remaining_percent, 37.0);
        assert_eq!(w.resets_at.as_deref(), Some("2026-12-21T00:00:00Z"));
        assert_eq!(entry.details.len(), 2);
        assert_eq!(entry.details[0].label, "Imagine");
        assert_eq!(entry.details[0].value, "47%");
        assert_eq!(entry.details[1].label, "Grok Bot");
        assert_eq!(entry.details[1].value, "16%");
        assert!(entry.snap.extra_credits_usd.is_none());
        assert!(entry.balance_usd.is_none());
        assert!(!serde_json::to_string(&entry).unwrap().contains("fixture"));
        let f = crate::forecast::forecast(KEY, w, &[], now());
        assert_eq!(f.burn_per_hour.unwrap() * 24.0, 21.0);
        assert!(!f.recent);
    }

    #[test]
    fn rejects_incomplete_invalid_and_monthly_quotas_even_with_wallet_or_charges() {
        let parse = |data: &Value| weekly(data, DataMode::LiveCookie, now());
        for value in [json!(-1), json!(101), json!("63"), json!(true), Value::Null] {
            let mut data = credits();
            data["config"]["creditUsagePercent"] = value;
            assert!(parse(&data).is_none());
        }
        let mut data = credits();
        data["config"]
            .as_object_mut()
            .unwrap()
            .remove("creditUsagePercent");
        assert!(parse(&data).is_none());
        for (key, value) in [
            ("type", "USAGE_PERIOD_TYPE_MONTHLY"),
            ("type", ""),
            ("start", "2026-12-19T00:00:00Z"),
            ("end", "2026-12-16T00:00:00Z"),
            ("end", "2027-01-16T00:00:00Z"),
            ("end", "bad date"),
        ] {
            let mut data = credits();
            data["config"]["currentPeriod"][key] = json!(value);
            assert!(parse(&data).is_none());
        }
    }

    #[test]
    fn invalid_product_shares_never_replace_the_reported_total() {
        for used in [0.0, 1.0, 47.25, 100.0] {
            let mut data = credits();
            data["config"]["creditUsagePercent"] = json!(used);
            data["config"]["currentPeriod"]["start"] = Value::Null;
            let entry = weekly(&data, DataMode::LiveCookie, now()).unwrap();
            assert!(entry.details.is_empty());
            assert_eq!(entry.snap.windows[0].remaining_percent, 100.0 - used);
        }
        let mut data = credits();
        data["config"]["productUsage"][0]["product"] = json!("PRODUCT_UNKNOWN");
        assert!(weekly(&data, DataMode::LiveCookie, now())
            .unwrap()
            .details
            .is_empty());
    }

    #[tokio::test]
    async fn cli_billing_only_initializes_and_reads_quota() {
        let mut result = credits();
        result["subscription_tier"] = json!("Plus");
        let replies = format!(
            "{}\n{}\n{}\n",
            json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}),
            json!({"jsonrpc":"2.0","method":"notifications/test"}),
            json!({"jsonrpc":"2.0","id":2,"result":result})
        );
        let mut requests = Vec::new();
        let data = billing_rpc(&mut requests, replies.as_bytes())
            .await
            .unwrap();
        let lines: Vec<Value> = std::str::from_utf8(&requests)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["method"], "initialize");
        assert_eq!(lines[1]["method"], "_x.ai/billing");
        let e = weekly(&data, DataMode::LiveCli, now()).unwrap();
        assert_eq!(e.snap.plan_name, "Grok Plus");
        assert_eq!(e.snap.windows[0].remaining_percent, 37.0);
    }

    #[test]
    fn cli_usage_json_requires_a_successful_weekly_report() {
        let mut cli = json!({"status":"ok","plan":"Super","period":"weekly",
            "usedPercent":63.25,"resetsAt":"2026-12-21T00:00:00.123Z","partialFailure":null});
        let e = weekly(&cli, DataMode::LiveCli, now()).unwrap();
        assert_eq!(e.snap.windows[0].remaining_percent, 36.75);
        assert!(weekly(&cli, DataMode::LiveCookie, now()).is_none());
        cli["period"] = json!("monthly");
        assert!(weekly(&cli, DataMode::LiveCli, now()).is_none());
        cli["period"] = json!("weekly");
        cli["partialFailure"] = json!("missing data");
        assert!(weekly(&cli, DataMode::LiveCli, now()).is_none());
    }
}
