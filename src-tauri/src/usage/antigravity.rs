//! Antigravity IDE and CLI. Protobuf field numbers were inferred from real
//! conversation metadata and may change after an Antigravity upgrade.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use reqwest::Url;
use rusqlite::{config::DbConfig, Connection, OpenFlags};

use self::Field::{Bytes, Int};
use super::{ParseCtx, UsageRecord};
use crate::pricing::TokenCounts;

enum Field<'a> {
    Int(u64),
    Bytes(&'a [u8]),
}

fn varint(data: &mut &[u8]) -> Option<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = data.split_first()?;
        *data = rest;
        if shift == 63 && byte > 1 {
            return None;
        }
        value |= u64::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            return Some(value);
        }
    }
    None
}

struct Message<'a> {
    fields: Vec<(u64, Field<'a>)>,
}

fn decode(mut data: &[u8]) -> Option<Message<'_>> {
    let mut out = Vec::new();
    while !data.is_empty() {
        let tag = varint(&mut data)?;
        let number = tag >> 3;
        if number == 0 {
            return None;
        }
        match tag & 7 {
            0 => out.push((number, Int(varint(&mut data)?))),
            1 => data = data.get(8..)?,
            2 => {
                let len = usize::try_from(varint(&mut data)?).ok()?;
                out.push((number, Bytes(data.get(..len)?)));
                data = &data[len..];
            }
            5 => data = data.get(4..)?,
            _ => return None,
        }
    }
    Some(Message { fields: out })
}

impl<'a> Message<'a> {
    fn bytes(&self, number: u64) -> Option<&'a [u8]> {
        self.fields.iter().find_map(|f| match f {
            (n, Bytes(b)) if *n == number => Some(*b),
            _ => None,
        })
    }

    fn nested(&self, number: u64) -> Option<Message<'a>> {
        decode(self.bytes(number)?)
    }

    fn text(&self, number: u64) -> Option<&'a str> {
        let s = std::str::from_utf8(self.bytes(number)?).ok()?.trim();
        (!s.is_empty()).then_some(s)
    }
}

fn timestamp(metadata: &[u8]) -> Option<i64> {
    decode(metadata)?
        .nested(1)?
        .fields
        .into_iter()
        .find_map(|f| match f {
            (1, Int(s @ 1..=253_402_300_799)) => Some(s as i64),
            _ => None,
        })
}

fn tokens(usage: Message) -> Option<TokenCounts> {
    let mut t = TokenCounts::default();
    let mut total = 0;
    let mut visible = None;
    for field in usage.fields {
        match field {
            // The usage store uses signed SQLite integers.
            (2 | 3 | 5 | 9 | 10, Int(n)) if n > i64::MAX as u64 => return None,
            (2, Int(n)) => t.input = n,
            (3, Int(n)) => total = n,
            (5, Int(n)) => t.cache_read = n,
            (9, Int(n)) => t.reasoning = n,
            (10, Int(n)) => visible = Some(n),
            _ => {}
        }
    }
    t.output = visible.unwrap_or_else(|| total.saturating_sub(t.reasoning));
    (!t.is_zero()).then_some(t)
}

struct Generation<'a> {
    model: &'a str,
    tokens: TokenCounts,
    request_id: Option<&'a str>,
    step: Option<i64>,
}

fn generation(data: &[u8]) -> Option<Generation<'_>> {
    let g = decode(data)?.nested(1)?;
    let mut result = Generation {
        model: g.text(19)?,
        tokens: tokens(g.nested(4)?)?,
        request_id: None,
        step: None,
    };
    for field in g.fields {
        if let (20, Bytes(pair)) = field {
            let Some(pair) = decode(pair) else { continue };
            match pair.text(1) {
                Some("request_id") => result.request_id = pair.text(2),
                Some("last_step_index") => result.step = pair.text(2).and_then(|s| s.parse().ok()),
                _ => {}
            }
        }
    }
    Some(result)
}

fn open_db(path: &Path) -> rusqlite::Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI;
    if !path.with_extension("db-wal").is_file() {
        // Even a closed WAL-mode database must not gain new -wal or -shm files.
        let mut uri =
            Url::from_file_path(path).map_err(|_| rusqlite::Error::InvalidPath(path.into()))?;
        uri.set_query(Some("mode=ro&immutable=1"));
        return Connection::open_with_flags(uri.as_str(), flags);
    }

    // immutable=1 ignores live WAL frames. SQLite's no-lock VFS makes OS locks
    // no-ops; exclusive mode keeps the WAL index private in RAM, off the writer's -shm.
    let vfs = if cfg!(windows) {
        "win32-none"
    } else {
        "unix-none"
    };
    let conn = Connection::open_with_flags_and_vfs(path, flags, vfs)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    conn.pragma_update(None, "locking_mode", "EXCLUSIVE")?;
    Ok(conn)
}

