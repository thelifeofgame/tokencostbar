//! Incremental local log scanner. Reads only token counters, model ids,
//! timestamps and the session's working directory from CLI session logs;
//! prompt/response content is never kept.
//!
//! Parsed records live in memory for fast aggregation and are mirrored to the
//! SQLite store (`take_changes`), so restarts resume from saved cursors.

mod amp;
mod antigravity;
mod claude;
mod codex;
mod droid;
mod gemini;
mod goose;
mod opencode;
pub mod report;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{File, Metadata};
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, TimeZone, Utc};

use crate::pricing::{normalize_model_id, ModelPrice, PriceTable, TokenCounts};
use crate::schema::{Granularity, UsageBucket};
use crate::store::{StoredCursor, StoredRecord};

pub use codex::CodexRateLimitSample;
#[cfg(test)]
pub use codex::CodexRateLimitWindow;
pub use report::{ReportQuery, UsageReport};

/// How far back records are kept in memory and first-time scans reach.
pub const HISTORY_DAYS: i64 = 400;
const HISTORY_SECS: i64 = HISTORY_DAYS * 86_400;
const HOURLY_SPAN_HOURS: i64 = 48;
/// The v1 snapshot covers at most 30 days.
pub const MAX_DAYS: u32 = 30;

#[derive(Clone, Debug)]
pub struct UsageRecord {
    pub ts: i64,
    /// Provider key, e.g. "claude", "openai", "gemini".
    pub provider: Arc<str>,
    pub model: Arc<str>,
    /// Working directory of the session, when the log records it.
    pub project: Option<Arc<str>>,
    pub session: Option<Arc<str>>,
    /// Label of a non-default config dir (multi-account), `None` for the default.
    pub account: Option<Arc<str>>,
    pub tokens: TokenCounts,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogKind {
    ClaudeJsonl,
    CodexJsonl,
    GeminiChatJson,
    /// `root.dir` is the database file itself.
    OpenCodeDb,
    OpenCodeMessageJson,
    AmpThreadJson,
    DroidSettings,
    /// `root.dir` is the database file itself.
    GooseDb,
    /// One SQLite database per conversation, directly under `root.dir`.
    AntigravityDb,
}

impl LogKind {
    fn single_db(self) -> bool {
        matches!(self, LogKind::OpenCodeDb | LogKind::GooseDb)
    }

    /// Formats rewritten in place: re-parse the whole file when it changes.
    fn whole_file(self) -> bool {
        matches!(
            self,
            LogKind::GeminiChatJson
                | LogKind::OpenCodeMessageJson
                | LogKind::AmpThreadJson
                | LogKind::DroidSettings
        )
    }
}

/// Latest write of a SQLite database, including its WAL.
fn db_mtime(path: &Path) -> Option<SystemTime> {
    let main = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    let wal = std::fs::metadata(PathBuf::from(wal))
        .and_then(|m| m.modified())
        .ok();
    main.max(wal)
}

#[derive(Clone, Debug)]
pub struct LogRoot {
    pub provider: &'static str,
    pub dir: PathBuf,
    pub kind: LogKind,
    pub account: Option<Arc<str>>,
}

#[derive(Default)]
struct FileCursor {
    offset: u64,
    len: u64,
    mtime: Option<SystemTime>,
    codex: codex::FileState,
}

/// Record map plus the keys changed since the last `take_changes`.
#[derive(Default)]
pub struct Records {
    map: HashMap<String, UsageRecord>,
    dirty: HashSet<String>,
    removed: HashSet<String>,
}

impl Records {
    /// Inserts a record; duplicates (same message/response id seen in several
    /// lines or files) keep the element-wise maximum of their token counters.
    pub fn upsert(&mut self, key: String, rec: UsageRecord) {
        if rec.tokens.is_zero() {
            return;
        }
        match self.map.get_mut(&key) {
            Some(existing) => {
                let before = existing.tokens;
                existing.tokens.max_merge(&rec.tokens);
                let mut changed = existing.tokens != before;
                if existing.project.is_none() && rec.project.is_some() {
                    existing.project = rec.project;
                    changed = true;
                }
                if existing.session.is_none() && rec.session.is_some() {
                    existing.session = rec.session;
                    changed = true;
                }
                if changed {
                    self.dirty.insert(key);
                }
            }
            None => {
                self.removed.remove(&key);
                self.dirty.insert(key.clone());
                self.map.insert(key, rec);
            }
        }
    }

