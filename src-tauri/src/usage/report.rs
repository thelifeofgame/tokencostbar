//! Local-time usage analytics for the popover and the Usage & Spend window.
//! Unlike the v1 contract (UTC days), days here follow the user's clock.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use chrono::{DateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};

use super::{iso, ModelResolver, UsageRecord};
use crate::pricing::{PriceTable, TokenCounts};

const HOUR: i64 = 3600;
const DAY: i64 = 86_400;
const BLOCK: i64 = 5 * HOUR;
const MAX_SESSIONS: usize = 200;

#[derive(Deserialize, Clone, Copy, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ReportQuery {
    pub days: u32,
    /// Minutes east of UTC, e.g. 480 for UTC+8 (JS `-getTimezoneOffset()`).
    pub tz_offset_minutes: i32,
    /// Include projects, sessions and 5-hour blocks.
    #[serde(default)]
    pub detail: bool,
}

#[derive(Serialize, Clone, Copy, Default, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub reasoning: u64,
}

impl Tokens {
    fn add(&mut self, t: &TokenCounts) {
        self.input += t.input;
        self.output += t.output;
        self.cache_read += t.cache_read;
        self.cache_write += t.cache_write;
        self.reasoning += t.reasoning;
    }
}

/// Requests, tokens and API-equivalent cost of a group of records.
#[derive(Serialize, Clone, Default, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Totals {
    pub requests: u64,
    pub tokens: Tokens,
    pub cost_usd: f64,
    /// Requests whose model has no public price (counted as $0).
    pub unpriced_requests: u64,
}

