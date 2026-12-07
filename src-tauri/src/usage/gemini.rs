//! Gemini CLI chat recordings: `~/.gemini/tmp/<project>/chats/session-*.json`.
//! Each file is a JSON document rewritten as the session grows.

use serde::Deserialize;

use super::{parse_ts, ParseCtx, UsageRecord};
use crate::pricing::TokenCounts;

#[derive(Deserialize)]
struct ChatFile {
    #[serde(rename = "sessionId")]
    session_id: Option<String>,
    #[serde(default)]
    messages: Vec<Message>,
}

#[derive(Deserialize)]
struct Message {
    id: Option<String>,
    timestamp: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    model: Option<String>,
    tokens: Option<Tokens>,
}

/// `input` includes `cached`; `thoughts` are billed as output but reported separately.
#[derive(Deserialize)]
struct Tokens {
    #[serde(default)]
    input: u64,
    #[serde(default)]
    output: u64,
    #[serde(default)]
    cached: u64,
    #[serde(default)]
    thoughts: u64,
}

pub(super) fn parse_file(raw: &[u8], ctx: &ParseCtx) -> Vec<(String, UsageRecord)> {
    let Ok(file) = serde_json::from_slice::<ChatFile>(raw) else {
        return Vec::new();
    };
    let session = file
        .session_id
        .unwrap_or_else(|| ctx.path.display().to_string());
    file.messages
        .into_iter()
        .enumerate()
        .filter(|(_, m)| m.kind.as_deref() == Some("gemini"))
        .filter_map(|(i, m)| {
            let t = m.tokens?;
            let ts = parse_ts(m.timestamp.as_deref()?)?;
            let key = format!("gemini:{session}:{}", m.id.unwrap_or_else(|| i.to_string()));
            let tokens = TokenCounts {
                input: t.input.saturating_sub(t.cached),
                output: t.output,
                cache_read: t.cached,
                cache_write: 0,
                cache_write_1h: 0,
                reasoning: t.thoughts,
            };
            let model = m.model.unwrap_or_else(|| "gemini-unknown".into());
            Some((
                key,
                UsageRecord {
                    ts,
                    provider: ctx.provider.into(),
                    model: model.into(),
                    project: None,
                    session: Some(session.as_str().into()),
                    account: ctx.account.clone(),
                    tokens,
                },
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn ctx(p: &str) -> ParseCtx<'_> {
        ParseCtx {
            path: Path::new(p),
            provider: "gemini",
            account: None,
        }
    }

    #[test]
    fn parses_gemini_messages_only() {
        let raw = br#"{"sessionId":"s1","messages":[
            {"id":"u1","timestamp":"2026-12-01T10:00:00Z","type":"user","content":"hello"},
            {"id":"g1","timestamp":"2026-12-01T10:00:05Z","type":"gemini","model":"gemini-2.5-pro","content":"hi","tokens":{"input":1200,"output":80,"cached":1000,"thoughts":40,"tool":0,"total":1320}}
        ]}"#;
        let out = parse_file(raw, &ctx("session-1.json"));
        assert_eq!(out.len(), 1);
        let (key, r) = &out[0];
        assert_eq!(key, "gemini:s1:g1");
        assert_eq!(r.tokens.input, 200);
        assert_eq!(r.tokens.cache_read, 1000);
        assert_eq!(r.tokens.reasoning, 40);
        assert_eq!(&*r.model, "gemini-2.5-pro");
        assert_eq!(r.session.as_deref(), Some("s1"));
        assert!(parse_file(b"{broken", &ctx("x")).is_empty());
    }
}