    pub fn remove(&mut self, key: &str) {
        if self.map.remove(key).is_some() {
            self.dirty.remove(key);
            self.removed.insert(key.to_string());
        }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn values(&self) -> impl Iterator<Item = &UsageRecord> {
        self.map.values()
    }
}

#[derive(Default)]
pub struct UsageIndex {
    records: Records,
    files: HashMap<PathBuf, FileCursor>,
    dirty_files: HashSet<PathBuf>,
    detected: HashSet<&'static str>,
    codex_rate_limits: Option<CodexRateLimitSample>,
    interned: HashSet<Arc<str>>,
}

/// One scan's worth of changes for the store.
#[derive(Default)]
pub struct ScanChanges {
    pub upserts: Vec<StoredRecord>,
    pub removed: Vec<String>,
    pub cursors: Vec<StoredCursor>,
}

impl ScanChanges {
    pub fn is_empty(&self) -> bool {
        self.upserts.is_empty() && self.removed.is_empty() && self.cursors.is_empty()
    }
}

pub(crate) fn parse_ts(s: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(s).ok().map(|d| d.timestamp())
}

fn system_time_ns(t: SystemTime) -> Option<i64> {
    t.duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_nanos() as i64)
}

impl UsageIndex {
    /// Rebuilds the index from the store, so no log needs re-reading.
    pub fn restore(
        records: Vec<StoredRecord>,
        cursors: Vec<StoredCursor>,
        codex_rate_limits: Option<CodexRateLimitSample>,
    ) -> Self {
        let mut idx = UsageIndex {
            codex_rate_limits,
            ..Default::default()
        };
        for r in records {
            let rec = UsageRecord {
                ts: r.ts,
                provider: idx.intern(&r.provider),
                model: idx.intern(&r.model),
                project: r.project.as_deref().map(|p| idx.intern(p)),
                session: r.session.as_deref().map(|s| idx.intern(s)),
                account: r.account.as_deref().map(|a| idx.intern(a)),
                tokens: r.tokens,
            };
            idx.records.map.insert(r.key, rec);
        }
        for c in cursors {
            let codex = c
                .state
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_default();
            idx.files.insert(
                PathBuf::from(&c.path),
                FileCursor {
                    offset: c.offset,
                    len: c.len,
                    mtime: c
                        .mtime_ns
                        .map(|ns| UNIX_EPOCH + Duration::from_nanos(ns.max(0) as u64)),
                    codex,
                },
            );
        }
        idx
    }

    fn intern(&mut self, s: &str) -> Arc<str> {
        if let Some(a) = self.interned.get(s) {
            return a.clone();
        }
        let a: Arc<str> = s.into();
        self.interned.insert(a.clone());
        a
    }

    pub fn scan(&mut self, roots: &[LogRoot], now: i64) {
        let cutoff = SystemTime::now() - Duration::from_secs(HISTORY_SECS as u64);
        for root in roots {
            if root.kind.single_db() {
                if root.dir.is_file() {
                    self.detected.insert(root.provider);
                    if let Err(e) = self.scan_db(root, &root.dir) {
                        log::debug!("skip {}: {e}", root.dir.display());
                    }
                }
                continue;
            }
            if !root.dir.is_dir() {
                continue;
            }
            self.detected.insert(root.provider);
            let mut files = walkdir::WalkDir::new(&root.dir).follow_links(false);
            if root.kind == LogKind::AntigravityDb {
                files = files.max_depth(1);
            }
            for entry in files.into_iter().flatten() {
                if !entry.file_type().is_file() || !matches_kind(entry.path(), root.kind) {
                    continue;
                }
                if root.kind == LogKind::AntigravityDb {
                    // The WAL may be recent even when the main file is old.
                    let _ = self.scan_db(root, entry.path());
                    continue;
                }
                let Ok(meta) = entry.metadata() else { continue };
                if meta.modified().is_ok_and(|m| m < cutoff) {
                    continue;
                }
                if let Err(e) = self.scan_file(root, entry.path(), &meta) {
                    log::debug!("skip {}: {e}", entry.path().display());
                }
            }
        }
        self.records.map.retain(|_, r| r.ts >= now - HISTORY_SECS);
    }

