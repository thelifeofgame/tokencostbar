//! Durable local store (SQLite, WAL). Holds parsed usage records, log-file
//! cursors, quota samples and the event log, so a restart shows data at once
//! and history survives CLI log cleanup (Claude Code drops logs after 30 days).

use std::path::Path;
use std::sync::Mutex;

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::pricing::TokenCounts;

const SCHEMA_VERSION: i32 = 1;

pub struct Store {
    conn: Mutex<Connection>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StoredRecord {
    pub key: String,
    pub ts: i64,
    pub provider: String,
    pub model: String,
    pub project: Option<String>,
    pub session: Option<String>,
    pub account: Option<String>,
    pub tokens: TokenCounts,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StoredCursor {
    pub path: String,
    pub offset: u64,
    pub len: u64,
    pub mtime_ns: Option<i64>,
    /// Parser-specific state as JSON (e.g. Codex cumulative totals).
    pub state: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaSample {
    pub provider: String,
    pub account: String,
    pub window_id: String,
    pub ts: i64,
    pub used_percent: f64,
    pub resets_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredEvent {
    pub ts: i64,
    pub kind: String,
    pub provider: String,
    pub title: String,
    pub body: String,
}

impl Store {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        let store = Store {
            conn: Mutex::new(conn),
        };
        store.migrate()?;
        Ok(store)
    }

    #[cfg(test)]
    pub fn in_memory() -> Self {
        let store = Store {
            conn: Mutex::new(Connection::open_in_memory().unwrap()),
        };
        store.migrate().unwrap();
        store
    }

    /// Read-only handle for the CLI while the app may be writing.
    pub fn open_read_only(path: &Path) -> rusqlite::Result<Self> {
        let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        Ok(Store {
            conn: Mutex::new(conn),
        })
    }

    fn migrate(&self) -> rusqlite::Result<()> {
        let conn = self.conn.lock().unwrap();
        let version: i32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version >= SCHEMA_VERSION {
            return Ok(());
        }
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS usage_records (
                key TEXT PRIMARY KEY,
                ts INTEGER NOT NULL,
                provider TEXT NOT NULL,
                model TEXT NOT NULL,
                project TEXT,
                session TEXT,
                account TEXT,
                input INTEGER NOT NULL DEFAULT 0,
                output INTEGER NOT NULL DEFAULT 0,
                cache_read INTEGER NOT NULL DEFAULT 0,
                cache_write INTEGER NOT NULL DEFAULT 0,
                cache_write_1h INTEGER NOT NULL DEFAULT 0,
                reasoning INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS usage_records_ts ON usage_records(ts);
            CREATE TABLE IF NOT EXISTS file_cursors (
                path TEXT PRIMARY KEY,
                offset INTEGER NOT NULL,
                len INTEGER NOT NULL,
                mtime_ns INTEGER,
                state TEXT
            );
            CREATE TABLE IF NOT EXISTS quota_samples (
                provider TEXT NOT NULL,
                account TEXT NOT NULL,
                window_id TEXT NOT NULL,
                ts INTEGER NOT NULL,
                used_percent REAL NOT NULL,
                resets_at INTEGER,
                PRIMARY KEY (provider, account, window_id, ts)
            );
            CREATE TABLE IF NOT EXISTS events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                ts INTEGER NOT NULL,
                kind TEXT NOT NULL,
                provider TEXT NOT NULL,
                dedupe TEXT NOT NULL UNIQUE,
                title TEXT NOT NULL,
                body TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS kv (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
        )?;
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)
    }

    pub fn load_records(&self, since_ts: i64) -> rusqlite::Result<Vec<StoredRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT key, ts, provider, model, project, session, account,
                    input, output, cache_read, cache_write, cache_write_1h, reasoning
             FROM usage_records WHERE ts >= ?1",
        )?;
        let rows = stmt.query_map([since_ts], |r| {
            Ok(StoredRecord {
                key: r.get(0)?,
                ts: r.get(1)?,
                provider: r.get(2)?,
                model: r.get(3)?,
                project: r.get(4)?,
                session: r.get(5)?,
                account: r.get(6)?,
                tokens: TokenCounts {
                    input: r.get::<_, i64>(7)? as u64,
                    output: r.get::<_, i64>(8)? as u64,
                    cache_read: r.get::<_, i64>(9)? as u64,
                    cache_write: r.get::<_, i64>(10)? as u64,
                    cache_write_1h: r.get::<_, i64>(11)? as u64,
                    reasoning: r.get::<_, i64>(12)? as u64,
                },
            })
        })?;
        rows.collect()
    }

    pub fn load_cursors(&self) -> rusqlite::Result<Vec<StoredCursor>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt =
            conn.prepare("SELECT path, offset, len, mtime_ns, state FROM file_cursors")?;
        let rows = stmt.query_map([], |r| {
            Ok(StoredCursor {
                path: r.get(0)?,
                offset: r.get::<_, i64>(1)? as u64,
                len: r.get::<_, i64>(2)? as u64,
                mtime_ns: r.get(3)?,
                state: r.get(4)?,
            })
        })?;
        rows.collect()
    }

