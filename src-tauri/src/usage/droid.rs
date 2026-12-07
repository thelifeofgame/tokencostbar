//! Factory Droid: each session keeps a cumulative `tokenUsage` in
//! `~/.factory/sessions/**/<id>.settings.json`. The total is attributed to the
//! file's last write (the session's latest activity).

use serde::Deserialize;

use super::{ParseCtx, UsageRecord};
use crate::pricing::TokenCounts;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Settings {
    model: Option<String>,
    token_usage: Option<TokenUsage>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct TokenUsage {
    input_tokens: u64,
    output_tokens: u64,
    cache_creation_tokens: u64,
    cache_read_tokens: u64,
    thinking_tokens: u64,
}

pub(super) fn parse_file(raw: &[u8], mtime: i64, ctx: &ParseCtx) -> Vec<(String, UsageRecord)> {
    let Ok(s) = serde_json::from_slice::<Settings>(raw) else {
        return Vec::new();
    };
    let Some(u) = s.token_usage else {
        return Vec::new();
    };
    let name = ctx
        .path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let Some(id) = name.strip_suffix(".settings.json") else {
        return Vec::new();
    };
    let model = s
        .model
        .map(|m| m.trim_start_matches("custom:").to_string())
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| "unknown".into());
    vec![(
        format!("droid:{id}"),
        UsageRecord {
            ts: mtime,
            provider: ctx.provider.into(),
            model: model.into(),
            project: None,
            session: Some(id.into()),
            account: ctx.account.clone(),
            tokens: TokenCounts {
                input: u.input_tokens,
                output: u.output_tokens,
                cache_read: u.cache_read_tokens,
                cache_write: u.cache_creation_tokens,
                cache_write_1h: 0,
                reasoning: u.thinking_tokens,
            },
        },
    )]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn parses_cumulative_session_usage() {
        let raw = br#"{"model":"claude-opus-5-5","tokenUsage":{"inputTokens":900,"outputTokens":100,"cacheReadTokens":50,"thinkingTokens":7}}"#;
        let ctx = ParseCtx {
            path: Path::new("/x/abc.settings.json"),
            provider: "factory",
            account: None,
        };
        let out = parse_file(raw, 1_700_000_000, &ctx);
        assert_eq!(out[0].0, "droid:abc");
        assert_eq!(out[0].1.tokens.reasoning, 7);
        assert_eq!(out[0].1.ts, 1_700_000_000);
        let other = ParseCtx {
            path: Path::new("/x/abc.json"),
            provider: "factory",
            account: None,
        };
        assert!(parse_file(raw, 0, &other).is_empty());
    }
}