    fn scan_file(&mut self, root: &LogRoot, path: &Path, meta: &Metadata) -> std::io::Result<()> {
        let len = meta.len();
        let mtime = meta.modified().ok();
        let cursor = self.files.entry(path.to_path_buf()).or_default();
        let records = &mut self.records;
        let ctx = ParseCtx {
            path,
            provider: root.provider,
            account: root.account.clone(),
        };

        if root.kind.whole_file() {
            // Whole-file JSON rewritten in place: re-parse on any change, dedupe by message id.
            if cursor.len == len && cursor.mtime == mtime {
                return Ok(());
            }
            let raw = std::fs::read(path)?;
            let parsed = match root.kind {
                LogKind::GeminiChatJson => gemini::parse_file(&raw, &ctx),
                LogKind::AmpThreadJson => amp::parse_file(&raw, &ctx),
                LogKind::DroidSettings => {
                    let ts = mtime
                        .and_then(system_time_ns)
                        .map_or(0, |ns| ns / 1_000_000_000);
                    droid::parse_file(&raw, ts, &ctx)
                }
                LogKind::OpenCodeMessageJson => std::str::from_utf8(&raw)
                    .ok()
                    .and_then(|s| opencode::record(s, None, None, &ctx))
                    .into_iter()
                    .collect(),
                _ => Vec::new(),
            };
            for (key, rec) in parsed {
                records.upsert(key, rec);
            }
            cursor.len = len;
            cursor.mtime = mtime;
            self.dirty_files.insert(path.to_path_buf());
            return Ok(());
        }

        if len < cursor.offset {
            // Truncated or replaced: start over. Keys are stable, so nothing double counts.
            *cursor = FileCursor::default();
        }
        if len == cursor.offset {
            if cursor.mtime != mtime {
                cursor.mtime = mtime;
                self.dirty_files.insert(path.to_path_buf());
            }
            return Ok(());
        }
        let mut file = File::open(path)?;
        file.seek(SeekFrom::Start(cursor.offset))?;
        let mut reader = BufReader::with_capacity(1 << 16, file);
        let mut buf = Vec::with_capacity(4096);
        let mut pos = cursor.offset;
        loop {
            buf.clear();
            let n = reader.read_until(b'\n', &mut buf)?;
            if n == 0 || buf.last() != Some(&b'\n') {
                break; // EOF, or a line still being written: pick it up next pass.
            }
            let line = &buf[..n - 1];
            match root.kind {
                LogKind::ClaudeJsonl => {
                    if let Some((key, rec)) = claude::parse_line(line, &ctx, pos) {
                        records.upsert(key, rec);
                    }
                }
                LogKind::CodexJsonl => codex::handle_line(
                    line,
                    &ctx,
                    pos,
                    &mut cursor.codex,
                    records,
                    &mut self.codex_rate_limits,
                ),
                _ => {}
            }
            pos += n as u64;
        }
        cursor.offset = pos;
        cursor.len = len;
        cursor.mtime = mtime;
        self.dirty_files.insert(path.to_path_buf());
        Ok(())
    }

    /// OpenCode reads newer rows; Goose and Antigravity re-read changed databases.
    fn scan_db(&mut self, root: &LogRoot, path: &Path) -> rusqlite::Result<()> {
        let mtime = db_mtime(path);
        let cursor = self.files.entry(path.to_path_buf()).or_default();
        if cursor.mtime.is_some() && cursor.mtime == mtime {
            return Ok(());
        }
        let ctx = ParseCtx {
            path,
            provider: root.provider,
            account: root.account.clone(),
        };
        let parsed = match root.kind {
            LogKind::OpenCodeDb => {
                let (recs, newest) = opencode::read_db(path, cursor.offset as i64, &ctx)?;
                cursor.offset = newest.max(0) as u64;
                recs
            }
            LogKind::GooseDb => goose::read_db(path, &ctx)?,
            LogKind::AntigravityDb => {
                let recs = antigravity::read_db(&ctx)?;
                // Lock-free read: retry next scan if the writer changed the snapshot.
                if db_mtime(path) != mtime {
                    return Ok(());
                }
                recs
            }
            _ => Vec::new(),
        };
        cursor.mtime = mtime;
        for (key, rec) in parsed {
            self.records.upsert(key, rec);
        }
        self.dirty_files.insert(path.to_path_buf());
        Ok(())
    }

