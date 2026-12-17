//! Turns two consecutive views of the providers into user-facing events
//! (quota thresholds, resets, sign-in changes, incidents). Each event carries a
//! dedupe key so it fires once per window cycle, also across restarts.

use chrono::{DateTime, Utc};
use serde::Serialize;

use crate::prefs::Prefs;
use crate::providers::{parse_time, ProviderEntry};
use crate::schema::{ProviderStatus, QuotaWindow, WindowId};
use crate::status_pages::Incident;

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum EventKind {
    Threshold,
    Exhausted,
    Reset,
    UnusedBeforeReset,
    AuthLost,
    AuthRestored,
    IncidentOpened,
    IncidentResolved,
}

impl EventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            EventKind::Threshold => "threshold",
            EventKind::Exhausted => "exhausted",
            EventKind::Reset => "reset",
            EventKind::UnusedBeforeReset => "unusedBeforeReset",
            EventKind::AuthLost => "authLost",
            EventKind::AuthRestored => "authRestored",
            EventKind::IncidentOpened => "incidentOpened",
            EventKind::IncidentResolved => "incidentResolved",
        }
    }
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub kind: EventKind,
    pub provider: String,
    pub entry_id: String,
    pub title: String,
    pub body: String,
    #[serde(skip)]
    pub dedupe: String,
    pub ts: i64,
    /// Remaining percent for quota events, for hooks.
    pub remaining: Option<f64>,
}

fn zh(lang: &str) -> bool {
    lang.starts_with("zh")
}

fn name(e: &ProviderEntry) -> String {
    match &e.account {
        Some(a) => format!("{} ({a})", e.snap.display_name),
        None => e.snap.display_name.clone(),
    }
}

fn find_window<'a>(e: &'a ProviderEntry, w: &QuotaWindow) -> Option<&'a QuotaWindow> {
    e.snap
        .windows
        .iter()
        .find(|p| p.window_id == w.window_id && p.label == w.label)
}

fn when(resets_at: Option<&str>, now: DateTime<Utc>, lang: &str) -> String {
    let Some(r) = resets_at.and_then(parse_time) else {
        return String::new();
    };
    let mins = (r - now).num_minutes().max(0);
    let (h, m) = (mins / 60, mins % 60);
    let span = match (h, zh(lang)) {
        (0, true) => format!("{m} 分钟"),
        (0, false) => format!("{m}m"),
        (h, true) if h >= 48 => format!("{} 天", h / 24),
        (h, false) if h >= 48 => format!("{}d", h / 24),
        (h, true) => format!("{h} 小时 {m} 分钟"),
        (h, false) => format!("{h}h {m}m"),
    };
    if zh(lang) {
        format!("，{span}后重置")
    } else {
        format!(", resets in {span}")
    }
}