impl Totals {
    fn add(&mut self, rec: &UsageRecord, cost: Option<f64>) {
        self.requests += 1;
        self.tokens.add(&rec.tokens);
        match cost {
            Some(c) => self.cost_usd += c,
            None => self.unpriced_requests += 1,
        }
    }
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct DayFact {
    /// Local calendar date, "YYYY-MM-DD".
    pub date: String,
    pub provider: String,
    pub model: String,
    #[serde(flatten)]
    pub totals: Totals,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct HourFact {
    /// Start of the local hour, ISO-8601 UTC.
    pub start: String,
    pub provider: String,
    pub model: String,
    #[serde(flatten)]
    pub totals: Totals,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ProjectFact {
    pub key: String,
    /// Directory name, qualified with its parent when two would read the same.
    pub label: String,
    pub last_at: String,
    pub providers: Vec<String>,
    #[serde(flatten)]
    pub totals: Totals,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SessionFact {
    pub session: String,
    pub provider: String,
    pub project: Option<String>,
    pub first_at: String,
    pub last_at: String,
    pub top_model: String,
    #[serde(flatten)]
    pub totals: Totals,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct BlockFact {
    pub provider: String,
    pub start: String,
    pub end: String,
    pub active: bool,
    #[serde(flatten)]
    pub totals: Totals,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct UsageReport {
    pub generated_at: String,
    pub tz_offset_minutes: i32,
    pub days: Vec<DayFact>,
    /// The last 48 local hours.
    pub hours: Vec<HourFact>,
    pub projects: Vec<ProjectFact>,
    pub sessions: Vec<SessionFact>,
    pub blocks: Vec<BlockFact>,
}

fn floor(v: i64, step: i64) -> i64 {
    v.div_euclid(step) * step
}

fn local_date(ts: i64, off: i64) -> String {
    Utc.timestamp_opt(floor(ts + off, DAY), 0)
        .single()
        .unwrap_or_default()
        .format("%Y-%m-%d")
        .to_string()
}

/// Folds agent worktrees back into their repository.
pub fn project_key(path: &str) -> String {
    let p = path.trim_end_matches(['/', '\\']);
    for marker in [
        "/.claude/worktrees/",
        "/.worktrees/",
        "\\.claude\\worktrees\\",
    ] {
        if let Some(i) = p.find(marker) {
            return p[..i].to_string();
        }
    }
    if let Some(i) = p.find("/.codex/worktrees/") {
        // ~/.codex/worktrees/<id>/<repo>: the repo name is the stable part.
        if let Some(repo) = p[i..].rsplit('/').next() {
            return format!("codex-worktree:{repo}");
        }
    }
    p.to_string()
}

fn last_segment(key: &str) -> &str {
    key.trim_start_matches("codex-worktree:")
        .rsplit(['/', '\\'])
        .find(|s| !s.is_empty())
        .unwrap_or(key)
}

fn parent_segment(key: &str) -> Option<&str> {
    let mut it = key.rsplit(['/', '\\']).filter(|s| !s.is_empty());
    it.next()?;
    it.next()
}

/// Per-session running totals: totals, first/last timestamp, project, requests per model.
type SessionAcc = (Totals, i64, i64, Option<String>, HashMap<String, u64>);

pub fn build<'a>(
    records: impl Iterator<Item = &'a UsageRecord>,
    q: &ReportQuery,
    now: DateTime<Utc>,
    prices: &PriceTable,
) -> UsageReport {
    let off = i64::from(q.tz_offset_minutes.clamp(-14 * 60, 14 * 60)) * 60;
    let days = i64::from(q.days.clamp(1, super::HISTORY_DAYS as u32));
    let now_ts = now.timestamp();
    let day_from = floor(now_ts + off, DAY) - (days - 1) * DAY - off;
    let hour_from = floor(now_ts + off, HOUR) - 47 * HOUR - off;
    let from = day_from.min(hour_from);

    let mut resolver = ModelResolver::new(prices);
    let mut day_agg: BTreeMap<(String, Arc<str>, String), Totals> = BTreeMap::new();
    let mut hour_agg: BTreeMap<(i64, Arc<str>, String), Totals> = BTreeMap::new();
    let mut projects: HashMap<String, (Totals, i64, Vec<Arc<str>>)> = HashMap::new();
    let mut sessions: HashMap<(Arc<str>, Arc<str>), SessionAcc> = HashMap::new();
    let mut by_provider: HashMap<Arc<str>, Vec<(i64, Totals)>> = HashMap::new();

    for rec in records.filter(|r| r.ts >= from) {
        let (model, cost) = resolver.cost(rec);
        if rec.ts >= hour_from {
            let start = floor(rec.ts + off, HOUR) - off;
            hour_agg
                .entry((start, rec.provider.clone(), model.clone()))
                .or_default()
                .add(rec, cost);
        }
        if rec.ts < day_from {
            continue;
        }
        day_agg
            .entry((local_date(rec.ts, off), rec.provider.clone(), model.clone()))
            .or_default()
            .add(rec, cost);
        if !q.detail {
            continue;
        }
        if let Some(p) = rec.project.as_deref() {
            let e = projects.entry(project_key(p)).or_default();
            e.0.add(rec, cost);
            e.1 = e.1.max(rec.ts);
            if !e.2.contains(&rec.provider) {
                e.2.push(rec.provider.clone());
            }
        }
        if let Some(s) = &rec.session {
            let e = sessions
                .entry((rec.provider.clone(), s.clone()))
                .or_insert_with(|| (Totals::default(), rec.ts, rec.ts, None, HashMap::new()));
            e.0.add(rec, cost);
            e.1 = e.1.min(rec.ts);
            e.2 = e.2.max(rec.ts);
            if e.3.is_none() {
                e.3 = rec.project.as_deref().map(project_key);
            }
            *e.4.entry(model.clone()).or_default() += 1;
        }
        if matches!(&*rec.provider, "claude" | "openai") {
            let mut t = Totals::default();
            t.add(rec, cost);
            by_provider
                .entry(rec.provider.clone())
                .or_default()
                .push((rec.ts, t));
        }
    }

    let mut report = UsageReport {
        generated_at: iso(now_ts),
        tz_offset_minutes: q.tz_offset_minutes,
        days: day_agg
            .into_iter()
            .map(|((date, provider, model), totals)| DayFact {
                date,
                provider: provider.to_string(),
                model,
                totals,
            })
            .collect(),
        hours: hour_agg
            .into_iter()
            .map(|((start, provider, model), totals)| HourFact {
                start: iso(start),
                provider: provider.to_string(),
                model,
                totals,
            })
            .collect(),
        ..Default::default()
    };
    if !q.detail {
        return report;
    }

    let mut label_count: HashMap<&str, usize> = HashMap::new();
    for k in projects.keys() {
        *label_count.entry(last_segment(k)).or_default() += 1;
    }
    let mut project_facts: Vec<ProjectFact> = projects
        .iter()
        .map(|(key, (totals, last, providers))| {
            let base = last_segment(key);
            let label = match parent_segment(key) {
                Some(parent) if label_count[base] > 1 => format!("{parent}/{base}"),
                _ => base.to_string(),
            };
            let mut providers: Vec<String> = providers.iter().map(|p| p.to_string()).collect();
            providers.sort();
            ProjectFact {
                key: key.clone(),
                label,
                last_at: iso(*last),
                providers,
                totals: totals.clone(),
            }
        })
        .collect();
    project_facts.sort_by(|a, b| b.totals.cost_usd.total_cmp(&a.totals.cost_usd));
    report.projects = project_facts;

    let mut session_facts: Vec<SessionFact> = sessions
        .into_iter()
        .map(
            |((provider, session), (totals, first, last, project, models))| {
                let top_model = models
                    .into_iter()
                    .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
                    .map(|m| m.0)
                    .unwrap_or_default();
                SessionFact {
                    session: session.to_string(),
                    provider: provider.to_string(),
                    project: project.as_deref().map(|p| last_segment(p).to_string()),
                    first_at: iso(first),
                    last_at: iso(last),
                    top_model,
                    totals,
                }
            },
        )
        .collect();
    session_facts.sort_by(|a, b| b.last_at.cmp(&a.last_at));
    session_facts.truncate(MAX_SESSIONS);
    report.sessions = session_facts;

    let mut blocks = Vec::new();
    for (provider, mut items) in by_provider {
        items.sort_by_key(|(ts, _)| *ts);
        let mut current: Option<(i64, i64, Totals)> = None;
        for (ts, t) in items {
            match current.as_mut() {
                Some((_, end, totals)) if ts < *end => {
                    totals.requests += t.requests;
                    totals.tokens.input += t.tokens.input;
                    totals.tokens.output += t.tokens.output;
                    totals.tokens.cache_read += t.tokens.cache_read;
                    totals.tokens.cache_write += t.tokens.cache_write;
                    totals.tokens.reasoning += t.tokens.reasoning;
                    totals.cost_usd += t.cost_usd;
                    totals.unpriced_requests += t.unpriced_requests;
                }
                _ => {
                    if let Some(done) = current.take() {
                        blocks.push((provider.clone(), done));
                    }
                    let start = floor(ts, HOUR);
                    current = Some((start, start + BLOCK, t));
                }
            }
        }
        if let Some(done) = current {
            blocks.push((provider.clone(), done));
        }
    }
    blocks.sort_by_key(|b| std::cmp::Reverse(b.1 .0));
    report.blocks = blocks
        .into_iter()
        .map(|(provider, (start, end, totals))| BlockFact {
            provider: provider.to_string(),
            start: iso(start),
            end: iso(end),
            active: now_ts < end,
            totals,
        })
        .collect();
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(ts: i64, provider: &str, project: Option<&str>, session: Option<&str>) -> UsageRecord {
        UsageRecord {
            ts,
            provider: provider.into(),
            model: "claude-opus-5-5".into(),
            project: project.map(Into::into),
            session: session.map(Into::into),
            account: None,
            tokens: TokenCounts {
                input: 100,
                output: 10,
                ..Default::default()
            },
        }
    }

    #[test]
    fn days_follow_local_time() {
        // 2026-12-01T20:00Z is already Dec 2 at UTC+8.
        let now = Utc.with_ymd_and_hms(2026, 12, 2, 3, 0, 0).unwrap();
        let late = Utc
            .with_ymd_and_hms(2026, 12, 1, 20, 0, 0)
            .unwrap()
            .timestamp();
        let early = Utc
            .with_ymd_and_hms(2026, 12, 1, 10, 0, 0)
            .unwrap()
            .timestamp();
        let recs = [
            rec(late, "claude", None, None),
            rec(early, "claude", None, None),
        ];
        let q = ReportQuery {
            days: 7,
            tz_offset_minutes: 480,
            detail: false,
        };
        let r = build(recs.iter(), &q, now, &PriceTable::bundled());
        let dates: Vec<&str> = r.days.iter().map(|d| d.date.as_str()).collect();
        assert_eq!(dates, vec!["2026-12-01", "2026-12-02"]);
        assert!(r
            .days
            .iter()
            .all(|d| d.totals.cost_usd > 0.0 && d.model == "claude-opus-5.5"));
        assert!(r.projects.is_empty() && r.sessions.is_empty());

        let utc = build(
            recs.iter(),
            &ReportQuery {
                tz_offset_minutes: 0,
                ..q
            },
            now,
            &PriceTable::bundled(),
        );
        assert_eq!(utc.days.len(), 1);
        assert_eq!(utc.days[0].totals.requests, 2);
    }

    #[test]
    fn projects_sessions_and_blocks() {
        let now = Utc.with_ymd_and_hms(2026, 12, 2, 12, 0, 0).unwrap();
        let t = |h: u32, m: u32| {
            Utc.with_ymd_and_hms(2026, 12, 2, h, m, 0)
                .unwrap()
                .timestamp()
        };
        let recs = [
            rec(t(1, 10), "claude", Some("/w/api"), Some("s1")),
            rec(
                t(2, 0),
                "claude",
                Some("/w/api/.claude/worktrees/fix-1"),
                Some("s1"),
            ),
            rec(t(5, 30), "claude", Some("/oss/api"), Some("s2")),
            rec(t(9, 0), "claude", Some("/w/web"), Some("s3")),
            rec(t(9, 5), "gemini", None, Some("g1")),
        ];
        let q = ReportQuery {
            days: 1,
            tz_offset_minutes: 0,
            detail: true,
        };
        let r = build(recs.iter(), &q, now, &PriceTable::bundled());

        let api = r.projects.iter().find(|p| p.key == "/w/api").unwrap();
        assert_eq!(api.totals.requests, 2, "worktree folds into its repo");
        assert_eq!(api.label, "w/api");
        assert!(r.projects.iter().any(|p| p.label == "oss/api"));
        assert!(r.projects.iter().any(|p| p.label == "web"));

        assert_eq!(r.sessions.len(), 4);
        assert_eq!(r.sessions[0].session, "g1", "newest first");
        let s1 = r.sessions.iter().find(|s| s.session == "s1").unwrap();
        assert_eq!(s1.totals.requests, 2);
        assert_eq!(s1.project.as_deref(), Some("api"));

        // Claude: 01:00–06:00 holds three records; 09:00 opens a second, still active block.
        let claude: Vec<_> = r.blocks.iter().filter(|b| b.provider == "claude").collect();
        assert_eq!(claude.len(), 2);
        assert_eq!(claude[1].totals.requests, 3);
        assert_eq!(claude[1].start, "2026-12-02T01:00:00Z");
        assert!(claude[0].active && !claude[1].active);
        assert!(r.blocks.iter().all(|b| b.provider != "gemini"));
    }

    #[test]
    fn project_keys() {
        assert_eq!(project_key("/r/app/.claude/worktrees/x"), "/r/app");
        assert_eq!(
            project_key("/Users/u/.codex/worktrees/ab12/tokenbar"),
            "codex-worktree:tokenbar"
        );
        assert_eq!(project_key("/r/app/"), "/r/app");
        assert_eq!(last_segment("codex-worktree:tokenbar"), "tokenbar");
    }
}