    /// Changes since the previous call, in store form.
    pub fn take_changes(&mut self) -> ScanChanges {
        let upserts = self
            .records
            .dirty
            .drain()
            .filter_map(|key| {
                let r = self.records.map.get(&key)?;
                Some(StoredRecord {
                    ts: r.ts,
                    provider: r.provider.to_string(),
                    model: r.model.to_string(),
                    project: r.project.as_deref().map(str::to_string),
                    session: r.session.as_deref().map(str::to_string),
                    account: r.account.as_deref().map(str::to_string),
                    tokens: r.tokens,
                    key,
                })
            })
            .collect();
        let removed = self.records.removed.drain().collect();
        let cursors = self
            .dirty_files
            .drain()
            .filter_map(|path| {
                let c = self.files.get(&path)?;
                Some(StoredCursor {
                    path: path.display().to_string(),
                    offset: c.offset,
                    len: c.len,
                    mtime_ns: c.mtime.and_then(system_time_ns),
                    state: c.codex.to_json(),
                })
            })
            .collect();
        ScanChanges {
            upserts,
            removed,
            cursors,
        }
    }

    /// Providers whose local log directory exists (tool installed), with or without recent usage.
    pub fn detected(&self) -> &HashSet<&'static str> {
        &self.detected
    }

    pub fn codex_rate_limits(&self) -> Option<&CodexRateLimitSample> {
        self.codex_rate_limits.as_ref()
    }

    /// Newest record timestamp, used to tell whether an agent is working right now.
    pub fn latest_ts(&self) -> Option<i64> {
        self.records.values().map(|r| r.ts).max()
    }

    pub fn report(&self, q: &ReportQuery, now: DateTime<Utc>, prices: &PriceTable) -> UsageReport {
        report::build(self.records.values(), q, now, prices)
    }

    /// Hourly buckets for the last 48h plus daily buckets for the last `days`
    /// UTC days, keyed by provider and price-feed model id (contract v1).
    pub fn buckets(&self, now: DateTime<Utc>, days: u32, prices: &PriceTable) -> Vec<UsageBucket> {
        let days = days.clamp(1, MAX_DAYS) as i64;
        let now_ts = now.timestamp();
        let hour_from = floor(now_ts, 3600) - (HOURLY_SPAN_HOURS - 1) * 3600;
        let day_from = floor(now_ts, 86_400) - (days - 1) * 86_400;

        #[derive(Default)]
        struct Agg {
            requests: u64,
            tokens: TokenCounts,
            cost: f64,
            priced: bool,
        }
        let mut resolver = ModelResolver::new(prices);
        let mut agg: BTreeMap<(Granularity, i64, Arc<str>, String), Agg> = BTreeMap::new();

        for rec in self.records.values() {
            if rec.ts < hour_from.min(day_from) {
                continue;
            }
            let (model_id, cost) = resolver.cost(rec);
            let mut add = |gran: Granularity, start: i64| {
                let a = agg
                    .entry((gran, start, rec.provider.clone(), model_id.clone()))
                    .or_default();
                a.requests += 1;
                a.tokens.add(&rec.tokens);
                if let Some(c) = cost {
                    a.cost += c;
                    a.priced = true;
                }
            };
            if rec.ts >= hour_from {
                add(Granularity::Hour, floor(rec.ts, 3600));
            }
            if rec.ts >= day_from {
                add(Granularity::Day, floor(rec.ts, 86_400));
            }
        }

        agg.into_iter()
            .map(
                |((granularity, start, provider, model_id), a)| UsageBucket {
                    bucket_start: iso(start),
                    granularity,
                    provider_id: provider.to_string(),
                    model_id,
                    requests: a.requests,
                    input_tokens: a.tokens.input,
                    output_tokens: a.tokens.output,
                    cache_read_tokens: a.tokens.cache_read,
                    cache_write_tokens: a.tokens.cache_write,
                    reasoning_tokens: a.tokens.reasoning,
                    estimated_api_cost_usd: a.priced.then(|| (a.cost * 1e6).round() / 1e6),
                },
            )
            .collect()
    }
}

/// Shared by every log format: where the line came from.
pub(crate) struct ParseCtx<'a> {
    pub path: &'a Path,
    pub provider: &'static str,
    pub account: Option<Arc<str>>,
}

/// Caches price-feed resolution per raw model id.
pub(crate) struct ModelResolver<'a> {
    prices: &'a PriceTable,
    cache: HashMap<Arc<str>, (String, Option<&'a ModelPrice>)>,
}

impl<'a> ModelResolver<'a> {
    pub fn new(prices: &'a PriceTable) -> Self {
        ModelResolver {
            prices,
            cache: HashMap::new(),
        }
    }

