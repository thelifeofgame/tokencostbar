//! OpenCode: assistant messages in `~/.local/share/opencode/opencode.db`
//! (`message.data` JSON), read incrementally by `time_updated`, plus the
//! older one-file-per-message layout under `storage/message/`.

use serde::Deserialize;

use super::{ParseCtx, UsageRecord};
use crate::pricing::TokenCounts;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Message {
    id: Option<String>,
    #[serde(rename = "sessionID")]
    session_id: Option<String>,
    role: Option<String>,
    #[serde(rename = "modelID")]
    model_id: Option<String>,
    tokens: Option<Tokens>,
    time: Option<Time>,
    path: Option<MsgPath>,
}

#[derive(Deserialize)]
struct Tokens {
    #[serde(default)]
    input: u64,
    #[serde(default)]
    output: u64,
    #[serde(default)]
    reasoning: u64,
    cache: Option<Cache>,
}

#[derive(Deserialize)]
struct Cache {
    #[serde(default)]
    read: u64,
    #[serde(default)]
    write: u64,
}

#[derive(Deserialize)]
struct Time {
    created: Option<i64>,
}

#[derive(Deserialize)]
struct MsgPath {
    cwd: Option<String>,
}

/// `input` excludes cache reads/writes; `reasoning` is separate from `output`.
pub(super) fn record(
    raw: &str,
    id_hint: Option<&str>,
    session_hint: Option<&str>,
    ctx: &ParseCtx,
) -> Option<(String, UsageRecord)> {
    let m: Message = serde_json::from_str(raw).ok()?;
    if m.role.as_deref() != Some("assistant") {
        return None;
    }
    let t = m.tokens?;
    let cache = t.cache.unwrap_or(Cache { read: 0, write: 0 });
    let id = m.id.as_deref().or(id_hint)?;
    let ts = m.time?.created? / 1000;
    let tokens = TokenCounts {
        input: t.input,
        output: t.output,
        cache_read: cache.read,
        cache_write: cache.write,
        cache_write_1h: 0,
        reasoning: t.reasoning,
    };
    Some((
        format!("opencode:{id}"),
        UsageRecord {
            ts,
            provider: ctx.provider.into(),
            model: m
                .model_id
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "unknown".into())
                .into(),
            project: m
                .path
                .and_then(|p| p.cwd)
                .filter(|c| !c.is_empty())
                .map(Into::into),
            session: m.session_id.as_deref().or(session_hint).map(Into::into),
            account: ctx.account.clone(),
            tokens,
        },
    ))
}

/// Rows updated after `since_ms`; returns the records and the newest `time_updated`.
pub(super) fn read_db(
    path: &std::path::Path,
    since_ms: i64,
    ctx: &ParseCtx,
) -> rusqlite::Result<(Vec<(String, UsageRecord)>, i64)> {
    let uri = format!("file:{}?mode=ro", path.display());
    let conn = rusqlite::Connection::open_with_flags(
        uri,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_URI,
    )?;
    let _ = conn.busy_timeout(std::time::Duration::from_secs(2));
    let mut stmt = conn.prepare(
        "SELECT id, session_id, time_updated, data FROM message WHERE time_updated > ?1 ORDER BY time_updated",
    )?;
    let mut newest = since_ms;
    let mut out = Vec::new();
    let rows = stmt.query_map([since_ms], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, String>(3)?,
        ))
    })?;
    for row in rows.flatten() {
        let (id, session, updated, data) = row;
        newest = newest.max(updated);
        // Cheap filter before JSON parsing: only assistant replies carry usage.
        if !data.contains("\"assistant\"") {
            continue;
        }
        if let Some(r) = record(&data, Some(&id), Some(&session), ctx) {
            out.push(r);
        }
    }
    Ok((out, newest))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn reads_assistant_messages_incrementally() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("opencode.db");
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(
            r#"CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT NOT NULL, time_created INTEGER NOT NULL, time_updated INTEGER NOT NULL, data TEXT NOT NULL);
               INSERT INTO message VALUES ('m1','s1',1000,1000,'{"role":"user","time":{"created":1000}}');
               INSERT INTO message VALUES ('m2','s1',2000,2500,'{"role":"assistant","providerID":"anthropic","modelID":"claude-sonnet-5","tokens":{"total":50308,"input":48636,"output":8,"reasoning":4,"cache":{"write":0,"read":1664}},"time":{"created":1791605183286,"completed":1791605200699},"path":{"cwd":"/w/app","root":"/w/app"}}');"#,
        )
        .unwrap();
        drop(conn);
        let ctx = ParseCtx {
            path: Path::new("opencode.db"),
            provider: "opencode",
            account: None,
        };
        let (recs, newest) = read_db(&db, 0, &ctx).unwrap();
        assert_eq!(newest, 2500);
        assert_eq!(recs.len(), 1);
        let (key, r) = &recs[0];
        assert_eq!(key, "opencode:m2");
        assert_eq!(r.tokens.input, 48636);
        assert_eq!(r.tokens.cache_read, 1664);
        assert_eq!(r.tokens.reasoning, 4);
        assert_eq!(r.ts, 1791605183);
        assert_eq!(r.project.as_deref(), Some("/w/app"));
        assert_eq!(r.session.as_deref(), Some("s1"));
        let (again, _) = read_db(&db, newest, &ctx).unwrap();
        assert!(again.is_empty(), "nothing new after the cursor");
    }
}
