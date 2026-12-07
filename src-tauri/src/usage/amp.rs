//! Amp threads saved locally as `~/.local/share/amp/threads/*.json`.

use serde::Deserialize;

use super::{parse_ts, ParseCtx, UsageRecord};
use crate::pricing::TokenCounts;

#[derive(Deserialize)]
struct Thread {
    id: Option<String>,
    #[serde(default)]
    messages: Vec<Message>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Message {
    role: Option<String>,
    message_id: Option<i64>,
    usage: Option<Usage>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Usage {
    model: Option<String>,
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
    #[serde(default)]
    cache_read_input_tokens: u64,
    #[serde(default)]
    cache_creation_input_tokens: u64,
    timestamp: Option<String>,
}

pub(super) fn parse_file(raw: &[u8], ctx: &ParseCtx) -> Vec<(String, UsageRecord)> {
    let Ok(t) = serde_json::from_slice::<Thread>(raw) else {
        return Vec::new();
    };
    let thread = t.id.unwrap_or_else(|| ctx.path.display().to_string());
    t.messages
        .into_iter()
        .enumerate()
        .filter(|(_, m)| m.role.as_deref() == Some("assistant"))
        .filter_map(|(i, m)| {
            let u = m.usage?;
            let ts = parse_ts(u.timestamp.as_deref()?)?;
            let n = m.message_id.unwrap_or(i as i64);
            Some((
                format!("amp:{thread}:{n}"),
                UsageRecord {
                    ts,
                    provider: ctx.provider.into(),
                    model: u.model.unwrap_or_else(|| "unknown".into()).into(),
                    project: None,
                    session: Some(thread.as_str().into()),
                    account: ctx.account.clone(),
                    tokens: TokenCounts {
                        input: u.input_tokens,
                        output: u.output_tokens,
                        cache_read: u.cache_read_input_tokens,
                        cache_write: u.cache_creation_input_tokens,
                        cache_write_1h: 0,
                        reasoning: 0,
                    },
                },
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn parses_assistant_usage() {
        let raw = br#"{"id":"T-1","created":1,"messages":[{"role":"user","messageId":0},{"role":"assistant","messageId":1,"usage":{"model":"claude-sonnet-5","inputTokens":10,"outputTokens":5,"cacheReadInputTokens":100,"cacheCreationInputTokens":20,"credits":0.1,"timestamp":"2026-12-01T10:00:00Z"}}]}"#;
        let ctx = ParseCtx {
            path: Path::new("T-1.json"),
            provider: "amp",
            account: None,
        };
        let out = parse_file(raw, &ctx);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0, "amp:T-1:1");
        assert_eq!(out[0].1.tokens.cache_write, 20);
        assert!(parse_file(b"[]", &ctx).is_empty());
    }
}