    /// Price-feed model id and API-equivalent cost (`None` when unpriced).
    pub fn cost(&mut self, rec: &UsageRecord) -> (String, Option<f64>) {
        let prices = self.prices;
        let (id, price) = self.cache.entry(rec.model.clone()).or_insert_with(|| {
            match prices.resolve(&rec.model) {
                Some((id, p)) => (id.to_string(), Some(p)),
                None => (normalize_model_id(&rec.model), None),
            }
        });
        (
            id.clone(),
            price.map(|p| PriceTable::cost_usd(p, &rec.tokens)),
        )
    }
}

fn floor(ts: i64, step: i64) -> i64 {
    ts.div_euclid(step) * step
}

pub fn iso(ts: i64) -> String {
    Utc.timestamp_opt(ts, 0)
        .single()
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn matches_kind(path: &Path, kind: LogKind) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    match kind {
        LogKind::ClaudeJsonl | LogKind::CodexJsonl => name.ends_with(".jsonl"),
        LogKind::OpenCodeMessageJson | LogKind::AmpThreadJson => name.ends_with(".json"),
        LogKind::DroidSettings => name.ends_with(".settings.json"),
        LogKind::AntigravityDb => name.ends_with(".db") && name != "conversation_summaries.db",
        LogKind::OpenCodeDb | LogKind::GooseDb => false,
        LogKind::GeminiChatJson => {
            name.starts_with("session-")
                && name.ends_with(".json")
                && path
                    .parent()
                    .and_then(|p| p.file_name())
                    .is_some_and(|p| p == "chats")
        }
    }
}

/// Label for an extra account's config dir, e.g. `~/.codex-work` → "codex-work".
pub fn account_label(dir: &Path) -> Arc<str> {
    dir.file_name()
        .map(|n| n.to_string_lossy().trim_start_matches('.').to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| dir.display().to_string())
        .into()
}

/// Primary Claude config dirs (env or defaults) followed by extra accounts.
pub fn claude_dirs(extra: &[String]) -> Vec<(PathBuf, Option<Arc<str>>)> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    let primary: Vec<PathBuf> = match std::env::var("CLAUDE_CONFIG_DIR") {
        Ok(v) if !v.trim().is_empty() => v.split(',').map(|p| PathBuf::from(p.trim())).collect(),
        _ => vec![home.join(".claude"), home.join(".config").join("claude")],
    };
    with_accounts(primary, extra, &home)
}

/// Primary Codex home (`$CODEX_HOME` or `~/.codex`) followed by extra accounts.
pub fn codex_dirs(extra: &[String]) -> Vec<(PathBuf, Option<Arc<str>>)> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    let primary = vec![std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".codex"))];
    with_accounts(primary, extra, &home)
}

fn with_accounts(
    primary: Vec<PathBuf>,
    extra: &[String],
    home: &Path,
) -> Vec<(PathBuf, Option<Arc<str>>)> {
    let mut out: Vec<(PathBuf, Option<Arc<str>>)> =
        primary.into_iter().map(|d| (d, None)).collect();
    for d in extra.iter().map(|d| expand_home(d, home)) {
        if !out.iter().any(|(p, _)| *p == d) {
            let label = account_label(&d);
            out.push((d, Some(label)));
        }
    }
    out
}