/// Quota and sign-in events between two refreshes.
pub fn diff(
    prev: &[ProviderEntry],
    cur: &[ProviderEntry],
    prefs: &Prefs,
    now: DateTime<Utc>,
    lang: &str,
) -> Vec<Event> {
    let mut out = Vec::new();
    let ts = now.timestamp();
    for c in cur {
        let id = c.id();
        let Some(p) = prev.iter().find(|p| p.id() == id) else {
            continue;
        };
        let n = name(c);
        let mut push = |kind: EventKind,
                        title: String,
                        body: String,
                        dedupe: String,
                        remaining: Option<f64>| {
            out.push(Event {
                kind,
                provider: c.key.clone(),
                entry_id: id.clone(),
                title,
                body,
                dedupe,
                ts,
                remaining,
            })
        };

        // Sign-in changes.
        match (p.snap.status, c.snap.status) {
            (ProviderStatus::Ok | ProviderStatus::Stale, ProviderStatus::AuthRequired) => push(
                EventKind::AuthLost,
                if zh(lang) {
                    format!("{n} 需要重新登录")
                } else {
                    format!("{n} needs you to sign in")
                },
                c.snap.status_message.clone().unwrap_or_default(),
                format!("auth-lost:{id}:{}", now.format("%Y-%m-%d")),
                None,
            ),
            (ProviderStatus::AuthRequired, ProviderStatus::Ok) => push(
                EventKind::AuthRestored,
                if zh(lang) {
                    format!("{n} 已重新连接")
                } else {
                    format!("{n} is connected again")
                },
                String::new(),
                format!("auth-ok:{id}:{ts}"),
                None,
            ),
            _ => {}
        }
        if c.snap.status != ProviderStatus::Ok
            || c.quota_account() != p.quota_account()
            || (c.key == "cursor" && c.quota_account().is_empty())
        {
            continue;
        }

        for w in &c.snap.windows {
            let mut cycle = w.resets_at.clone().unwrap_or_default();
            if c.cursor_session.is_some() || c.grok_source.is_some() {
                cycle.push(':');
                cycle.push_str(c.quota_account());
            }
            let Some(pw) = find_window(p, w) else {
                continue;
            };

            // Resets: the reset time moved forward and usage dropped.
            if pw.resets_at != w.resets_at
                && pw.used_percent - w.used_percent >= 5.0
                && pw.used_percent >= 1.0
            {
                push(
                    EventKind::Reset,
                    if zh(lang) {
                        format!("{n}：{} 已重置", w.label)
                    } else {
                        format!("{n}: {} reset", w.label)
                    },
                    if zh(lang) {
                        format!("剩余 {:.0}%", w.remaining_percent)
                    } else {
                        format!("{:.0}% available again", w.remaining_percent)
                    },
                    format!("reset:{id}:{}:{cycle}", w.label),
                    Some(w.remaining_percent),
                );
                continue;
            }

            // Threshold crossings: report only the lowest level crossed this time.
            if w.remaining_percent <= 0.5 && pw.remaining_percent > 0.5 {
                push(
                    EventKind::Exhausted,
                    if zh(lang) {
                        format!("{n}：{} 已用完", w.label)
                    } else {
                        format!("{n}: {} used up", w.label)
                    },
                    when(w.resets_at.as_deref(), now, lang)
                        .trim_start_matches([',', '，', ' '])
                        .to_string(),
                    format!("exhausted:{id}:{}:{cycle}", w.label),
                    Some(w.remaining_percent),
                );
                continue;
            }
            let crossed = prefs
                .thresholds_for(&c.key)
                .iter()
                .copied()
                .filter(|t| {
                    w.remaining_percent <= f64::from(*t) && pw.remaining_percent > f64::from(*t)
                })
                .min();
            if let Some(t) = crossed {
                push(
                    EventKind::Threshold,
                    if zh(lang) {
                        format!("{n}：{} 剩余 {:.0}%", w.label, w.remaining_percent)
                    } else {
                        format!("{n}: {:.0}% of {} left", w.remaining_percent, w.label)
                    },
                    when(w.resets_at.as_deref(), now, lang)
                        .trim_start_matches([',', '，', ' '])
                        .to_string(),
                    format!("threshold:{id}:{}:{t}:{cycle}", w.label),
                    Some(w.remaining_percent),
                );
            }
        }

        // Plenty left shortly before a weekly reset: use it or lose it.
        let n_prefs = &prefs.notifications;
        for w in c
            .snap
            .windows
            .iter()
            .filter(|w| w.window_id == WindowId::Weekly)
        {
            let Some(r) = w.resets_at.as_deref().and_then(parse_time) else {
                continue;
            };
            let hours = (r - now).num_minutes() as f64 / 60.0;
            if hours > 0.0
                && hours <= f64::from(n_prefs.unused_hours)
                && w.remaining_percent >= f64::from(n_prefs.unused_percent)
            {
                push(
                    EventKind::UnusedBeforeReset,
                    if zh(lang) {
                        format!("{n}：{} 还剩 {:.0}%", w.label, w.remaining_percent)
                    } else {
                        format!(
                            "{n}: {:.0}% of {} still unused",
                            w.remaining_percent, w.label
                        )
                    },
                    when(w.resets_at.as_deref(), now, lang)
                        .trim_start_matches([',', '，', ' '])
                        .to_string(),
                    format!(
                        "unused:{id}:{}:{}",
                        w.label,
                        w.resets_at.clone().unwrap_or_default()
                    ),
                    Some(w.remaining_percent),
                );
            }
        }
    }
    out
}

fn incident_key(i: &Incident) -> String {
    format!("{}|{}", i.page, i.title)
}

