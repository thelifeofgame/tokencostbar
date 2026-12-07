//! Goose: per-session accumulated token totals in Goose's `sessions.db`.

use super::{ParseCtx, UsageRecord};
use crate::pricing::TokenCounts;

fn model_name(config: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(config).ok()?;
    v.get("model_name")
        .or_else(|| v.get("model"))
        .and_then(|m| m.as_str())
        .map(str::to_string)
}

fn parse_created(s: &str) -> Option<i64> {
    super::parse_ts(s).or_else(|| {
        chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S")
            .ok()
            .map(|d| d.and_utc().timestamp())
    })
}

pub(super) fn read_db(
    path: &std::path::Path,
    ctx: &ParseCtx,
) -> rusqlite::Result<Vec<(String, UsageRecord)>> {
    let uri = format!("file:{}?mode=ro", path.display());
    let conn = rusqlite::Connection::open_with_flags(
        uri,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_URI,
    )?;
    let _ = conn.busy_timeout(std::time::Duration::from_secs(2));
    let mut stmt = conn.prepare(
        "SELECT id, model_config_json, created_at,
                COALESCE(accumulated_input_tokens, input_tokens, 0),
                COALESCE(accumulated_output_tokens, output_tokens, 0)
         FROM sessions WHERE model_config_json IS NOT NULL AND TRIM(model_config_json) != ''",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, i64>(4)?,
        ))
    })?;
    Ok(rows
        .flatten()
        .filter_map(|(id, config, created, input, output)| {
            let ts = parse_created(&created)?;
            Some((
                format!("goose:{id}"),
                UsageRecord {
                    ts,
                    provider: ctx.provider.into(),
                    model: model_name(&config)
                        .unwrap_or_else(|| "unknown".into())
                        .into(),
                    project: None,
                    session: Some(id.as_str().into()),
                    account: ctx.account.clone(),
                    tokens: TokenCounts {
                        input: input.max(0) as u64,
                        output: output.max(0) as u64,
                        ..Default::default()
                    },
                },
            ))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn reads_session_totals() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("sessions.db");
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(
            r#"CREATE TABLE sessions (id TEXT PRIMARY KEY, model_config_json TEXT, created_at TEXT, input_tokens INTEGER, output_tokens INTEGER, accumulated_input_tokens INTEGER, accumulated_output_tokens INTEGER);
               INSERT INTO sessions VALUES ('20261201_1','{"model_name":"gpt-6"}','2026-12-01 10:00:00',5,1,500,90);
               INSERT INTO sessions VALUES ('x','',  '2026-12-01 10:00:00',5,1,5,1);"#,
        )
        .unwrap();
        drop(conn);
        let ctx = ParseCtx {
            path: Path::new("sessions.db"),
            provider: "goose",
            account: None,
        };
        let out = read_db(&db, &ctx).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].1.tokens.input, 500);
        assert_eq!(&*out[0].1.model, "gpt-6");
    }
}