/// Log locations for macOS / Windows / Linux: `CLAUDE_CONFIG_DIR`, `CODEX_HOME`
/// and the defaults, plus extra account dirs from preferences.
pub fn default_roots(extra_claude: &[String], extra_codex: &[String]) -> Vec<LogRoot> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    let mut roots = Vec::new();
    for (d, account) in claude_dirs(extra_claude) {
        roots.push(LogRoot {
            provider: "claude",
            dir: d.join("projects"),
            kind: LogKind::ClaudeJsonl,
            account,
        });
    }
    for (d, account) in codex_dirs(extra_codex) {
        roots.push(LogRoot {
            provider: "openai",
            dir: d.join("sessions"),
            kind: LogKind::CodexJsonl,
            account,
        });
    }

    let mut add = |provider: &'static str, dir: PathBuf, kind: LogKind| {
        roots.push(LogRoot {
            provider,
            dir,
            kind,
            account: None,
        })
    };
    add(
        "gemini",
        home.join(".gemini").join("tmp"),
        LogKind::GeminiChatJson,
    );
    for dir in ["antigravity", "antigravity-cli", "antigravity-ide"] {
        add(
            "antigravity",
            home.join(".gemini").join(dir).join("conversations"),
            LogKind::AntigravityDb,
        );
    }
    // OpenCode, Amp and Goose follow XDG paths on every platform.
    let share = home.join(".local").join("share");
    add(
        "opencode",
        share.join("opencode").join("opencode.db"),
        LogKind::OpenCodeDb,
    );
    add(
        "opencode",
        share.join("opencode").join("storage").join("message"),
        LogKind::OpenCodeMessageJson,
    );
    add(
        "amp",
        share.join("amp").join("threads"),
        LogKind::AmpThreadJson,
    );
    add(
        "factory",
        home.join(".factory").join("sessions"),
        LogKind::DroidSettings,
    );
    add(
        "goose",
        share.join("goose").join("sessions").join("sessions.db"),
        LogKind::GooseDb,
    );
    if let Some(cfg) = dirs::config_dir() {
        add(
            "goose",
            cfg.join("goose").join("sessions").join("sessions.db"),
            LogKind::GooseDb,
        );
    }
    roots
}

