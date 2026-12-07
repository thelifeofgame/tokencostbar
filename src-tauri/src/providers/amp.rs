//! Amp usage. Sources: the signed-in `amp` CLI (`amp usage`), then an Amp
//! access token (`userDisplayBalanceInfo`). Both return the same display text,
//! which is parsed line by line.

use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, Utc};
use serde::Deserialize;

use super::{
    failed, find_program, ok, run_cli, send_json, strip_ansi, usd, CollectContext, FetchError,
    Plan, ProviderCollector, ProviderEntry, WindowSpec,
};
use crate::catalog::AMP_KEY;
use crate::schema::{DataMode, QuotaWindow, WindowId, WindowUnit};

const KEY: &str = "amp";
const API_URL: &str = "https://ampcode.com/api/internal?userDisplayBalanceInfo";

pub struct Amp;

#[derive(Deserialize)]
struct ApiResp {
    result: Option<ApiResult>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiResult {
    display_text: Option<String>,
}

#[derive(Default, Debug)]
struct Parsed {
    plan: Option<String>,
    windows: Vec<QuotaWindow>,
    details: Vec<(String, String)>,
}

/// Every `$`-amount in the text, in order.
fn dollars(s: &str) -> Vec<f64> {
    let mut out = Vec::new();
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'$' {
            let start = i + 1;
            let mut j = start;
            while j < b.len() && (b[j].is_ascii_digit() || b[j] == b'.' || b[j] == b',') {
                j += 1;
            }
            if let Ok(v) = s[start..j].trim_end_matches('.').replace(',', "").parse() {
                out.push(v);
            }
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

fn percent_before(s: &str, marker: &str) -> Option<f64> {
    let i = s.find(marker)?;
    let head = s[..i].trim_end();
    let num = head.trim_end_matches('%');
    let start = num
        .rfind(|c: char| !(c.is_ascii_digit() || c == '.'))
        .map_or(0, |p| p + 1);
    num[start..].parse().ok()
}

fn period_end(line: &str) -> Option<DateTime<Utc>> {
    let i = line.find(" to ")? + 4;
    let d = line[i..].get(..10)?;
    NaiveDate::parse_from_str(d, "%Y-%m-%d")
        .ok()?
        .and_hms_opt(0, 0, 0)
        .map(|t| t.and_utc())
}

fn parse(text: &str, now: DateTime<Utc>) -> Parsed {
    let mut p = Parsed::default();
    for raw in strip_ansi(text).lines() {
        let line = raw.replace("**", "");
        let line = line.trim();
        let Some((head, rest)) = line.split_once(':') else {
            continue;
        };
        let head = head.trim();
        let rest = rest.trim();
        if head == "Amp Free" {
            let amounts = dollars(rest);
            let used_pct = if amounts.len() >= 2 && amounts[1] > 0.0 {
                Some((amounts[1] - amounts[0]) / amounts[1] * 100.0)
            } else {
                percent_before(rest, "remaining").map(|r| 100.0 - r)
            };
            if let Some(u) = used_pct {
                p.windows.push(
                    WindowSpec::percent(WindowId::Daily, "Amp Free (daily)", Some(86_400), u, None)
                        .build(now),
                );
            }
            p.plan.get_or_insert_with(|| "Amp Free".into());
        } else if head.starts_with("Amp ")
            && (head.ends_with(" Tier") || head.ends_with(" Subscription"))
        {
            let name = head
                .trim_start_matches("Amp ")
                .trim_end_matches(" Tier")
                .trim_end_matches(" Subscription");
            p.plan = Some(format!("Amp {name}"));
            let resets = period_end(rest);
            let amounts = dollars(rest);
            let used_pct = if rest.contains("agent usage") && amounts.len() >= 2 && amounts[1] > 0.0
            {
                Some((amounts[1] - amounts[0]) / amounts[1] * 100.0)
            } else {
                percent_before(rest, "other usage")
                    .or_else(|| percent_before(rest, "remaining"))
                    .map(|r| 100.0 - r)
            };
            if let Some(u) = used_pct {
                let mut w =
                    WindowSpec::percent(WindowId::Monthly, "Monthly agent usage", None, u, resets);
                if amounts.len() >= 2 {
                    w.used_value = Some(((amounts[1] - amounts[0]) * 100.0).round() / 100.0);
                    w.limit_value = Some(amounts[1]);
                    w.unit = Some(WindowUnit::Usd);
                }
                p.windows.push(w.build(now));
            }
        } else if head == "Individual credits" {
            if let Some(v) = dollars(rest).first() {
                p.details.push(("Credits".into(), usd(*v)));
            }
        } else if let Some(name) = head.strip_prefix("Workspace ") {
            if let Some(v) = dollars(rest).first() {
                p.details.push((format!("Workspace {name}"), usd(*v)));
            }
        }
    }
    p
}

async fn display_text(ctx: &CollectContext<'_>) -> Result<(String, DataMode), FetchError> {
    if let Some(cli) = find_program("amp") {
        if let Some(out) =
            run_cli(&cli.to_string_lossy(), &["usage"], Duration::from_secs(20)).await
        {
            return Ok((out, DataMode::LiveCli));
        }
    }
    let token = ctx.api_key(AMP_KEY, &["AMP_API_KEY"]).ok_or_else(|| {
        FetchError::Auth("Sign in with `amp login` or add an Amp access token".into())
    })?;
    let resp: ApiResp = send_json(
        ctx.http
            .post(API_URL)
            .bearer_auth(token)
            .json(&serde_json::json!({"method": "userDisplayBalanceInfo", "params": {}})),
        "Amp usage",
    )
    .await?;
    let text = resp
        .result
        .and_then(|r| r.display_text)
        .ok_or_else(|| FetchError::Other("Amp usage response had no balance text".into()))?;
    Ok((text, DataMode::LiveApiKey))
}

#[async_trait]
impl ProviderCollector for Amp {
    fn key(&self) -> &'static str {
        KEY
    }

    async fn collect(&self, ctx: &CollectContext<'_>) -> Vec<ProviderEntry> {
        let has_source =
            find_program("amp").is_some() || ctx.api_key(AMP_KEY, &["AMP_API_KEY"]).is_some();
        if !has_source {
            return vec![];
        }
        match display_text(ctx).await {
            Ok((text, mode)) => {
                let p = parse(&text, ctx.now);
                let plan = Plan::subscription(p.plan.as_deref().unwrap_or("Amp"), None);
                let mut e = ok(KEY, plan, mode, ctx.now, p.windows);
                for (l, v) in p.details {
                    e = e.detail(&l, v);
                }
                vec![e]
            }
            Err(e) => vec![failed(
                KEY,
                Plan::subscription("Amp", None),
                DataMode::LiveCli,
                ctx.now,
                &e,
            )],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tier_free_and_credits() {
        let now = Utc::now();
        let tier = "Signed in as user@example.com\nAmp Megawatt Tier: agent usage $18.57 of $20 remaining (93%), orb usage 732.8h of 750h a1.small orb hours remaining (98%) - period 2026-09-13 to 2026-10-13, resets upon renewal in 27 days\nIndividual credits: $20 remaining (replenishes automatically) - https://ampcode.com/settings\n";
        let p = parse(tier, now);
        assert_eq!(p.plan.as_deref(), Some("Amp Megawatt"));
        assert_eq!(p.windows.len(), 1);
        assert!((p.windows[0].used_percent - 7.15).abs() < 0.01);
        assert_eq!(
            p.windows[0].resets_at.as_deref(),
            Some("2026-10-13T00:00:00Z")
        );
        assert_eq!(
            p.details,
            vec![("Credits".to_string(), "$20.00".to_string())]
        );

        let free = "Amp Free: $6/$10 remaining (replenishes +$0.5/hour)\nIndividual credits: $12.50 remaining\nWorkspace Test Team: $7.25 remaining\n";
        let p = parse(free, now);
        assert_eq!(p.windows[0].used_percent, 40.0);
        assert_eq!(p.details.len(), 2);
        assert_eq!(p.details[1].0, "Workspace Test Team");

        let pct = "**Amp Free:** 61% remaining today (resets daily) - https://ampcode.com/settings#amp-free\n**Amp Megawatt Subscription:** 68% other usage and 97% orb usage remaining - resets upon renewal in 5 days\n";
        let p = parse(pct, now);
        assert_eq!(p.windows.len(), 2);
        assert_eq!(p.windows[0].used_percent, 39.0);
        assert_eq!(p.windows[1].used_percent, 32.0);
        assert_eq!(p.plan.as_deref(), Some("Amp Megawatt"));
    }
}
