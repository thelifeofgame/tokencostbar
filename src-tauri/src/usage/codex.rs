//! Codex CLI `~/.codex/sessions/**/*.jsonl`.
//!
//! Newer Codex writes one `token_usage_record` per model response (with a
//! `response_id`); older versions only emit cumulative `event_msg/token_count`
//! totals. A file uses the per-response records once it has any, otherwise
//! deltas of the cumulative totals. `token_count` events also carry the
//! latest 5h/weekly `rate_limits`, used as the offline quota fallback.

use memchr::memmem;
use serde::{Deserialize, Serialize};

use super::{parse_ts, ParseCtx, Records, UsageRecord};
use crate::pricing::TokenCounts;

/// Per-file parser state, persisted with the file cursor so a restart can
/// keep computing deltas from where it stopped.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct FileState {
    model: Option<String>,
    session: Option<String>,
    cwd: Option<String>,
    has_usage_records: bool,
    last_total: Option<RawUsage>,
    token_count_keys: Vec<String>,
}

impl FileState {
    pub(super) fn to_json(&self) -> Option<String> {
        let empty = self.model.is_none()
            && self.session.is_none()
            && self.cwd.is_none()
            && !self.has_usage_records
            && self.last_total.is_none()
            && self.token_count_keys.is_empty();
        (!empty).then(|| serde_json::to_string(self).unwrap_or_default())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CodexRateLimitWindow {
    pub used_percent: f64,
    pub window_seconds: Option<u64>,
    pub resets_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CodexRateLimitSample {
    pub observed_at: i64,
    pub plan_type: Option<String>,
    pub windows: Vec<CodexRateLimitWindow>,
}

#[derive(Deserialize, Serialize, Clone, Copy, Default, Debug, PartialEq, Eq)]
struct RawUsage {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    cached_input_tokens: u64,
    #[serde(default)]
    cache_write_input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
    #[serde(default)]
    reasoning_output_tokens: u64,
}

impl RawUsage {
    fn covers(&self, o: &RawUsage) -> bool {
        self.input_tokens >= o.input_tokens
            && self.cached_input_tokens >= o.cached_input_tokens
            && self.cache_write_input_tokens >= o.cache_write_input_tokens
            && self.output_tokens >= o.output_tokens
            && self.reasoning_output_tokens >= o.reasoning_output_tokens
    }

    fn minus(&self, o: &RawUsage) -> RawUsage {
        RawUsage {
            input_tokens: self.input_tokens - o.input_tokens,
            cached_input_tokens: self.cached_input_tokens - o.cached_input_tokens,
            cache_write_input_tokens: self.cache_write_input_tokens - o.cache_write_input_tokens,
            output_tokens: self.output_tokens - o.output_tokens,
            reasoning_output_tokens: self.reasoning_output_tokens - o.reasoning_output_tokens,
        }
    }

    /// OpenAI counts cached input inside `input_tokens` and reasoning inside `output_tokens`.
    fn counts(&self) -> TokenCounts {
        let reasoning = self.reasoning_output_tokens.min(self.output_tokens);
        TokenCounts {
            input: self
                .input_tokens
                .saturating_sub(self.cached_input_tokens + self.cache_write_input_tokens),
            output: self.output_tokens - reasoning,
            cache_read: self.cached_input_tokens,
            cache_write: self.cache_write_input_tokens,
            cache_write_1h: 0,
            reasoning,
        }
    }
}

#[derive(Deserialize)]
struct Line {
    timestamp: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    payload: Option<Payload>,
}

#[derive(Deserialize)]
struct Payload {
    #[serde(rename = "type")]
    kind: Option<String>,
    id: Option<String>,
    cwd: Option<String>,
    model: Option<String>,
    response_id: Option<String>,
    usage: Option<RawUsage>,
    info: Option<Info>,
    rate_limits: Option<RawRateLimits>,
}

#[derive(Deserialize)]
struct Info {
    total_token_usage: Option<RawUsage>,
    last_token_usage: Option<RawUsage>,
}

#[derive(Deserialize)]
struct RawRateLimits {
    primary: Option<RawWindow>,
    secondary: Option<RawWindow>,
    plan_type: Option<String>,
}

#[derive(Deserialize)]
struct RawWindow {
    used_percent: Option<f64>,
    window_minutes: Option<u64>,
    resets_at: Option<i64>,
    resets_in_seconds: Option<i64>,
}

pub(super) fn handle_line(
    line: &[u8],
    ctx: &ParseCtx,
    offset: u64,
    state: &mut FileState,
    records: &mut Records,
    rate_limits: &mut Option<CodexRateLimitSample>,
) {
    let interesting = memmem::find(line, b"token_usage_record").is_some()
        || memmem::find(line, b"token_count").is_some()
        || memmem::find(line, b"turn_context").is_some()
        || memmem::find(line, b"session_meta").is_some();
    if !interesting {
        return;
    }
    let Ok(l) = serde_json::from_slice::<Line>(line) else {
        return;
    };
    let Some(p) = l.payload else { return };
    let Some(ts) = l.timestamp.as_deref().and_then(parse_ts) else {
        return;
    };

    match l.kind.as_deref() {
        Some("session_meta") => {
            state.session = p.id.filter(|s| !s.is_empty()).or(state.session.take());
            state.cwd = p.cwd.filter(|c| !c.is_empty()).or(state.cwd.take());
        }
        Some("turn_context") => {
            if let Some(m) = p.model.filter(|m| !m.is_empty()) {
                state.model = Some(m);
            }
            if let Some(c) = p.cwd.filter(|c| !c.is_empty()) {
                state.cwd = Some(c);
            }
        }
        Some("token_usage_record") => {
            if !state.has_usage_records {
                state.has_usage_records = true;
                for k in state.token_count_keys.drain(..) {
                    records.remove(&k);
                }
            }
            let Some(usage) = p.usage else { return };
            let key = match p.response_id {
                Some(r) => format!("codex:{r}"),
                None => format!("codex:{}:{offset}", ctx.path.display()),
            };
            records.upsert(key, record(ts, ctx, state, &usage));
        }
        Some("event_msg") if p.kind.as_deref() == Some("token_count") => {
            if let Some(rl) = p.rate_limits {
                update_rate_limits(rate_limits, ts, rl);
            }
            if state.has_usage_records {
                return;
            }
            let Some(info) = p.info else { return };
            let delta = match (info.total_token_usage, state.last_total) {
                (Some(total), Some(prev)) if total == prev => return, // repeated event
                (Some(total), Some(prev)) if total.covers(&prev) => total.minus(&prev),
                (Some(total), Some(_)) => info.last_token_usage.unwrap_or(total), // counter reset
                (Some(total), None) => total,
                (None, _) => match info.last_token_usage {
                    Some(last) => last,
                    None => return,
                },
            };
            if let Some(total) = info.total_token_usage {
                state.last_total = Some(total);
            }
            let key = format!("codex-tc:{}:{offset}", ctx.path.display());
            state.token_count_keys.push(key.clone());
            records.upsert(key, record(ts, ctx, state, &delta));
        }
        _ => {}
    }
}

fn record(ts: i64, ctx: &ParseCtx, state: &FileState, usage: &RawUsage) -> UsageRecord {
    UsageRecord {
        ts,
        provider: ctx.provider.into(),
        model: state.model.as_deref().unwrap_or("unknown").into(),
        project: state.cwd.as_deref().map(Into::into),
        session: state.session.as_deref().map(Into::into),
        account: ctx.account.clone(),
        tokens: usage.counts(),
    }
}

fn update_rate_limits(slot: &mut Option<CodexRateLimitSample>, ts: i64, rl: RawRateLimits) {
    if slot.as_ref().is_some_and(|s| s.observed_at > ts) {
        return;
    }
    let windows: Vec<CodexRateLimitWindow> = [rl.primary, rl.secondary]
        .into_iter()
        .flatten()
        .filter_map(|w| {
            Some(CodexRateLimitWindow {
                used_percent: w.used_percent?,
                window_seconds: w.window_minutes.map(|m| m * 60),
                resets_at: w.resets_at.or(w.resets_in_seconds.map(|s| ts + s)),
            })
        })
        .collect();
    if windows.is_empty() {
        return;
    }
    *slot = Some(CodexRateLimitSample {
        observed_at: ts,
        plan_type: rl.plan_type,
        windows,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::Path;

    const TURN: &str = r#"{"timestamp":"2026-09-05T02:20:40.000Z","type":"turn_context","payload":{"cwd":"/x","model":"gpt-5.1-codex"}}"#;

    fn token_count(
        ts: &str,
        total_in: u64,
        total_cached: u64,
        total_out: u64,
        total_reason: u64,
    ) -> String {
        format!(
            r#"{{"timestamp":"{ts}","type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"input_tokens":{total_in},"cached_input_tokens":{total_cached},"output_tokens":{total_out},"reasoning_output_tokens":{total_reason},"total_tokens":0}},"last_token_usage":null}},"rate_limits":{{"primary":{{"used_percent":12.5,"window_minutes":300,"resets_at":1788592843}},"secondary":{{"used_percent":46,"window_minutes":10080,"resets_at":1788749307}},"plan_type":"plus"}}}}}}"#
        )
    }

    fn run(lines: &[String]) -> (HashMap<String, UsageRecord>, Option<CodexRateLimitSample>) {
        let mut state = FileState::default();
        let mut records = Records::default();
        let mut rl = None;
        let mut off = 0;
        let ctx = ParseCtx {
            path: Path::new("s.jsonl"),
            provider: "openai",
            account: None,
        };
        for l in lines {
            handle_line(l.as_bytes(), &ctx, off, &mut state, &mut records, &mut rl);
            off += l.len() as u64 + 1;
        }
        (records.map, rl)
    }

    #[test]
    fn cumulative_token_counts_become_deltas() {
        let lines = vec![
            TURN.to_string(),
            token_count("2026-09-05T02:20:53.998Z", 36554, 0, 98, 26),
            token_count("2026-09-05T02:20:54.100Z", 36554, 0, 98, 26), // duplicate event
            token_count("2026-09-05T02:21:08.573Z", 77203, 36352, 533, 26),
        ];
        let (records, rl) = run(&lines);
        assert_eq!(records.len(), 2);
        let mut total = TokenCounts::default();
        records.values().for_each(|r| total.add(&r.tokens));
        assert_eq!(total.input + total.cache_read, 77203);
        assert_eq!(total.cache_read, 36352);
        assert_eq!(total.output + total.reasoning, 533);
        assert_eq!(total.reasoning, 26);
        assert!(records.values().all(|r| &*r.model == "gpt-5.1-codex"));
        assert!(records.values().all(|r| r.project.as_deref() == Some("/x")));

        let rl = rl.unwrap();
        assert_eq!(rl.plan_type.as_deref(), Some("plus"));
        assert_eq!(rl.windows[0].window_seconds, Some(18000));
        assert_eq!(rl.windows[0].used_percent, 12.5);
        assert_eq!(rl.windows[1].resets_at, Some(1788749307));
    }

    #[test]
    fn usage_records_supersede_token_counts() {
        let rec = |ts: &str, rid: &str, input: u64, cached: u64, out: u64| {
            format!(
                r#"{{"timestamp":"{ts}","type":"token_usage_record","payload":{{"response_id":"{rid}","usage":{{"input_tokens":{input},"cached_input_tokens":{cached},"cache_write_input_tokens":0,"output_tokens":{out},"reasoning_output_tokens":0,"total_tokens":0}}}}}}"#
            )
        };
        let lines = vec![
            TURN.to_string(),
            token_count("2026-09-05T02:20:47.000Z", 36554, 0, 98, 26),
            rec("2026-09-05T02:20:48.797Z", "resp_a", 36554, 0, 98),
            token_count("2026-09-05T02:20:53.998Z", 36554, 0, 98, 26),
            rec("2026-09-05T02:21:08.568Z", "resp_b", 40649, 36352, 435),
            rec("2026-09-05T02:21:08.568Z", "resp_b", 40649, 36352, 435),
        ];
        let (records, rl) = run(&lines);
        assert_eq!(records.len(), 2, "{:?}", records.keys().collect::<Vec<_>>());
        assert!(records.contains_key("codex:resp_a") && records.contains_key("codex:resp_b"));
        assert_eq!(records["codex:resp_b"].tokens.input, 40649 - 36352);
        assert!(rl.is_some());
    }

    #[test]
    fn session_meta_and_state_survive_a_restart() {
        let meta = r#"{"timestamp":"2026-09-05T02:20:39.000Z","type":"session_meta","payload":{"id":"019a-sess","cwd":"/repo","cli_version":"0.170.0"}}"#;
        let mut state = FileState::default();
        let mut records = Records::default();
        let mut rl = None;
        let ctx = ParseCtx {
            path: Path::new("s.jsonl"),
            provider: "openai",
            account: Some("codex-work".into()),
        };
        let first = token_count("2026-09-05T02:20:53.998Z", 100, 0, 10, 0);
        for (i, l) in [meta.to_string(), TURN.to_string(), first]
            .iter()
            .enumerate()
        {
            handle_line(
                l.as_bytes(),
                &ctx,
                i as u64 * 1000,
                &mut state,
                &mut records,
                &mut rl,
            );
        }
        // Persist and reload the per-file state, then continue the cumulative counter.
        let mut state: FileState = serde_json::from_str(&state.to_json().unwrap()).unwrap();
        let next = token_count("2026-09-05T02:21:53.998Z", 150, 0, 15, 0);
        handle_line(
            next.as_bytes(),
            &ctx,
            9000,
            &mut state,
            &mut records,
            &mut rl,
        );
        let mut total = TokenCounts::default();
        records.values().for_each(|r| total.add(&r.tokens));
        assert_eq!(total.input, 150, "second event adds only its delta");
        let r = records.values().next().unwrap();
        assert_eq!(r.session.as_deref(), Some("019a-sess"));
        assert_eq!(r.project.as_deref(), Some("/x"), "turn_context cwd wins");
        assert_eq!(r.account.as_deref(), Some("codex-work"));
        assert!(FileState::default().to_json().is_none());
    }
}
