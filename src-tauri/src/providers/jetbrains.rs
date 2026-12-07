//! JetBrains AI monthly credits from the IDE's own quota cache
//! (`<config>/JetBrains/<IDE>/options/AIAssistantQuotaManager2.xml`).
//! Local only: nothing is sent anywhere.

use std::path::PathBuf;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::Value;

use super::{ok, parse_time, CollectContext, Plan, ProviderCollector, ProviderEntry, WindowSpec};
use crate::schema::{DataMode, QuotaWindow, WindowId, WindowUnit};

const KEY: &str = "jetbrains";
const FILE: &str = "AIAssistantQuotaManager2.xml";
/// Quota units per AI credit (1 credit = $1).
const UNITS_PER_CREDIT: f64 = 100_000.0;

pub struct JetBrains;

fn decode_entities(s: &str) -> String {
    s.replace("&#10;", "\n")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// Value of `<option name="NAME" value="..."/>` inside the quota component.
fn option_value(xml: &str, name: &str) -> Option<String> {
    let comp = xml.find("name=\"AIAssistantQuotaManager2\"")?;
    let body = &xml[comp..];
    let opt = body.find(&format!("name=\"{name}\""))?;
    let tag_start = body[..opt].rfind('<')?;
    let tag_end = opt + body[opt..].find('>')?;
    let tag = &body[tag_start..tag_end];
    let v = tag.find("value=\"")? + 7;
    let end = tag[v..].find('"')? + v;
    Some(decode_entities(&tag[v..end]))
}

fn num(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::String(s) => s.parse().ok(),
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
    .filter(|f: &f64| f.is_finite() && *f >= 0.0)
}

struct Quota {
    plan: Option<String>,
    window: QuotaWindow,
    top_up: Option<f64>,
}

fn parse(xml: &str, now: DateTime<Utc>) -> Option<Quota> {
    let info: Value = serde_json::from_str(&option_value(xml, "quotaInfo")?).ok()?;
    let refill: Option<Value> =
        option_value(xml, "nextRefill").and_then(|s| serde_json::from_str(&s).ok());
    // Monthly values must never be mixed with totals that include top-ups.
    let monthly = info
        .get("tariffQuota")
        .filter(|q| num(q.get("current")).is_some() && num(q.get("maximum")).is_some());
    let q = monthly.unwrap_or(&info);
    let used = num(q.get("current"))? / UNITS_PER_CREDIT;
    let max = num(q.get("maximum"))? / UNITS_PER_CREDIT;
    if max <= 0.0 {
        return None;
    }
    let resets = refill
        .as_ref()
        .and_then(|r| r.get("next"))
        .and_then(Value::as_str)
        .and_then(parse_time);
    let window = WindowSpec::amount(
        WindowId::Monthly,
        "Monthly AI credits",
        Some(30 * 86_400),
        used,
        max,
        WindowUnit::Credits,
        resets,
    )
    .build(now);
    let top_up = info.get("topUpQuota").and_then(|t| {
        let max = num(t.get("maximum")).filter(|m| *m > 0.0)?;
        num(t.get("available")).map(|a| a.min(max) / UNITS_PER_CREDIT)
    });
    Some(Quota {
        plan: info.get("type").and_then(Value::as_str).map(str::to_string),
        window,
        top_up,
    })
}

/// Most recently written quota file across installed JetBrains IDEs.
fn latest_quota_file() -> Option<PathBuf> {
    let base = dirs::config_dir()?;
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for vendor in ["JetBrains", "Google"] {
        let Ok(entries) = std::fs::read_dir(base.join(vendor)) else {
            continue;
        };
        for ide in entries.flatten() {
            let p = ide.path().join("options").join(FILE);
            if let Ok(m) = std::fs::metadata(&p).and_then(|m| m.modified()) {
                if best.as_ref().map_or(true, |(t, _)| m > *t) {
                    best = Some((m, p));
                }
            }
        }
    }
    best.map(|b| b.1)
}

#[async_trait]
impl ProviderCollector for JetBrains {
    fn key(&self) -> &'static str {
        KEY
    }

    async fn collect(&self, ctx: &CollectContext<'_>) -> Vec<ProviderEntry> {
        let Some(path) = latest_quota_file() else {
            return vec![];
        };
        let Some(q) = std::fs::read_to_string(&path)
            .ok()
            .and_then(|x| parse(&x, ctx.now))
        else {
            return vec![];
        };
        let ide = path
            .parent()
            .and_then(|p| p.parent())
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().to_string());
        let plan = Plan::subscription(
            &q.plan
                .map(|p| format!("JetBrains AI ({p})"))
                .unwrap_or_else(|| "JetBrains AI".into()),
            None,
        );
        let mut e = ok(KEY, plan, DataMode::LiveCli, ctx.now, vec![q.window]);
        if let Some(t) = q.top_up {
            e = e.detail("Top-up credits", format!("{t:.2}"));
        }
        if let Some(ide) = ide {
            e = e.detail("Read from", ide);
        }
        vec![e]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_quota_xml() {
        let xml = r#"<application>
  <component name="AIAssistantQuotaManager2">
    <option name="nextRefill" value="{&quot;type&quot;:&quot;Known&quot;,&quot;next&quot;:&quot;2026-12-15T00:00:00Z&quot;,&quot;tariff&quot;:{&quot;amount&quot;:&quot;1000000&quot;,&quot;duration&quot;:&quot;PT720H&quot;}}" />
    <option name="quotaInfo" value="{&quot;type&quot;:&quot;Available&quot;,&quot;current&quot;:&quot;1250000&quot;,&quot;maximum&quot;:&quot;6490000&quot;,&quot;tariffQuota&quot;:{&quot;current&quot;:&quot;250000&quot;,&quot;maximum&quot;:&quot;1000000&quot;,&quot;available&quot;:&quot;750000&quot;},&quot;topUpQuota&quot;:{&quot;current&quot;:&quot;1000000&quot;,&quot;maximum&quot;:&quot;5490000&quot;,&quot;available&quot;:&quot;4490000&quot;},&quot;until&quot;:&quot;2027-01-01T00:00:00Z&quot;}" />
  </component>
</application>"#;
        let q = parse(xml, Utc::now()).unwrap();
        assert_eq!(q.plan.as_deref(), Some("Available"));
        assert_eq!(q.window.used_value, Some(2.5));
        assert_eq!(q.window.limit_value, Some(10.0));
        assert_eq!(q.window.used_percent, 25.0);
        assert_eq!(q.window.resets_at.as_deref(), Some("2026-12-15T00:00:00Z"));
        assert!((q.top_up.unwrap() - 44.9).abs() < 1e-9);
        assert!(parse("<application/>", Utc::now()).is_none());
    }
}