fn project(path: &Path, cascade: &str) -> Option<Arc<str>> {
    let dir = path.parent()?;
    let summary = [dir.parent()?, dir].map(|p| p.join("conversation_summaries.db"));
    let conn = open_db(&summary.into_iter().find(|p| p.is_file())?).ok()?;
    let raw: String = conn
        .query_row(
            "SELECT CAST(workspace_uris AS TEXT) FROM conversation_summaries WHERE conversation_id = ?1",
            [cascade],
            |r| r.get(0),
        )
        .ok()?;
    let uris = serde_json::from_str::<Vec<String>>(&raw).unwrap_or_else(|_| vec![raw]);
    uris.iter()
        .filter(|uri| uri.starts_with("file://"))
        .find_map(|uri| {
            let path = Url::parse(uri).ok()?.to_file_path().ok()?;
            Some(path.to_str()?.into())
        })
}

pub(super) fn read_db(ctx: &ParseCtx) -> rusqlite::Result<Vec<(String, UsageRecord)>> {
    let Some(cascade) = ctx.path.file_stem().and_then(|s| s.to_str()) else {
        return Ok(Vec::new());
    };
    let conn = open_db(ctx.path)?;
    let mut steps = HashMap::new();
    let mut stmt = conn.prepare("SELECT idx, metadata FROM steps")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        if let (Ok(idx), Ok(metadata)) = (row.get::<_, i64>(0), row.get_ref(1)?.as_blob()) {
            if let Some(ts) = timestamp(metadata) {
                steps.insert(idx, ts);
            }
        }
    }
    let Some(&latest) = steps.values().max() else {
        return Ok(Vec::new());
    };
    let project = project(ctx.path, cascade);
    let session: Arc<str> = cascade.into();
    let mut out = Vec::new();
    let mut stmt = conn.prepare("SELECT idx, data FROM gen_metadata")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let Ok(data) = row.get_ref(1)?.as_blob() else {
            continue;
        };
        let Some(g) = generation(data) else { continue };
        let ts = g
            .step
            .and_then(|i| steps.get(&i))
            .copied()
            .unwrap_or(latest);
        let key = match g.request_id {
            Some(id) => format!("antigravity:{id}"),
            None => {
                let Ok(idx) = row.get::<_, i64>(0) else {
                    continue;
                };
                format!("antigravity:{cascade}:{idx}")
            }
        };
        out.push((
            key,
            UsageRecord {
                ts,
                provider: ctx.provider.into(),
                model: g.model.into(),
                project: project.clone(),
                session: Some(session.clone()),
                account: ctx.account.clone(),
                tokens: g.tokens,
            },
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pricing::PriceTable;
    use crate::usage::{LogKind, LogRoot, UsageIndex};
    use std::fs;

    const NOW: i64 = 1_790_000_000;

    fn var(mut n: u64) -> Vec<u8> {
        let mut bytes = vec![];
        while n >= 128 {
            bytes.push(n as u8 | 0x80);
            n >>= 7;
        }
        bytes.push(n as u8);
        bytes
    }

    fn int(n: u64, value: u64) -> Vec<u8> {
        [var(n << 3), var(value)].concat()
    }

    fn bytes(n: u64, value: &[u8]) -> Vec<u8> {
        [var(n << 3 | 2), var(value.len() as u64), value.to_vec()].concat()
    }

    fn pair(key: &str, value: &str) -> Vec<u8> {
        bytes(
            20,
            &[bytes(1, key.as_bytes()), bytes(2, value.as_bytes())].concat(),
        )
    }

    fn db(path: &Path) -> Connection {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(
            "CREATE TABLE gen_metadata(idx INTEGER, data BLOB);
             CREATE TABLE steps(idx INTEGER, metadata BLOB);",
        )
        .unwrap();
        conn
    }

    fn step(conn: &Connection, idx: i64, ts: i64) {
        let metadata = bytes(1, &int(1, ts as u64));
        conn.execute("INSERT INTO steps VALUES (?1, ?2)", (idx, metadata))
            .unwrap();
    }

    fn insert(conn: &Connection, idx: i64, fields: &[Vec<u8>]) {
        let data = bytes(1, &fields.concat());
        conn.execute("INSERT INTO gen_metadata VALUES (?1, ?2)", (idx, data))
            .unwrap();
    }

    fn root(dir: &Path) -> LogRoot {
        LogRoot {
            provider: "antigravity",
            dir: dir.into(),
            kind: LogKind::AntigravityDb,
            account: None,
        }
    }

    #[test]
    fn reads_usage_step_time_and_workspace() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("conversations");
        fs::create_dir(&dir).unwrap();
        let conn = db(&dir.join("cascade-1.db"));
        step(&conn, 7, NOW - 10);
        step(&conn, 8, NOW);
        let usage = [int(2, 15), int(5, 1500), int(3, 33), int(9, 30), int(10, 3)].concat();
        insert(
            &conn,
            1,
            &[
                bytes(4, &usage),
                vec![0x29, 0, 0, 0, 0, 0, 0, 0, 0, 0x35, 0, 0, 0, 0],
                bytes(19, b"gemini-3.8-flash-tiered"),
                pair("request_id", "req-1"),
                pair("last_step_index", "7"),
            ],
        );
        let project = tmp.path().join("project name");
        let uri = Url::from_file_path(&project).unwrap();
        let summary = Connection::open(tmp.path().join("conversation_summaries.db")).unwrap();
        summary
            .execute_batch(
                "CREATE TABLE conversation_summaries(conversation_id TEXT, workspace_uris TEXT)",
            )
            .unwrap();
        summary
            .execute(
                "INSERT INTO conversation_summaries VALUES ('cascade-1', ?1)",
                [format!(r#"["{uri}"]"#)],
            )
            .unwrap();

        let mut index = UsageIndex::default();
        index.scan(&[root(&dir)], NOW);
        let r = &index.records.map["antigravity:req-1"];
        assert_eq!(&*r.provider, "antigravity");
        assert_eq!(&*r.model, "gemini-3.8-flash-tiered");
        assert_eq!(r.ts, NOW - 10);
        assert_eq!(r.project.as_deref(), project.to_str());
        assert_eq!(r.session.as_deref(), Some("cascade-1"));
        assert_eq!(
            r.tokens,
            TokenCounts {
                input: 15,
                cache_read: 1500,
                output: 3,
                reasoning: 30,
                ..Default::default()
            }
        );
        let now = chrono::DateTime::from_timestamp(NOW, 0).unwrap();
        let buckets = index.buckets(now, 1, &PriceTable::bundled());
        assert!(buckets.iter().any(|b| b.provider_id == "antigravity"
            && b.model_id == "gemini-3.8-flash"
            && b.estimated_api_cost_usd.is_some()));
    }

    #[test]
    fn uses_total_only_when_visible_is_absent_and_falls_back_to_latest_step() {
        let tmp = tempfile::tempdir().unwrap();
        let conn = db(&tmp.path().join("abc.db"));
        step(&conn, 1, NOW - 30);
        step(&conn, 2, NOW);
        conn.execute_batch("INSERT INTO steps VALUES (3, x'')")
            .unwrap();
        for (idx, usage) in [
            (1, int(3, 12)),
            (2, [int(3, 12), int(9, 7)].concat()),
            (3, [int(3, 2), int(9, 7)].concat()),
            (4, [int(2, 1), int(3, 12), int(10, 0)].concat()),
        ] {
            insert(
                &conn,
                idx,
                &[
                    bytes(19, b"claude-sonnet-4-6-thinking"),
                    bytes(4, &usage),
                    pair("last_step_index", "3"),
                ],
            );
        }
        let mut index = UsageIndex::default();
        index.scan(&[root(tmp.path())], NOW);
        for (idx, output) in [(1, 12), (2, 5), (3, 0), (4, 0)] {
            let r = &index.records.map[&format!("antigravity:abc:{idx}")];
            assert_eq!((r.ts, r.tokens.output), (NOW, output));
            assert!(r.project.is_none());
        }
    }

    #[test]
    fn skips_incomplete_or_malformed_metadata() {
        let tmp = tempfile::tempdir().unwrap();
        let conn = db(&tmp.path().join("partial.db"));
        step(&conn, 1, NOW);
        insert(&conn, 1, &[bytes(4, &int(2, 1))]);
        insert(&conn, 2, &[bytes(19, b"gemini-3.8-flash")]);
        insert(&conn, 3, &[bytes(19, b" "), bytes(4, &int(3, 10))]);
        insert(&conn, 4, &[bytes(19, b"m"), bytes(4, &[])]);
        insert(&conn, 5, &[bytes(19, b"m"), bytes(4, &[16, 0x80])]);
        insert(&conn, 6, &[bytes(19, b"m"), bytes(4, &[0xff; 12])]);
        insert(&conn, 7, &[bytes(19, b"m"), bytes(4, &int(2, u64::MAX))]);
        let no_time = db(&tmp.path().join("missing-time.db"));
        insert(&no_time, 1, &[bytes(19, b"m"), bytes(4, &int(2, 42))]);
        let mut index = UsageIndex::default();
        index.scan(&[root(tmp.path())], NOW);
        let changes = index.take_changes();
        assert_eq!(changes.cursors.len(), 2);
        assert!(changes.upserts.is_empty());
    }

    #[test]
    fn reads_committed_frames_without_creating_sidecars() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("live #1.db");
        let conn = db(&path);
        conn.execute_batch("PRAGMA locking_mode=EXCLUSIVE; PRAGMA journal_mode=WAL;")
            .unwrap();
        step(&conn, 1, NOW);
        let record = [bytes(19, b"gemini-3.8-flash"), bytes(4, &int(2, 99))];
        insert(&conn, 1, &record);
        conn.execute_batch("BEGIN IMMEDIATE").unwrap();
        insert(&conn, 2, &record);
        let roots = [root(tmp.path())];
        let mut live = UsageIndex::default();
        live.scan(&roots, NOW);
        assert_eq!(live.records.len(), 1);
        assert!(!path.with_extension("db-shm").exists());
        conn.execute_batch("COMMIT").unwrap();
        drop(conn);

        let mut closed = UsageIndex::default();
        closed.scan(&roots, NOW);
        assert_eq!(closed.records.len(), 2);
        assert!(!path.with_extension("db-shm").exists());
        assert!(!path.with_extension("db-wal").exists());
    }

    #[test]
    fn deduplicates_databases_and_rescans_only_changed_wal() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("ide.db");
        let wal = path.with_extension("db-wal");
        let backup = tmp.path().join("old-backup");
        fs::create_dir(&backup).unwrap();
        let writer = db(&path);
        writer.execute_batch("PRAGMA journal_mode=WAL;").unwrap();
        let model = bytes(19, b"gemini-3.8-flash-n");
        let usage = bytes(4, &int(2, 100));
        let record = [model.clone(), usage.clone(), pair("request_id", "same")];
        for conn in [&writer, &db(&tmp.path().join("copy.db"))] {
            step(conn, 1, NOW);
            insert(conn, 1, &record);
        }
        let ignored = db(&backup.join("ignored.db"));
        step(&ignored, 1, NOW);
        insert(&ignored, 1, &[model.clone(), usage.clone()]);

        let roots = [root(tmp.path())];
        let mut index = UsageIndex::default();
        let files = [path.clone(), wal.clone(), path.with_extension("db-shm")];
        let before = files.each_ref().map(|p| fs::read(p).unwrap());
        index.scan(&roots, NOW);
        assert_eq!(files.each_ref().map(|p| fs::read(p).unwrap()), before);
        let changes = index.take_changes();
        assert_eq!((changes.cursors.len(), changes.upserts.len()), (2, 1));
        assert_eq!(changes.upserts[0].key, "antigravity:same");
        let mut index = UsageIndex::restore(changes.upserts, changes.cursors, None);
        index.scan(&roots, NOW);
        assert!(index.take_changes().is_empty());

        insert(&writer, 2, &[model, usage]);
        // Force a distinct WAL timestamp even on coarse filesystems.
        let changed = std::time::SystemTime::now() + std::time::Duration::from_secs(2);
        fs::OpenOptions::new()
            .write(true)
            .open(&wal)
            .unwrap()
            .set_modified(changed)
            .unwrap();
        index.scan(&roots, NOW);
        let changes = index.take_changes();
        assert_eq!((changes.cursors.len(), changes.upserts.len()), (1, 1));
        assert_eq!(changes.upserts[0].key, "antigravity:ide:2");
        assert_eq!(index.records.len(), 2);
    }
}