pub fn incident_diff(
    prev: &[Incident],
    cur: &[Incident],
    now: DateTime<Utc>,
    lang: &str,
) -> Vec<Event> {
    let ts = now.timestamp();
    let mut out = Vec::new();
    for i in cur
        .iter()
        .filter(|i| !prev.iter().any(|p| incident_key(p) == incident_key(i)))
    {
        out.push(Event {
            kind: EventKind::IncidentOpened,
            provider: i.providers.first().cloned().unwrap_or_default(),
            entry_id: String::new(),
            title: i.title.clone(),
            body: if zh(lang) {
                format!("状态页：{}", i.page)
            } else {
                format!("Status page: {}", i.page)
            },
            dedupe: format!(
                "incident:{}:{}",
                incident_key(i),
                i.started_at.clone().unwrap_or_default()
            ),
            ts,
            remaining: None,
        });
    }
    for i in prev
        .iter()
        .filter(|p| !cur.iter().any(|c| incident_key(c) == incident_key(p)))
    {
        out.push(Event {
            kind: EventKind::IncidentResolved,
            provider: i.providers.first().cloned().unwrap_or_default(),
            entry_id: String::new(),
            title: if zh(lang) {
                format!("已恢复：{}", i.title)
            } else {
                format!("Resolved: {}", i.title)
            },
            body: String::new(),
            dedupe: format!("incident-resolved:{}:{ts}", incident_key(i)),
            ts,
            remaining: None,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::{ok, Plan, WindowSpec};
    use crate::schema::DataMode;
    use chrono::Duration;

    fn entry(
        status: ProviderStatus,
        used: f64,
        resets: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> ProviderEntry {
        let w = WindowSpec::percent(
            WindowId::Session5h,
            "5-hour session",
            Some(18_000),
            used,
            Some(resets),
        )
        .build(now);
        let mut e = ok(
            "openai",
            Plan::subscription("ChatGPT Plus", Some(20.0)),
            DataMode::LiveOauth,
            now,
            vec![w],
        );
        e.snap.status = status;
        e
    }

    #[test]
    fn threshold_fires_once_at_lowest_level_crossed() {
        let now = Utc::now();
        let r = now + Duration::hours(2);
        let prefs = Prefs::default(); // thresholds 20 and 5
        let ev = diff(
            &[entry(ProviderStatus::Ok, 70.0, r, now)],
            &[entry(ProviderStatus::Ok, 96.0, r, now)],
            &prefs,
            now,
            "en",
        );
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].kind, EventKind::Threshold);
        assert!(ev[0].dedupe.contains(":5:"), "{}", ev[0].dedupe);
        assert_eq!(ev[0].title, "ChatGPT: 4% of 5-hour session left");
        assert!(ev[0].body.starts_with("resets in 1h") || ev[0].body.starts_with("resets in 2h"));
        // No crossing, no event.
        assert!(diff(
            &[entry(ProviderStatus::Ok, 96.0, r, now)],
            &[entry(ProviderStatus::Ok, 97.0, r, now)],
            &prefs,
            now,
            "en"
        )
        .is_empty());
    }

    #[test]
    fn exhaustion_reset_and_auth_events() {
        let now = Utc::now();
        let r = now + Duration::hours(2);
        let prefs = Prefs::default();
        let ev = diff(
            &[entry(ProviderStatus::Ok, 90.0, r, now)],
            &[entry(ProviderStatus::Ok, 100.0, r, now)],
            &prefs,
            now,
            "zh-CN",
        );
        assert_eq!(ev[0].kind, EventKind::Exhausted);
        assert!(ev[0].title.contains("已用完"));

        let next = now + Duration::hours(5);
        let ev = diff(
            &[entry(ProviderStatus::Ok, 100.0, r, now)],
            &[entry(ProviderStatus::Ok, 0.0, next, now)],
            &prefs,
            now,
            "en",
        );
        assert_eq!(ev[0].kind, EventKind::Reset);

        let mut lost = entry(ProviderStatus::AuthRequired, 0.0, r, now);
        lost.snap.windows.clear();
        let ev = diff(
            &[entry(ProviderStatus::Ok, 10.0, r, now)],
            &[lost.clone()],
            &prefs,
            now,
            "en",
        );
        assert_eq!(ev[0].kind, EventKind::AuthLost);
        let ev = diff(
            &[lost],
            &[entry(ProviderStatus::Ok, 10.0, r, now)],
            &prefs,
            now,
            "en",
        );
        assert_eq!(ev[0].kind, EventKind::AuthRestored);
    }

    #[test]
    fn unused_weekly_quota_before_reset() {
        let now = Utc::now();
        let r = now + Duration::hours(6);
        let w = WindowSpec::percent(WindowId::Weekly, "Weekly", Some(604_800), 30.0, Some(r))
            .build(now);
        let e = ok(
            "claude",
            Plan::subscription("Claude Max", None),
            DataMode::LiveOauth,
            now,
            vec![w],
        );
        let one = std::slice::from_ref(&e);
        let ev = diff(one, one, &Prefs::default(), now, "en");
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].kind, EventKind::UnusedBeforeReset);
    }

    #[test]
    fn incidents_open_and_resolve() {
        let now = Utc::now();
        let i = Incident {
            providers: vec!["claude".into()],
            page: "https://status.claude.com".into(),
            impact: "minor".into(),
            title: "Elevated errors".into(),
            url: None,
            started_at: Some("2026-12-02T03:00:00Z".into()),
        };
        let opened = incident_diff(&[], std::slice::from_ref(&i), now, "en");
        assert_eq!(opened[0].kind, EventKind::IncidentOpened);
        let resolved = incident_diff(&[i], &[], now, "en");
        assert_eq!(resolved[0].kind, EventKind::IncidentResolved);
    }
}
