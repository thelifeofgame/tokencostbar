//! Provider incidents from Statuspage-compatible `/api/v2/summary.json`
//! endpoints, so "TokenBar is broken" and "the provider is down" look different.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::catalog;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Incident {
    /// Provider keys this page covers.
    pub providers: Vec<String>,
    pub page: String,
    /// "minor", "major" or "critical".
    pub impact: String,
    pub title: String,
    pub url: Option<String>,
    pub started_at: Option<String>,
}

#[derive(Deserialize)]
struct Summary {
    status: Option<Status>,
    #[serde(default)]
    incidents: Vec<RawIncident>,
    page: Option<Page>,
}

#[derive(Deserialize)]
struct Status {
    indicator: Option<String>,
    description: Option<String>,
}

#[derive(Deserialize)]
struct Page {
    url: Option<String>,
}

#[derive(Deserialize)]
struct RawIncident {
    name: Option<String>,
    status: Option<String>,
    impact: Option<String>,
    shortlink: Option<String>,
    started_at: Option<String>,
}

fn parse(raw: &str, page: &str, providers: &[String]) -> Vec<Incident> {
    let Ok(s) = serde_json::from_str::<Summary>(raw) else {
        return vec![];
    };
    let page_url = s
        .page
        .and_then(|p| p.url)
        .unwrap_or_else(|| page.to_string());
    let mut out: Vec<Incident> = s
        .incidents
        .into_iter()
        // "monitoring" means the fix is out and the provider is only watching;
        // impact "none" is the provider saying nobody is affected.
        .filter(|i| {
            !matches!(
                i.status.as_deref(),
                Some("resolved" | "postmortem" | "monitoring")
            )
        })
        .filter(|i| i.impact.as_deref() != Some("none"))
        .map(|i| Incident {
            providers: providers.to_vec(),
            page: page_url.clone(),
            impact: i.impact.unwrap_or_else(|| "minor".into()),
            title: i.name.unwrap_or_else(|| "Service incident".into()),
            url: i.shortlink.or_else(|| Some(page_url.clone())),
            started_at: i.started_at,
        })
        .collect();
    if out.is_empty() {
        if let Some(st) = s.status {
            let ind = st.indicator.unwrap_or_default();
            if matches!(ind.as_str(), "minor" | "major" | "critical") {
                out.push(Incident {
                    providers: providers.to_vec(),
                    page: page_url.clone(),
                    impact: ind,
                    title: st.description.unwrap_or_else(|| "Degraded service".into()),
                    url: Some(page_url),
                    started_at: None,
                });
            }
        }
    }
    out
}

/// Polls the status pages of `provider_keys` (deduplicated by page).
pub async fn poll(http: &reqwest::Client, provider_keys: &[String]) -> Vec<Incident> {
    let mut pages: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
    for k in provider_keys {
        if let Some(page) = catalog::get(k).and_then(|m| m.status_page) {
            pages.entry(page).or_default().push(k.clone());
        }
    }
    let fetches = pages.into_iter().map(|(page, keys)| async move {
        let url = format!("{page}/api/v2/summary.json");
        match http.get(&url).send().await {
            Ok(r) if r.status().is_success() => match r.text().await {
                Ok(body) => parse(&body, page, &keys),
                Err(_) => vec![],
            },
            Ok(r) => {
                log::debug!("status page {page}: HTTP {}", r.status());
                vec![]
            }
            Err(e) => {
                log::debug!("status page {page}: {e}");
                vec![]
            }
        }
    });
    futures_util::future::join_all(fetches)
        .await
        .into_iter()
        .flatten()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_unresolved_incidents_and_degraded_status() {
        let raw = r#"{"page":{"name":"Claude","url":"https://status.claude.com"},"status":{"indicator":"minor","description":"Partially Degraded Service"},"incidents":[{"name":"Degraded performance on claude.ai","status":"investigating","impact":"minor","shortlink":"https://stspg.io/x","started_at":"2026-12-02T03:56:57.037Z"},{"name":"Old","status":"resolved","impact":"major"}]}"#;
        let keys = vec!["claude".to_string(), "anthropic-api".to_string()];
        let inc = parse(raw, "https://status.claude.com", &keys);
        assert_eq!(inc.len(), 1);
        assert_eq!(inc[0].title, "Degraded performance on claude.ai");
        assert_eq!(inc[0].providers, keys);
        assert_eq!(inc[0].url.as_deref(), Some("https://stspg.io/x"));

        let degraded =
            r#"{"status":{"indicator":"major","description":"Partial outage"},"incidents":[]}"#;
        let inc = parse(degraded, "https://status.openai.com", &keys[..1]);
        assert_eq!(inc[0].impact, "major");
        assert!(parse(
            r#"{"status":{"indicator":"none"},"incidents":[]}"#,
            "x",
            &keys
        )
        .is_empty());
        assert!(parse("not json", "x", &keys).is_empty());
    }

    #[test]
    fn skips_mitigated_and_harmless_incidents() {
        let keys = vec!["openai".to_string()];
        let quiet = r#"{"status":{"indicator":"none","description":"All Systems Operational"},"incidents":[{"name":"Elevated errors with ChatGPT conversations","status":"monitoring","impact":"minor"},{"name":"Intermittent errors starting Codex Cloud tasks","status":"investigating","impact":"none"}]}"#;
        assert!(parse(quiet, "https://status.openai.com", &keys).is_empty());

        // A page that still reports degraded service shows that instead.
        let degraded = r#"{"status":{"indicator":"minor","description":"Partially Degraded Service"},"incidents":[{"name":"Elevated errors","status":"monitoring","impact":"major"}]}"#;
        let inc = parse(degraded, "https://status.openai.com", &keys);
        assert_eq!(inc.len(), 1);
        assert_eq!(inc[0].title, "Partially Degraded Service");
        assert_eq!(inc[0].impact, "minor");

        let unknown = r#"{"incidents":[{"name":"Elevated errors","status":"identified"}]}"#;
        assert_eq!(parse(unknown, "x", &keys)[0].impact, "minor");
    }
}