pub fn expand_home(p: &str, home: &Path) -> PathBuf {
    match p.strip_prefix("~/").or_else(|| p.strip_prefix("~\\")) {
        Some(rest) => home.join(rest),
        None => PathBuf::from(p),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn claude_line(id: &str, req: &str, ts: &str, out: u64) -> String {
        format!(
            r#"{{"type":"assistant","cwd":"/work/app","sessionId":"sess-1","requestId":"{req}","timestamp":"{ts}","message":{{"id":"{id}","model":"claude-opus-5-5","content":[{{"type":"text","text":"secret prompt text"}}],"usage":{{"input_tokens":10,"output_tokens":{out},"cache_read_input_tokens":1000,"cache_creation_input_tokens":200,"cache_creation":{{"ephemeral_1h_input_tokens":200,"ephemeral_5m_input_tokens":0}},"output_tokens_details":{{"thinking_tokens":5}}}}}}}}"#
        )
    }

    fn claude_root(dir: &Path) -> Vec<LogRoot> {
        vec![LogRoot {
            provider: "claude",
            dir: dir.join("projects"),
            kind: LogKind::ClaudeJsonl,
            account: None,
        }]
    }

    #[test]
    fn claude_scan_is_incremental_and_dedupes() {
        let dir = tempfile::tempdir().unwrap();
        let proj = dir.path().join("projects").join("p1");
        std::fs::create_dir_all(&proj).unwrap();
        let file = proj.join("s1.jsonl");
        let now = Utc::now();
        let ts = (now - chrono::Duration::minutes(30)).to_rfc3339();
        {
            let mut f = File::create(&file).unwrap();
            writeln!(f, "{}", claude_line("msg_1", "req_1", &ts, 20)).unwrap();
            // Same message streamed again with the final output count.
            writeln!(f, "{}", claude_line("msg_1", "req_1", &ts, 50)).unwrap();
            writeln!(f, r#"{{"type":"user","message":{{"content":"hi"}}}}"#).unwrap();
            // Partial trailing line (still being written) must not be consumed.
            write!(f, "{}", &claude_line("msg_2", "req_2", &ts, 7)[..40]).unwrap();
        }
        let roots = claude_root(dir.path());
        let mut idx = UsageIndex::default();
        idx.scan(&roots, now.timestamp());
        assert_eq!(idx.records.len(), 1);
        let r = idx.records.values().next().unwrap();
        assert_eq!(r.tokens.output, 45);
        assert_eq!(r.tokens.reasoning, 5);
        assert_eq!(r.tokens.cache_write_1h, 200);
        assert_eq!(r.project.as_deref(), Some("/work/app"));
        assert_eq!(r.session.as_deref(), Some("sess-1"));

        // Finish the partial line and append a duplicate of msg_1 in a resumed session file.
        {
            let mut f = std::fs::OpenOptions::new().write(true).open(&file).unwrap();
            let full = claude_line("msg_2", "req_2", &ts, 7);
            f.seek(SeekFrom::End(-40)).unwrap();
            writeln!(f, "{full}").unwrap();
            let mut f2 = File::create(proj.join("s2.jsonl")).unwrap();
            writeln!(f2, "{}", claude_line("msg_1", "req_1", &ts, 50)).unwrap();
        }
        idx.scan(&roots, now.timestamp());
        assert_eq!(idx.records.len(), 2);
        assert!(idx.detected().contains("claude"));

        let prices = PriceTable::bundled();
        let buckets = idx.buckets(now, 30, &prices);
        let hourly: Vec<_> = buckets
            .iter()
            .filter(|b| b.granularity == Granularity::Hour)
            .collect();
        let daily: Vec<_> = buckets
            .iter()
            .filter(|b| b.granularity == Granularity::Day)
            .collect();
        assert_eq!(hourly.iter().map(|b| b.requests).sum::<u64>(), 2);
        assert_eq!(daily.iter().map(|b| b.requests).sum::<u64>(), 2);
        assert!(buckets
            .iter()
            .all(|b| b.model_id == "claude-opus-5.5" && b.provider_id == "claude"));
        assert!(buckets.iter().all(|b| b.estimated_api_cost_usd.is_some()));
        assert!(hourly[0].bucket_start.ends_with(":00:00Z"));
        assert!(daily[0].bucket_start.ends_with("T00:00:00Z"));
    }

    #[test]
    fn restart_resumes_from_store_without_rereading() {
        let dir = tempfile::tempdir().unwrap();
        let proj = dir.path().join("projects").join("p1");
        std::fs::create_dir_all(&proj).unwrap();
        let file = proj.join("s1.jsonl");
        let now = Utc::now();
        let ts = (now - chrono::Duration::minutes(5)).to_rfc3339();
        std::fs::write(&file, format!("{}\n", claude_line("m1", "r1", &ts, 20))).unwrap();

        let store = crate::store::Store::in_memory();
        let roots = claude_root(dir.path());
        let mut idx = UsageIndex::default();
        idx.scan(&roots, now.timestamp());
        let ch = idx.take_changes();
        assert_eq!((ch.upserts.len(), ch.cursors.len()), (1, 1));
        store
            .save_scan(&ch.upserts, &ch.removed, &ch.cursors)
            .unwrap();
        assert!(idx.take_changes().is_empty());

        // A fresh process: restore, then scan only the appended line.
        let mut idx2 = UsageIndex::restore(
            store.load_records(0).unwrap(),
            store.load_cursors().unwrap(),
            None,
        );
        assert_eq!(idx2.records.len(), 1);
        {
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&file)
                .unwrap();
            writeln!(f, "{}", claude_line("m2", "r2", &ts, 30)).unwrap();
        }
        idx2.scan(&roots, now.timestamp());
        let ch = idx2.take_changes();
        assert_eq!(ch.upserts.len(), 1, "only the new line is parsed");
        assert_eq!(ch.upserts[0].key, "claude:m2:r2");
        assert_eq!(idx2.records.len(), 2);
    }

    #[test]
    fn records_outside_range_are_excluded() {
        let mut idx = UsageIndex::default();
        let now = Utc::now();
        let tokens = TokenCounts {
            input: 1,
            ..Default::default()
        };
        for (k, age_days) in [("a", 0i64), ("b", 3), ("c", 12)] {
            let ts = now.timestamp() - age_days * 86_400;
            idx.records.upsert(
                k.into(),
                UsageRecord {
                    ts,
                    provider: "openai".into(),
                    model: "gpt-5".into(),
                    project: None,
                    session: None,
                    account: None,
                    tokens,
                },
            );
        }
        let b = idx.buckets(now, 7, &PriceTable::bundled());
        let daily: u64 = b
            .iter()
            .filter(|b| b.granularity == Granularity::Day)
            .map(|b| b.requests)
            .sum();
        let hourly: u64 = b
            .iter()
            .filter(|b| b.granularity == Granularity::Hour)
            .map(|b| b.requests)
            .sum();
        assert_eq!(daily, 2);
        assert_eq!(hourly, 1);
    }

    #[test]
    fn account_labels_only_for_extra_dirs() {
        let home = Path::new("/Users/x");
        let dirs = with_accounts(
            vec![home.join(".codex")],
            &["~/.codex-work".into(), "/Users/x/.codex".into()],
            home,
        );
        assert_eq!(dirs.len(), 2);
        assert_eq!(dirs[0].1, None);
        assert_eq!(dirs[1].1.as_deref(), Some("codex-work"));
        assert_eq!(expand_home("~/a/b", home), home.join("a/b"));
        assert_eq!(expand_home("/abs", home), PathBuf::from("/abs"));
    }
}
