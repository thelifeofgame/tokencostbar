//! Claude Code `~/.claude/projects/**/*.jsonl` assistant-message usage.

use serde::Deserialize;

use super::{parse_ts, ParseCtx, UsageRecord};
use crate::pricing::TokenCounts;

#[derive(Deserialize)]
struct Line {
    #[serde(rename = "type")]
    kind: Option<String>,
    timestamp: Option<String>,
    #[serde(rename = "requestId")]
    request_id: Option<String>,
    #[serde(rename = "sessionId")]
    session_id: Option<String>,
    cwd: Option<String>,
    message: Option<Message>,
}

#[derive(Deserialize)]
struct Message {
    id: Option<String>,
    model: Option<String>,
    usage: Option<Usage>,
}

#[derive(Deserialize)]
struct Usage {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
    cache_read_input_tokens: Option<u64>,
    cache_creation: Option<CacheCreation>,
    output_tokens_details: Option<OutputDetails>,
}

#[derive(Deserialize)]
struct CacheCreation {
    ephemeral_1h_input_tokens: Option<u64>,
}

#[derive(Deserialize)]
struct OutputDetails {
    thinking_tokens: Option<u64>,
}

pub(super) fn parse_line(
    line: &[u8],
    ctx: &ParseCtx,
    offset: u64,
) -> Option<(String, UsageRecord)> {
    // Cheap pre-filter: most lines are prompts/tool output without usage.
    memchr::memmem::find(line, b"\"usage\"")?;
    let l: Line = serde_json::from_slice(line).ok()?;
    if l.kind.as_deref() != Some("assistant") {
        return None;
    }
    let msg = l.message?;
    let u = msg.usage?;
    let model = msg.model.filter(|m| !m.is_empty() && m != "<synthetic>")?;
    let ts = parse_ts(l.timestamp.as_deref()?)?;

    let output_all = u.output_tokens.unwrap_or(0);
    let reasoning = u
        .output_tokens_details
        .and_then(|d| d.thinking_tokens)
        .unwrap_or(0)
        .min(output_all);
    let cache_write = u.cache_creation_input_tokens.unwrap_or(0);
    let tokens = TokenCounts {
        input: u.input_tokens.unwrap_or(0),
        output: output_all - reasoning,
        cache_read: u.cache_read_input_tokens.unwrap_or(0),
        cache_write,
        cache_write_1h: u
            .cache_creation
            .and_then(|c| c.ephemeral_1h_input_tokens)
            .unwrap_or(0)
            .min(cache_write),
        reasoning,
    };
    let key = match (msg.id, l.request_id) {
        (Some(id), Some(req)) => format!("claude:{id}:{req}"),
        (Some(id), None) => format!("claude:{id}"),
        _ => format!("claude:{}:{offset}", ctx.path.display()),
    };
    Some((
        key,
        UsageRecord {
            ts,
            provider: ctx.provider.into(),
            model: model.into(),
            project: l.cwd.filter(|c| !c.is_empty()).map(Into::into),
            session: l.session_id.filter(|s| !s.is_empty()).map(Into::into),
            account: ctx.account.clone(),
            tokens,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn ctx() -> ParseCtx<'static> {
        ParseCtx {
            path: Path::new("x.jsonl"),
            provider: "claude",
            account: None,
        }
    }

    #[test]
    fn ignores_non_assistant_and_synthetic_lines() {
        let p = &ctx();
        let user = br#"{"type":"user","message":{"role":"user","usage":{"input_tokens":3}}}"#;
        assert!(parse_line(user, p, 0).is_none());
        let synth = br#"{"type":"assistant","timestamp":"2026-12-01T00:00:00Z","message":{"id":"m","model":"<synthetic>","usage":{"input_tokens":0,"output_tokens":0}}}"#;
        assert!(parse_line(synth, p, 0).is_none());
        assert!(parse_line(b"not json \"usage\"", p, 0).is_none());
    }

    #[test]
    fn splits_thinking_out_of_output() {
        let line = br#"{"type":"assistant","requestId":"r1","timestamp":"2026-12-01T11:05:30.308Z","message":{"id":"msg_1","model":"claude-opus-5-5","usage":{"input_tokens":2,"cache_creation_input_tokens":47634,"cache_read_input_tokens":43115,"output_tokens":925,"output_tokens_details":{"thinking_tokens":267},"cache_creation":{"ephemeral_1h_input_tokens":47634,"ephemeral_5m_input_tokens":0}}}}"#;
        let (key, r) = parse_line(line, &ctx(), 0).unwrap();
        assert_eq!(key, "claude:msg_1:r1");
        assert_eq!(r.tokens.output, 658);
        assert_eq!(r.tokens.reasoning, 267);
        assert_eq!(r.tokens.cache_write, 47634);
        assert_eq!(r.tokens.cache_write_1h, 47634);
        assert_eq!(r.tokens.cache_read, 43115);
        assert_eq!(&*r.model, "claude-opus-5-5");
    }
}