    /// Writes one scan's changes in a single transaction.
    pub fn save_scan(
        &self,
        upserts: &[StoredRecord],
        removed: &[String],
        cursors: &[StoredCursor],
    ) -> rusqlite::Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        {
            let mut up = tx.prepare(
                "INSERT INTO usage_records
                    (key, ts, provider, model, project, session, account,
                     input, output, cache_read, cache_write, cache_write_1h, reasoning)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
                 ON CONFLICT(key) DO UPDATE SET
                    ts = excluded.ts, provider = excluded.provider, model = excluded.model,
                    project = COALESCE(excluded.project, project),
                    session = COALESCE(excluded.session, session),
                    account = COALESCE(excluded.account, account),
                    input = excluded.input, output = excluded.output,
                    cache_read = excluded.cache_read, cache_write = excluded.cache_write,
                    cache_write_1h = excluded.cache_write_1h, reasoning = excluded.reasoning",
            )?;
            for r in upserts {
                let t = &r.tokens;
                up.execute(params![
                    r.key,
                    r.ts,
                    r.provider,
                    r.model,
                    r.project,
                    r.session,
                    r.account,
                    t.input as i64,
                    t.output as i64,
                    t.cache_read as i64,
                    t.cache_write as i64,
                    t.cache_write_1h as i64,
                    t.reasoning as i64
                ])?;
            }
            let mut del = tx.prepare("DELETE FROM usage_records WHERE key = ?1")?;
            for k in removed {
                del.execute([k])?;
            }
            let mut cur = tx.prepare(
                "INSERT INTO file_cursors (path, offset, len, mtime_ns, state)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(path) DO UPDATE SET offset = excluded.offset, len = excluded.len,
                    mtime_ns = excluded.mtime_ns, state = excluded.state",
            )?;
            for c in cursors {
                cur.execute(params![
                    c.path,
                    c.offset as i64,
                    c.len as i64,
                    c.mtime_ns,
                    c.state
                ])?;
            }
        }
        tx.commit()
    }

    /// Adds a sample unless the previous one for the window is identical and
    /// recent; keeps the table small while preserving every change.
    pub fn add_quota_sample(&self, s: &QuotaSample, min_gap_secs: i64) -> rusqlite::Result<bool> {
        let conn = self.conn.lock().unwrap();
        let last: Option<(i64, f64, Option<i64>)> = conn
            .query_row(
                "SELECT ts, used_percent, resets_at FROM quota_samples
                 WHERE provider = ?1 AND account = ?2 AND window_id = ?3
                 ORDER BY ts DESC LIMIT 1",
                params![s.provider, s.account, s.window_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        if let Some((ts, used, resets)) = last {
            let same = (used - s.used_percent).abs() < 0.05 && resets == s.resets_at;
            if s.ts <= ts || (same && s.ts - ts < min_gap_secs) {
                return Ok(false);
            }
        }
        conn.execute(
            "INSERT OR IGNORE INTO quota_samples (provider, account, window_id, ts, used_percent, resets_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![s.provider, s.account, s.window_id, s.ts, s.used_percent, s.resets_at],
        )?;
        Ok(true)
    }

    pub fn quota_samples(
        &self,
        provider: Option<&str>,
        since_ts: i64,
    ) -> rusqlite::Result<Vec<QuotaSample>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT provider, account, window_id, ts, used_percent, resets_at FROM quota_samples
             WHERE ts >= ?1 AND (?2 IS NULL OR provider = ?2) ORDER BY ts",
        )?;
        let rows = stmt.query_map(params![since_ts, provider], |r| {
            Ok(QuotaSample {
                provider: r.get(0)?,
                account: r.get(1)?,
                window_id: r.get(2)?,
                ts: r.get(3)?,
                used_percent: r.get(4)?,
                resets_at: r.get(5)?,
            })
        })?;
        rows.collect()
    }

    /// Records an event once per `dedupe` key; returns whether it is new.
    pub fn add_event(&self, e: &StoredEvent, dedupe: &str) -> rusqlite::Result<bool> {
        let conn = self.conn.lock().unwrap();
        let n = conn.execute(
            "INSERT OR IGNORE INTO events (ts, kind, provider, dedupe, title, body)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![e.ts, e.kind, e.provider, dedupe, e.title, e.body],
        )?;
        Ok(n > 0)
    }

    pub fn recent_events(&self, limit: u32) -> rusqlite::Result<Vec<StoredEvent>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT ts, kind, provider, title, body FROM events ORDER BY ts DESC, id DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map([limit], |r| {
            Ok(StoredEvent {
                ts: r.get(0)?,
                kind: r.get(1)?,
                provider: r.get(2)?,
                title: r.get(3)?,
                body: r.get(4)?,
            })
        })?;
        rows.collect()
    }

    pub fn kv_get(&self, key: &str) -> Option<String> {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT value FROM kv WHERE key = ?1", [key], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    pub fn kv_set(&self, key: &str, value: &str) -> rusqlite::Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO kv (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// Drops samples and events past their retention.
    pub fn prune(&self, samples_before: i64, events_before: i64) -> rusqlite::Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM quota_samples WHERE ts < ?1", [samples_before])?;
        conn.execute("DELETE FROM events WHERE ts < ?1", [events_before])?;
        Ok(())
    }

    /// Wipes everything TokenBar derived; the source logs are untouched.
    pub fn clear_all(&self) -> rusqlite::Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute_batch(
            "DELETE FROM usage_records; DELETE FROM file_cursors; DELETE FROM quota_samples;
             DELETE FROM events; DELETE FROM kv;",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(key: &str, ts: i64, out: u64) -> StoredRecord {
        StoredRecord {
            key: key.into(),
            ts,
            provider: "claude".into(),
            model: "claude-opus-5-5".into(),
            project: Some("/w/app".into()),
            session: Some("s1".into()),
            account: None,
            tokens: TokenCounts {
                output: out,
                ..Default::default()
            },
        }
    }

    #[test]
    fn scan_changes_round_trip() {
        let s = Store::in_memory();
        let cur = StoredCursor {
            path: "/a.jsonl".into(),
            offset: 10,
            len: 10,
            mtime_ns: Some(5),
            state: Some("{}".into()),
        };
        s.save_scan(
            &[rec("a", 100, 1), rec("b", 200, 2)],
            &[],
            std::slice::from_ref(&cur),
        )
        .unwrap();
        let mut upd = rec("a", 100, 9);
        upd.project = None; // a later sighting without cwd keeps the known project
        s.save_scan(&[upd], &["b".into()], &[]).unwrap();
        let all = s.load_records(0).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].tokens.output, 9);
        assert_eq!(all[0].project.as_deref(), Some("/w/app"));
        assert!(s.load_records(150).unwrap().is_empty());
        assert_eq!(s.load_cursors().unwrap(), vec![cur]);
    }

    #[test]
    fn quota_samples_skip_unchanged_repeats() {
        let s = Store::in_memory();
        let mut q = QuotaSample {
            provider: "openai".into(),
            account: "".into(),
            window_id: "session_5h".into(),
            ts: 1000,
            used_percent: 10.0,
            resets_at: Some(5000),
        };
        assert!(s.add_quota_sample(&q, 600).unwrap());
        q.ts = 1100;
        assert!(
            !s.add_quota_sample(&q, 600).unwrap(),
            "same value, too soon"
        );
        q.ts = 1700;
        assert!(
            s.add_quota_sample(&q, 600).unwrap(),
            "same value, gap elapsed"
        );
        q.ts = 1750;
        q.used_percent = 12.0;
        assert!(s.add_quota_sample(&q, 600).unwrap(), "changed value");
        assert_eq!(s.quota_samples(Some("openai"), 0).unwrap().len(), 3);
        assert!(s.quota_samples(Some("claude"), 0).unwrap().is_empty());
        s.prune(1600, 0).unwrap();
        assert_eq!(s.quota_samples(None, 0).unwrap().len(), 2);
    }

    #[test]
    fn events_dedupe_and_kv() {
        let s = Store::in_memory();
        let e = StoredEvent {
            ts: 1,
            kind: "threshold".into(),
            provider: "openai".into(),
            title: "t".into(),
            body: "b".into(),
        };
        assert!(s.add_event(&e, "openai:session_5h:20:5000").unwrap());
        assert!(!s.add_event(&e, "openai:session_5h:20:5000").unwrap());
        assert_eq!(s.recent_events(10).unwrap().len(), 1);
        s.kv_set("k", "v1").unwrap();
        s.kv_set("k", "v2").unwrap();
        assert_eq!(s.kv_get("k").as_deref(), Some("v2"));
        s.clear_all().unwrap();
        assert!(s.kv_get("k").is_none());
    }
}
