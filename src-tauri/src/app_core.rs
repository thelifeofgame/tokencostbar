//! Shared application state, independent of Tauri so the HTTP bridge, the CLI
//! and tests can use it directly.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use chrono::{DateTime, Local, Utc};
use serde::Serialize;

use crate::catalog;
use crate::events::{self, Event};
use crate::forecast::{self, Forecast};
use crate::prefs::{Prefs, PrefsStore, TrayWindow};
use crate::pricing::{PriceSource, PriceTable};
use crate::providers::claude::{keychain_login_status, KeychainLoginStatus};
use crate::providers::{CollectContext, ProviderCollector, ProviderEntry};
use crate::schema::{
    Platform, ProviderStatus, QuotaWindow, SnapshotSource, TokenBarSnapshotV1, WindowId, APP_NAME,
    APP_VERSION, SCHEMA_VERSION,
};
use crate::settings::{self, KeychainItem, KeychainReadError};
use crate::status_pages::{self, Incident};
use crate::store::{QuotaSample, Store, StoredEvent};
use crate::usage::{ReportQuery, UsageIndex, UsageReport, HISTORY_DAYS};

pub const DASHBOARD_URL: &str = "https://tokencostsai.com/tokenbar/";
const COLLECT_TIMEOUT: Duration = Duration::from_secs(45);
const SAMPLE_MIN_GAP_SECS: i64 = 600;
const STATUS_POLL_SECS: i64 = 600;
const MAX_BACKOFF_SECS: i64 = 1800;

/// Broadcast to the bridge's `/v1/events` stream.
#[derive(Serialize, Clone, Debug)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum BridgeEvent {
    Snapshot { generated_at: String },
    Alert { event: Event },
}

/// Everything the popover and windows render.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct UiState {
    pub providers: Vec<ProviderEntry>,
    pub insights: Vec<Forecast>,
    pub incidents: Vec<Incident>,
    pub report: UsageReport,
    pub bridge_port: Option<u16>,
    pub dashboard_url: String,
    pub prices_updated_at: Option<String>,
    pub prices_source: PriceSource,
    pub last_refresh_at: Option<String>,
    pub refreshing: bool,
    pub secrets_set: Vec<String>,
    pub keychain_pending: Vec<KeychainItem>,
    pub claude_code_login: Option<KeychainLoginStatus>,
    pub cookie_errors: HashMap<String, String>,
    /// Identity color per provider key on screen, custom providers included.
    pub brands: HashMap<String, catalog::Brand>,
    pub prefs: Prefs,
    pub device_id: String,
    pub platform: Platform,
    pub app_version: String,
}

pub struct AppCore {
    http: reqwest::Client,
    device_id: String,
    cache_dir: PathBuf,
    pub prefs: Arc<PrefsStore>,
    store: Option<Arc<Store>>,
    collectors: Vec<Box<dyn ProviderCollector>>,
    usage: Arc<Mutex<UsageIndex>>,
    base_prices: RwLock<PriceTable>,
    prices: RwLock<PriceTable>,
    entries: RwLock<Vec<ProviderEntry>>,
    incidents: RwLock<Vec<Incident>>,
    insights: RwLock<Vec<Forecast>>,
    secrets: RwLock<HashMap<String, String>>,
    claude_credentials: Mutex<Option<String>>,
    keychain_pending: Arc<Mutex<HashSet<KeychainItem>>>,
    secret_updates: Mutex<()>,
    cookie_errors: Arc<Mutex<HashMap<String, String>>>,
    backoff: Mutex<HashMap<String, (u32, i64)>>,
    bridge_port: RwLock<Option<u16>>,
    last_refresh: RwLock<Option<DateTime<Utc>>>,
    last_status_poll: Mutex<i64>,
    refresh_lock: tokio::sync::Mutex<()>,
    refreshing: AtomicBool,
    locale: RwLock<String>,
    events_tx: tokio::sync::broadcast::Sender<BridgeEvent>,
}

/// A window's length in seconds, estimated from its kind when the provider doesn't say.
fn window_span(w: &QuotaWindow) -> u64 {
    w.duration_seconds.unwrap_or(match w.window_id {
        WindowId::Session5h => 18_000,
        WindowId::Daily => 86_400,
        WindowId::Weekly => 604_800,
        _ => 2_592_000,
    })
}

pub fn window_key(w: &QuotaWindow) -> String {
    let id = serde_json::to_value(w.window_id)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default();
    format!("{id}|{}", w.label)
}

/// A failed fetch keeps the previous windows so the popover doesn't go blank.
fn keep_last_good(mut new: ProviderEntry, prev: Option<&ProviderEntry>) -> ProviderEntry {
    // An unavailable session cannot prove the last quota belongs to this login.
    if matches!(new.key.as_str(), "cursor" | "grok")
        || !new.snap.windows.is_empty()
        || new.snap.status == ProviderStatus::Ok
    {
        return new;
    }
    let Some(prev) = prev.filter(|p| !p.snap.windows.is_empty()) else {
        return new;
    };
    new.snap.windows = prev.snap.windows.clone();
    new.snap.extra_credits_usd = new
        .snap
        .extra_credits_usd
        .or_else(|| prev.snap.extra_credits_usd.clone());
    new.snap.updated_at = prev.snap.updated_at.clone();
    if new.details.is_empty() {
        new.details = prev.details.clone();
    }
    if prev.snap.plan_name.len() > new.snap.plan_name.len() {
        new.snap.plan_name = prev.snap.plan_name.clone();
        new.snap.monthly_price_usd = prev.snap.monthly_price_usd;
    }
    if new.snap.status == ProviderStatus::Error {
        new.snap.status = ProviderStatus::Stale;
    }
    new
}

fn sort_entries(entries: &mut [ProviderEntry], prefs: &Prefs) {
    let rank = |key: &str| -> (usize, usize) {
        let user = prefs
            .provider_order
            .iter()
            .position(|k| k == key)
            .unwrap_or(usize::MAX);
        let cat = catalog::PROVIDERS
            .iter()
            .position(|p| p.key == key)
            .unwrap_or(usize::MAX);
        (user, cat)
    };
    entries.sort_by(|a, b| {
        rank(&a.key)
            .cmp(&rank(&b.key))
            .then(a.account.cmp(&b.account))
    });
}

fn secret_names(prefs: &Prefs) -> Vec<String> {
    let custom: Vec<_> = prefs.custom_providers.iter().map(|c| c.key()).collect();
    catalog::secret_names(&custom)
}

fn keychain_item_allowed(prefs: &Prefs, item: &KeychainItem) -> bool {
    match item {
        KeychainItem::Secret { name } => secret_names(prefs).contains(name),
        KeychainItem::Browser { provider, browser } => {
            prefs.provider_enabled(provider)
                && prefs.cookie_browser(provider) == Some(browser)
                && catalog::get(provider).is_some_and(|meta| !meta.cookie_domains.is_empty())
        }
        KeychainItem::ClaudeCode => prefs.provider_enabled("claude"),
    }
}

impl AppCore {
    pub fn new(
        device_id: String,
        cache_dir: PathBuf,
        data_dir: PathBuf,
        prefs: Arc<PrefsStore>,
        collectors: Vec<Box<dyn ProviderCollector>>,
    ) -> Self {
        let http = reqwest::Client::builder()
            .user_agent(concat!("tokenbar-desktop/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(20))
            .build()
            .expect("http client");
        let store = match Store::open(&data_dir.join("tokenbar.db")) {
            Ok(s) => Some(Arc::new(s)),
            Err(e) => {
                log::error!("local store unavailable, history won't persist: {e}");
                None
            }
        };
        let now = Utc::now();
        let (usage, entries, incidents, last_refresh) = match &store {
            Some(s) => {
                let _ = s.prune(now.timestamp() - 90 * 86_400, now.timestamp() - 30 * 86_400);
                let codex_rl = s
                    .kv_get("codex_rate_limits")
                    .and_then(|v| serde_json::from_str(&v).ok());
                let idx = UsageIndex::restore(
                    s.load_records(now.timestamp() - HISTORY_DAYS * 86_400)
                        .unwrap_or_default(),
                    s.load_cursors().unwrap_or_default(),
                    codex_rl,
                );
                let entries: Vec<ProviderEntry> = s
                    .kv_get("entries")
                    .and_then(|v| serde_json::from_str(&v).ok())
                    .unwrap_or_default();
                let incidents = s
                    .kv_get("incidents")
                    .and_then(|v| serde_json::from_str(&v).ok())
                    .unwrap_or_default();
                let last = s
                    .kv_get("last_refresh")
                    .and_then(|v| crate::providers::parse_time(&v));
                (idx, entries, incidents, last)
            }
            None => (UsageIndex::default(), vec![], vec![], None),
        };
        let p = prefs.get();
        let base = PriceTable::load_cached(&cache_dir);
        let effective = base.clone().with_overrides(&p.price_overrides);
        let lang = if p.language == "system" {
            "en".to_string()
        } else {
            p.language.clone()
        };
        AppCore {
            http,
            device_id,
            cache_dir,
            prefs,
            store,
            collectors,
            usage: Arc::new(Mutex::new(usage)),
            base_prices: RwLock::new(base),
            prices: RwLock::new(effective),
            entries: RwLock::new(entries),
            incidents: RwLock::new(incidents),
            insights: RwLock::new(Vec::new()),
            secrets: RwLock::new(HashMap::new()),
            claude_credentials: Mutex::new(None),
            keychain_pending: Arc::new(Mutex::new(HashSet::new())),
            secret_updates: Mutex::new(()),
            cookie_errors: Arc::new(Mutex::new(HashMap::new())),
            backoff: Mutex::new(HashMap::new()),
            bridge_port: RwLock::new(None),
            last_refresh: RwLock::new(last_refresh),
            last_status_poll: Mutex::new(0),
            refresh_lock: tokio::sync::Mutex::new(()),
            refreshing: AtomicBool::new(false),
            locale: RwLock::new(lang),
            events_tx: tokio::sync::broadcast::channel(64).0,
        }
    }

    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<BridgeEvent> {
        self.events_tx.subscribe()
    }

    #[cfg(test)]
    pub fn store(&self) -> Option<&Arc<Store>> {
        self.store.as_ref()
    }

    pub fn set_bridge_port(&self, port: Option<u16>) {
        *self.bridge_port.write().unwrap() = port;
    }

    pub fn bridge_port(&self) -> Option<u16> {
        *self.bridge_port.read().unwrap()
    }

    pub fn dashboard_url(&self) -> String {
        match self.bridge_port() {
            Some(p) => format!("{DASHBOARD_URL}?port={p}"),
            None => DASHBOARD_URL.to_string(),
        }
    }

    pub fn set_locale(&self, lang: &str) {
        *self.locale.write().unwrap() = lang.to_string();
    }

    pub fn locale(&self) -> String {
        self.locale.read().unwrap().clone()
    }

    pub fn is_refreshing(&self) -> bool {
        self.refreshing.load(Ordering::Relaxed)
    }

    // ---------- secrets ----------

    /// Loads every keychain entry a refresh may use (blocking; call off the UI thread).
    pub fn load_secrets(&self) {
        let _lock = self.secret_updates.lock().unwrap();
        let names = secret_names(&self.prefs.get());
        for name in &names {
            let item = KeychainItem::Secret { name: name.clone() };
            match settings::get_secret(name, false) {
                Ok(value) => self.update_secret_cache(name, value),
                Err(KeychainReadError::AuthorizationRequired)
                    if self.saved_secret(name).is_none() =>
                {
                    self.keychain_pending.lock().unwrap().insert(item);
                }
                Err(KeychainReadError::AuthorizationRequired) => (),
                Err(e) => log::warn!("could not read saved credential: {e}"),
            }
        }
        self.secrets
            .write()
            .unwrap()
            .retain(|name, _| names.contains(name));
        self.keychain_pending
            .lock()
            .unwrap()
            .retain(|item| !matches!(item, KeychainItem::Secret { name } if !names.contains(name)));
    }

    pub fn secret_allowed(&self, name: &str) -> bool {
        secret_names(&self.prefs.get()).iter().any(|n| n == name)
    }

    /// A stored secret, for testing a provider with its saved key (never sent to the UI).
    pub fn saved_secret(&self, name: &str) -> Option<String> {
        self.secrets.read().unwrap().get(name).cloned()
    }

    /// Stores (or with `None` deletes) a keychain secret and updates the cache.
    pub fn set_secret(&self, name: &str, value: Option<&str>) -> Result<(), String> {
        let _lock = self.secret_updates.lock().unwrap();
        if !self.secret_allowed(name) {
            return Err(format!("unknown secret {name}"));
        }
        settings::set_secret(name, value)?;
        let value = value.map(str::trim).filter(|v| !v.is_empty());
        self.update_secret_cache(name, value.map(str::to_owned));
        Ok(())
    }

    fn update_secret_cache(&self, name: &str, value: Option<String>) {
        let mut s = self.secrets.write().unwrap();
        match value {
            Some(v) => s.insert(name.to_string(), v),
            None => s.remove(name),
        };
        self.keychain_pending
            .lock()
            .unwrap()
            .remove(&KeychainItem::Secret {
                name: name.to_string(),
            });
    }

    fn read_claude_credentials(
        &self,
        interactive: bool,
    ) -> Result<Option<String>, KeychainReadError> {
        let result = settings::claude_code_credentials(interactive);
        self.update_claude_credentials(result, interactive)
    }

    fn update_claude_credentials(
        &self,
        result: Result<Option<String>, KeychainReadError>,
        interactive: bool,
    ) -> Result<Option<String>, KeychainReadError> {
        let mut cached = self.claude_credentials.lock().unwrap();
        let mut pending = self.keychain_pending.lock().unwrap();
        match result {
            Ok(value) => {
                *cached = value;
                pending.remove(&KeychainItem::ClaudeCode);
                Ok(cached.clone())
            }
            Err(KeychainReadError::AuthorizationRequired) if !interactive => {
                if cached.is_none() {
                    pending.insert(KeychainItem::ClaudeCode);
                }
                Ok(cached.clone())
            }
            Err(err) => Err(err),
        }
    }

    fn claude_code_login(&self) -> Option<KeychainLoginStatus> {
        self.claude_credentials
            .lock()
            .unwrap()
            .as_deref()
            .and_then(keychain_login_status)
    }

    pub fn authorize_keychain(&self, item: &KeychainItem) -> Result<(), String> {
        let _lock = self.secret_updates.lock().unwrap();
        let prefs = self.prefs.get();
        if !keychain_item_allowed(&prefs, item) {
            return Err("This credential is no longer configured".into());
        }
        let retry_claude = *item == KeychainItem::ClaudeCode
            && matches!(
                self.claude_code_login(),
                Some(KeychainLoginStatus::Expired | KeychainLoginStatus::Invalid)
            );
        if !retry_claude && !self.keychain_pending.lock().unwrap().contains(item) {
            return Ok(());
        }
        match item {
            KeychainItem::Secret { name } => {
                let value = settings::get_secret(name, true).map_err(|e| e.to_string())?;
                self.update_secret_cache(name, value);
            }
            KeychainItem::Browser { browser, .. } => {
                crate::cookies::authorize_browser(browser).map_err(|e| e.to_string())?;
                self.keychain_pending.lock().unwrap().retain(|item| {
                    !matches!(item, KeychainItem::Browser { browser: other, .. } if other == browser)
                });
            }
            KeychainItem::ClaudeCode => {
                let credentials = self
                    .read_claude_credentials(true)
                    .map_err(|e| e.to_string())?;
                if credentials.is_none() {
                    return Err("No Claude Code credentials were found".into());
                }
            }
        }
        Ok(())
    }

    // ---------- preferences ----------

    pub fn set_prefs(&self, p: Prefs) -> Result<Prefs, String> {
        let previous = self.prefs.get();
        let saved = self.prefs.set(p)?;
        self.cookie_errors
            .lock()
            .unwrap()
            .retain(|key, _| previous.cookie_browser(key) == saved.cookie_browser(key));
        self.keychain_pending
            .lock()
            .unwrap()
            .retain(|item| keychain_item_allowed(&saved, item));
        let effective = self
            .base_prices
            .read()
            .unwrap()
            .clone()
            .with_overrides(&saved.price_overrides);
        *self.prices.write().unwrap() = effective;
        let mut entries = self.entries.write().unwrap();
        sort_entries(&mut entries, &saved);
        Ok(saved)
    }

    // ---------- refresh ----------

    /// Full refresh: prices (if stale), local logs, live quotas, status pages.
    /// Returns the events that are new since the last refresh.
    pub async fn refresh_all(&self, force: bool) -> Vec<Event> {
        let _guard = self.refresh_lock.lock().await;
        self.refreshing.store(true, Ordering::Relaxed);
        self.refresh_prices().await;
        self.scan_usage().await;
        let mut fired = self.refresh_providers(force).await;
        fired.extend(self.poll_status(force).await);
        let now = Utc::now();
        *self.last_refresh.write().unwrap() = Some(now);
        if let Some(s) = &self.store {
            let _ = s.kv_set("last_refresh", &crate::providers::iso(now));
        }
        self.refreshing.store(false, Ordering::Relaxed);
        let fired = self.record_events(fired);
        let _ = self.events_tx.send(BridgeEvent::Snapshot {
            generated_at: crate::providers::iso(now),
        });
        fired
    }

    /// Cheap periodic pass: only new log lines. Returns whether anything new arrived.
    pub async fn refresh_usage_only(&self) -> bool {
        let _guard = self.refresh_lock.lock().await;
        self.scan_usage().await
    }

    async fn refresh_prices(&self) {
        let have_live_copy = self.base_prices.read().unwrap().source != PriceSource::Bundled;
        if have_live_copy && PriceTable::cache_is_fresh(&self.cache_dir) {
            return;
        }
        match PriceTable::fetch(&self.http, &self.cache_dir).await {
            Ok(t) => {
                let effective = t.clone().with_overrides(&self.prefs.get().price_overrides);
                *self.base_prices.write().unwrap() = t;
                *self.prices.write().unwrap() = effective;
            }
            Err(e) => log::warn!(
                "price feed unavailable, keeping {:?} table: {e}",
                self.base_prices.read().unwrap().source
            ),
        }
    }

    async fn scan_usage(&self) -> bool {
        let usage = self.usage.clone();
        let p = self.prefs.get();
        let roots =
            crate::usage::default_roots(&p.accounts.claude_config_dirs, &p.accounts.codex_homes);
        let now = Utc::now().timestamp();
        let store = self.store.clone();
        let res = tokio::task::spawn_blocking(move || {
            let mut idx = usage.lock().unwrap();
            idx.scan(&roots, now);
            let changes = idx.take_changes();
            let new = !changes.upserts.is_empty();
            if let Some(s) = &store {
                if !changes.is_empty() {
                    if let Err(e) =
                        s.save_scan(&changes.upserts, &changes.removed, &changes.cursors)
                    {
                        log::error!("saving scan failed: {e}");
                    }
                }
                if let Some(rl) = idx.codex_rate_limits() {
                    let _ = s.kv_set(
                        "codex_rate_limits",
                        &serde_json::to_string(rl).unwrap_or_default(),
                    );
                }
            }
            new
        })
        .await;
        res.unwrap_or_else(|e| {
            log::error!("log scan failed: {e}");
            false
        })
    }

    fn provider_prefs(&self) -> Prefs {
        let mut prefs = self.prefs.get();
        // An older saved login awaiting Keychain permission is still a selection.
        if self
            .keychain_pending
            .lock()
            .unwrap()
            .contains(&KeychainItem::Secret {
                name: catalog::cookie_secret("cursor"),
            })
        {
            prefs
                .providers
                .entry("cursor".into())
                .or_default()
                .cursor_login
                .get_or_insert(crate::prefs::CursorLogin::Saved);
        }
        prefs
    }

    async fn refresh_providers(&self, force: bool) -> Vec<Event> {
        let prefs = self.provider_prefs();
        let now = Utc::now();
        let (detected, codex_rl) = {
            let u = self.usage.lock().unwrap();
            (u.detected().clone(), u.codex_rate_limits().cloned())
        };
        let secrets = self.secrets.read().unwrap().clone();
        let claude_credentials = if prefs.provider_enabled("claude") {
            let _lock = self.secret_updates.lock().unwrap();
            self.read_claude_credentials(false).unwrap_or_else(|err| {
                log::warn!("could not read Claude Code credentials: {err}");
                None
            })
        } else {
            None
        };
        let errors = self.cookie_errors.clone();
        let pending = self.keychain_pending.clone();
        let cookie_prefs = prefs.clone();
        let current_prefs = self.prefs.clone();
        let cookie_fn = move |key: &str, domains: &[&str]| -> Option<String> {
            let browser = cookie_prefs.cookie_browser(key)?;
            let result = crate::cookies::load(browser, domains);
            let item = KeychainItem::Browser {
                provider: key.to_string(),
                browser: browser.to_string(),
            };
            if keychain_item_allowed(&current_prefs.get(), &item) {
                let mut errors = errors.lock().unwrap();
                let mut pending = pending.lock().unwrap();
                match &result {
                    Err(KeychainReadError::AuthorizationRequired) => {
                        pending.insert(item);
                        errors.remove(key);
                    }
                    Ok(Some(_)) => {
                        pending.remove(&item);
                        errors.remove(key);
                    }
                    _ => {
                        pending.remove(&item);
                        let message = match &result {
                            Err(e) => e.to_string(),
                            _ => format!(
                                "No browser session found in {browser} for {}.",
                                domains.join(", ")
                            ),
                        };
                        log::warn!("{key}: browser cookies unavailable: {message}");
                        errors.insert(key.to_string(), message);
                    }
                }
            }
            result.ok().flatten()
        };
        let ctx = CollectContext {
            http: &self.http,
            now,
            detected_logs: &detected,
            codex_rate_limits: codex_rl.as_ref(),
            secrets: &secrets,
            claude_credentials: claude_credentials.as_deref(),
            prefs: &prefs,
            cookies: &cookie_fn,
        };
        let ctx = &ctx;
        let skipped: Vec<&'static str> = {
            let b = self.backoff.lock().unwrap();
            self.collectors
                .iter()
                .map(|c| c.key())
                .filter(|k| !force && b.get(*k).is_some_and(|(_, next)| *next > now.timestamp()))
                .collect()
        };
        let active = self.collectors.iter().filter(|c| {
            let k = c.key();
            (k == "custom" || prefs.provider_enabled(k)) && !skipped.contains(&k)
        });
        let results = futures_util::future::join_all(active.map(|c| async move {
            let r = match tokio::time::timeout(COLLECT_TIMEOUT, c.collect(ctx)).await {
                Ok(v) => v,
                Err(_) => {
                    log::warn!("{} collector timed out", c.key());
                    vec![]
                }
            };
            (c.key(), r)
        }))
        .await;

        // Exponential backoff for collectors whose every entry failed.
        {
            let mut b = self.backoff.lock().unwrap();
            for (key, entries) in &results {
                let failed = !entries.is_empty()
                    && entries.iter().all(|e| {
                        matches!(
                            e.snap.status,
                            ProviderStatus::RateLimited | ProviderStatus::Error
                        )
                    });
                if failed {
                    let n = b.get(*key).map_or(1, |(n, _)| n + 1);
                    let wait = (60i64 << n.min(5)).min(MAX_BACKOFF_SECS);
                    b.insert(key.to_string(), (n, now.timestamp() + wait));
                } else {
                    b.remove(*key);
                }
            }
        }

        let prev: Vec<ProviderEntry> = self.entries.read().unwrap().clone();
        let prev_by_id: HashMap<String, &ProviderEntry> =
            prev.iter().map(|e| (e.id(), e)).collect();
        let mut next: Vec<ProviderEntry> = Vec::new();
        for e in results.into_iter().flat_map(|(_, entries)| entries) {
            if e.key.starts_with("custom:") && !prefs.provider_enabled(&e.key) {
                continue;
            }
            let id = e.id();
            next.push(keep_last_good(e, prev_by_id.get(&id).copied()));
        }
        // Collectors in backoff keep showing what they had.
        for e in prev.iter().filter(|e| skipped.iter().any(|k| *k == e.key)) {
            next.push(e.clone());
        }
        sort_entries(&mut next, &prefs);

        self.record_samples(&next, now);
        let insights = self.compute_insights(&next, now);
        let fired = events::diff(&prev, &next, &prefs, now, &self.locale());
        if let Some(s) = &self.store {
            let _ = s.kv_set("entries", &serde_json::to_string(&next).unwrap_or_default());
        }
        *self.entries.write().unwrap() = next;
        *self.insights.write().unwrap() = insights;
        fired
    }

    fn record_samples(&self, entries: &[ProviderEntry], now: DateTime<Utc>) {
        let Some(store) = &self.store else { return };
        for e in entries
            .iter()
            .filter(|e| e.snap.status == ProviderStatus::Ok)
        {
            if e.key == "cursor" && e.quota_account().is_empty() {
                continue;
            }
            for w in &e.snap.windows {
                let sample = QuotaSample {
                    provider: e.key.clone(),
                    account: e.quota_account().to_owned(),
                    window_id: window_key(w),
                    ts: now.timestamp(),
                    used_percent: w.used_percent,
                    resets_at: w
                        .resets_at
                        .as_deref()
                        .and_then(crate::providers::parse_time)
                        .map(|t| t.timestamp()),
                };
                if let Err(err) = store.add_quota_sample(&sample, SAMPLE_MIN_GAP_SECS) {
                    log::warn!("quota sample not saved: {err}");
                }
            }
        }
    }

    fn compute_insights(&self, entries: &[ProviderEntry], now: DateTime<Utc>) -> Vec<Forecast> {
        let samples = self
            .store
            .as_ref()
            .and_then(|s| s.quota_samples(None, now.timestamp() - 6 * 3600).ok())
            .unwrap_or_default();
        let mut out = Vec::new();
        for e in entries
            .iter()
            .filter(|e| e.snap.status == ProviderStatus::Ok)
        {
            let account = e.quota_account();
            for w in &e.snap.windows {
                let key = window_key(w);
                let mine: Vec<QuotaSample> = samples
                    .iter()
                    .filter(|s| s.provider == e.key && s.account == account && s.window_id == key)
                    .cloned()
                    .collect();
                out.push(forecast::forecast(&e.id(), w, &mine, now));
            }
        }
        out
    }

    async fn poll_status(&self, force: bool) -> Vec<Event> {
        let prefs = self.prefs.get();
        let now = Utc::now();
        {
            let mut last = self.last_status_poll.lock().unwrap();
            if !prefs.status_pages || (!force && now.timestamp() - *last < STATUS_POLL_SECS) {
                return vec![];
            }
            *last = now.timestamp();
        }
        let keys: Vec<String> = self
            .entries
            .read()
            .unwrap()
            .iter()
            .map(|e| e.key.clone())
            .collect();
        let cur = status_pages::poll(&self.http, &keys).await;
        let prev = std::mem::replace(&mut *self.incidents.write().unwrap(), cur.clone());
        if let Some(s) = &self.store {
            let _ = s.kv_set(
                "incidents",
                &serde_json::to_string(&cur).unwrap_or_default(),
            );
        }
        events::incident_diff(&prev, &cur, now, &self.locale())
    }

    /// Keeps only events not seen before (per dedupe key) and runs hooks for them.
    fn record_events(&self, fired: Vec<Event>) -> Vec<Event> {
        let hooks = self.prefs.get().hooks;
        let mut new = Vec::new();
        for e in fired {
            let first = match &self.store {
                Some(s) => s
                    .add_event(
                        &StoredEvent {
                            ts: e.ts,
                            kind: e.kind.as_str().into(),
                            provider: e.provider.clone(),
                            title: e.title.clone(),
                            body: e.body.clone(),
                        },
                        &e.dedupe,
                    )
                    .unwrap_or(false),
                None => true,
            };
            if first {
                crate::hooks::run(&hooks, &e);
                let _ = self.events_tx.send(BridgeEvent::Alert { event: e.clone() });
                new.push(e);
            }
        }
        new
    }

    // ---------- views ----------

    pub fn entries(&self) -> Vec<ProviderEntry> {
        let prefs = self.provider_prefs();
        let saved = self
            .secrets
            .read()
            .unwrap()
            .contains_key(&catalog::cookie_secret("cursor"));
        let cursor_source = crate::providers::cursor_source(&prefs, saved);
        self.entries
            .read()
            .unwrap()
            .iter()
            .filter(|e| prefs.provider_enabled(&e.key))
            // A refresh from the previous selection may still be in flight.
            .filter(|e| {
                e.key != "grok"
                    || (e.grok_source.is_some() && e.grok_source.as_deref() == prefs.grok_source())
            })
            .filter(|e| {
                e.key != "cursor"
                    || e.cursor_session
                        .as_ref()
                        .is_some_and(|s| s.source == cursor_source)
            })
            .cloned()
            .map(|mut e| {
                if let Some(session) = e.cursor_session.as_mut().filter(|_| prefs.privacy_mode) {
                    session.account_hint = None;
                }
                e
            })
            .collect()
    }

    pub fn snapshot(&self, days: u32) -> TokenBarSnapshotV1 {
        let now = Utc::now();
        let usage_buckets = {
            let prices = self.prices.read().unwrap();
            self.usage.lock().unwrap().buckets(now, days, &prices)
        };
        TokenBarSnapshotV1 {
            schema_version: SCHEMA_VERSION.into(),
            generated_at: crate::providers::iso(now),
            source: SnapshotSource {
                app: APP_NAME.into(),
                app_version: APP_VERSION.into(),
                platform: Platform::current(),
                device_id: self.device_id.clone(),
            },
            // The v1 contract has one entry per provider: the primary account.
            providers: self
                .entries()
                .into_iter()
                .filter(|e| e.account.is_none())
                .map(|e| e.snap)
                .collect(),
            usage_buckets,
        }
    }

    pub fn tz_offset_minutes() -> i32 {
        Local::now().offset().local_minus_utc() / 60
    }

    pub fn report(&self, days: u32, detail: bool) -> UsageReport {
        let q = ReportQuery {
            days,
            tz_offset_minutes: Self::tz_offset_minutes(),
            detail,
        };
        let prices = self.prices.read().unwrap();
        self.usage.lock().unwrap().report(&q, Utc::now(), &prices)
    }

    pub fn quota_history(&self, provider: Option<&str>, days: u32) -> Vec<QuotaSample> {
        let since = Utc::now().timestamp() - i64::from(days.clamp(1, 90)) * 86_400;
        let mut samples = self
            .store
            .as_ref()
            .and_then(|s| s.quota_samples(provider, since).ok())
            .unwrap_or_default();
        // Only the selected login is primary. Its local key stays off the bridge.
        let entries = self.entries();
        samples.retain_mut(|s| {
            if !matches!(s.provider.as_str(), "cursor" | "grok") {
                return true;
            }
            let current = entries
                .iter()
                .find(|e| e.key == s.provider)
                .map(ProviderEntry::quota_account);
            if s.account.is_empty() || current != Some(&s.account) {
                return false;
            }
            s.account.clear();
            true
        });
        samples
    }

    pub fn recent_events(&self, limit: u32) -> Vec<StoredEvent> {
        self.store
            .as_ref()
            .and_then(|s| s.recent_events(limit).ok())
            .unwrap_or_default()
    }

    /// Newest local log record, to tell whether an agent is working right now.
    pub fn latest_activity(&self) -> Option<i64> {
        self.usage.lock().unwrap().latest_ts()
    }

    pub fn ui_state(&self) -> UiState {
        let (prices_updated_at, prices_source) = {
            let p = self.base_prices.read().unwrap();
            (p.updated_at.clone(), p.source)
        };
        let entries = self.entries();
        let enabled: Vec<String> = entries.iter().map(|e| e.id()).collect();
        let claude_code_login = self.claude_code_login();
        let customs = self.custom_keys();
        let brands = entries
            .iter()
            .filter_map(|e| Some((e.key.clone(), catalog::brand_for(&e.key, &customs)?)))
            .collect();
        UiState {
            providers: entries,
            insights: self
                .insights
                .read()
                .unwrap()
                .iter()
                .filter(|f| enabled.contains(&f.entry_id))
                .cloned()
                .collect(),
            incidents: self.incidents.read().unwrap().clone(),
            report: self.report(30, false),
            bridge_port: self.bridge_port(),
            dashboard_url: self.dashboard_url(),
            prices_updated_at,
            prices_source,
            last_refresh_at: self.last_refresh.read().unwrap().map(crate::providers::iso),
            refreshing: self.is_refreshing(),
            secrets_set: self.secrets.read().unwrap().keys().cloned().collect(),
            keychain_pending: self
                .keychain_pending
                .lock()
                .unwrap()
                .iter()
                .cloned()
                .collect(),
            claude_code_login,
            cookie_errors: self.cookie_errors.lock().unwrap().clone(),
            brands,
            prefs: self.prefs.get(),
            device_id: self.device_id.clone(),
            platform: Platform::current(),
            app_version: APP_VERSION.into(),
        }
    }

    /// Spends one banked usage reset of `provider` for `account` (`None` is
    /// the main login), through the same login the quota was read with.
    pub async fn redeem_reset(
        &self,
        provider: &str,
        account: Option<&str>,
    ) -> Result<crate::providers::ResetOutcome, String> {
        let prefs = self.prefs.get();
        let now = Utc::now();
        match provider {
            "openai" => {
                let dir = crate::usage::codex_dirs(&prefs.accounts.codex_homes)
                    .into_iter()
                    .find(|(_, a)| a.as_deref() == account)
                    .map(|(d, _)| d)
                    .ok_or("That Codex account is no longer set up")?;
                crate::providers::codex_redeem_reset(&self.http, &dir, now).await
            }
            "claude" => {
                let keychain = self.claude_credentials.lock().unwrap().clone();
                let oauth = crate::usage::claude_dirs(&prefs.accounts.claude_config_dirs)
                    .iter()
                    .filter(|(_, a)| a.as_deref() == account)
                    .find_map(|(dir, _)| {
                        crate::providers::claude_oauth_reset_auth(
                            keychain.as_deref(),
                            dir,
                            account.is_none(),
                            now,
                        )
                    });
                let auth = match oauth {
                    Some(auth) => auth,
                    // The browser session only stands for the main account.
                    None if account.is_none() => {
                        crate::providers::ResetAuth::Cookie(self.claude_cookie(&prefs)?)
                    }
                    None => return Err("That Claude account isn't signed in".into()),
                };
                crate::providers::claude_redeem_reset(&self.http, &auth, now).await
            }
            _ => Err(format!("{provider} has no usage resets")),
        }
    }

    /// The claude.ai session: a pasted Cookie header, else the chosen browser's.
    fn claude_cookie(&self, prefs: &Prefs) -> Result<String, String> {
        if let Some(c) = self
            .secrets
            .read()
            .unwrap()
            .get(&catalog::cookie_secret("claude"))
        {
            return Ok(c.clone());
        }
        let browser = prefs
            .cookie_browser("claude")
            .ok_or("Sign in to Claude Code, or choose a browser for Claude in Settings")?;
        tokio::task::block_in_place(|| crate::cookies::load(browser, &["claude.ai"]))
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("No claude.ai session found in {browser}"))
    }

    /// Custom provider keys in the order they were added (their brand colors follow it).
    pub fn custom_keys(&self) -> Vec<String> {
        self.prefs
            .get()
            .custom_providers
            .iter()
            .map(|s| s.key())
            .collect()
    }

    /// Providers the merged menu-bar item shows: the chosen ones (up to 3, in
    /// the chosen order), else the one with the least quota left.
    pub fn tray_entries(&self, tray: &crate::prefs::TrayPrefs) -> Vec<ProviderEntry> {
        let entries: Vec<ProviderEntry> = self
            .entries()
            .into_iter()
            .filter(|e| !e.snap.windows.is_empty())
            .collect();
        let chosen: Vec<ProviderEntry> = tray
            .providers
            .iter()
            .filter_map(|id| entries.iter().find(|e| &e.id() == id).cloned())
            .take(3)
            .collect();
        if !chosen.is_empty() {
            return chosen;
        }
        Self::auto_tray_pick(&entries).into_iter().collect()
    }

    /// The provider with the least left, preferring live data over stale or
    /// signed-out estimates (which would otherwise sit dimmed at 0%).
    fn auto_tray_pick(entries: &[ProviderEntry]) -> Option<ProviderEntry> {
        let tightest = |pool: Vec<&ProviderEntry>| {
            pool.into_iter()
                .min_by(|a, b| Self::tightest(a).total_cmp(&Self::tightest(b)))
                .cloned()
        };
        tightest(
            entries
                .iter()
                .filter(|e| e.snap.status == ProviderStatus::Ok)
                .collect(),
        )
        .or_else(|| tightest(entries.iter().collect()))
    }

    /// Least remaining % across an entry's windows.
    pub fn tightest(e: &ProviderEntry) -> f64 {
        e.snap
            .windows
            .iter()
            .map(|w| w.remaining_percent)
            .fold(f64::MAX, f64::min)
    }

    /// Local agents' API-price cost so far today.
    pub fn today_cost(&self) -> f64 {
        self.report(1, false)
            .days
            .iter()
            .map(|d| d.totals.cost_usd)
            .sum()
    }

    /// Prepaid balance left across gateways that report one.
    pub fn total_balance(&self) -> Option<f64> {
        let v: Vec<f64> = self
            .entries()
            .iter()
            .filter_map(|e| e.balance_usd)
            .collect();
        (!v.is_empty()).then(|| v.iter().sum())
    }

    /// The window the menu bar describes. Several windows can share a span
    /// (e.g. Antigravity's model groups); the tightest of them stands for it.
    pub fn reference_window(e: &ProviderEntry, which: TrayWindow) -> Option<&QuotaWindow> {
        let ws = &e.snap.windows;
        let span = match which {
            TrayWindow::Tightest => None,
            TrayWindow::Short => ws.iter().map(window_span).min(),
            TrayWindow::Long => ws.iter().map(window_span).max(),
        };
        ws.iter()
            .filter(|w| span.map_or(true, |s| window_span(w) == s))
            .min_by(|a, b| a.remaining_percent.total_cmp(&b.remaining_percent))
    }

    /// Top/bottom bars for an entry: shortest window first, longest second.
    pub fn meter_values(e: &ProviderEntry) -> (Option<f64>, Option<f64>) {
        let short = Self::reference_window(e, TrayWindow::Short);
        let long = Self::reference_window(e, TrayWindow::Long);
        match (short, long) {
            (Some(s), Some(l)) if window_span(s) != window_span(l) => {
                (Some(s.remaining_percent), Some(l.remaining_percent))
            }
            _ => (
                Self::reference_window(e, TrayWindow::Tightest).map(|w| w.remaining_percent),
                None,
            ),
        }
    }

    pub fn has_incident(&self, key: &str) -> bool {
        self.incidents
            .read()
            .unwrap()
            .iter()
            .any(|i| i.providers.iter().any(|p| p == key))
    }

    /// Short tooltip/menu lines: "Codex · 5-hour 72% · resets in 2h 5m".
    pub fn summary_lines(&self) -> Vec<String> {
        let now = Utc::now();
        let mut lines = Vec::new();
        for e in self.entries() {
            let name = match &e.account {
                Some(a) => format!("{} ({a})", e.snap.display_name),
                None => e.snap.display_name.clone(),
            };
            if e.snap.windows.is_empty() {
                if e.snap.status == ProviderStatus::AuthRequired {
                    lines.push(format!("{name} · sign-in needed"));
                }
                continue;
            }
            for w in &e.snap.windows {
                let reset = w
                    .resets_at
                    .as_deref()
                    .and_then(crate::providers::parse_time)
                    .map(|r| {
                        let m = (r - now).num_minutes().max(0);
                        if m >= 2880 {
                            format!(" · resets in {}d", m / 1440)
                        } else {
                            format!(" · resets in {}h {}m", m / 60, m % 60)
                        }
                    })
                    .unwrap_or_default();
                lines.push(format!(
                    "{name} · {} {:.0}%{reset}",
                    w.label, w.remaining_percent
                ));
            }
        }
        lines
    }

    pub fn clear_data(&self) -> Result<(), String> {
        if let Some(s) = &self.store {
            s.clear_all().map_err(|e| e.to_string())?;
        }
        *self.usage.lock().unwrap() = UsageIndex::default();
        self.entries.write().unwrap().clear();
        self.insights.write().unwrap().clear();
        Ok(())
    }

    /// Support bundle without secrets, prompts, paths or account names.
    pub fn diagnostics(&self) -> serde_json::Value {
        let entries: Vec<serde_json::Value> = self
            .entries
            .read()
            .unwrap()
            .iter()
            .map(|e| {
                serde_json::json!({
                    "key": e.key,
                    "hasAccountLabel": e.account.is_some(),
                    "status": e.snap.status,
                    "dataMode": e.snap.data_mode,
                    "message": e.snap.status_message,
                    "windows": e.snap.windows.len(),
                    "updatedAt": e.snap.updated_at,
                })
            })
            .collect();
        let backoff: HashMap<String, u32> = self
            .backoff
            .lock()
            .unwrap()
            .iter()
            .map(|(k, (n, _))| (k.clone(), *n))
            .collect();
        let p = self.prefs.get();
        serde_json::json!({
            "app": APP_NAME,
            "version": APP_VERSION,
            "platform": Platform::current(),
            "generatedAt": crate::providers::iso(Utc::now()),
            "lastRefreshAt": self.last_refresh.read().unwrap().map(crate::providers::iso),
            "providers": entries,
            "backoff": backoff,
            "cookieErrors": self.cookie_errors.lock().unwrap().clone(),
            "incidents": self.incidents.read().unwrap().len(),
            "storeOpen": self.store.is_some(),
            "pricesSource": self.base_prices.read().unwrap().source,
            "prefs": {
                "refreshMode": p.refresh_mode,
                "trayMode": p.tray.mode,
                "trayIcon": p.tray.icon,
                "trayLayout": p.tray.layout,
                "trayWindow": p.tray.window,
                "trayColor": p.tray.color,
                "trayProviders": p.tray.providers.len(),
                "notifications": p.notifications.enabled,
                "hooks": p.hooks.len(),
                "customProviders": p.custom_providers.len(),
                "extraAccounts": p.accounts.claude_config_dirs.len() + p.accounts.codex_homes.len(),
                "cookieImports": p.providers.values().filter(|v| v.cookie_browser.is_some()).count(),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::{ok, Plan, WindowSpec};
    use crate::schema::DataMode;

    #[test]
    fn silent_refresh_keeps_claude_authorization_after_reading_an_unusable_login() {
        let dir = tempfile::tempdir().unwrap();
        let core = core(dir.path());
        let state = core.ui_state();
        assert_eq!(state.claude_code_login, None);

        let check_pending = |pending| {
            assert_eq!(
                core.keychain_pending
                    .lock()
                    .unwrap()
                    .contains(&KeychainItem::ClaudeCode),
                pending
            );
        };
        let silently_denied = || Err(KeychainReadError::AuthorizationRequired);
        assert!(core
            .update_claude_credentials(silently_denied(), false)
            .unwrap()
            .is_none());
        check_pending(true);

        for (credential, expected) in [
            (
                r#"{"claudeAiOauth":{"accessToken":"fixture","expiresAt":1}}"#,
                Some(KeychainLoginStatus::Expired),
            ),
            // Claude Code blanks the token when a login ends: signed out, not broken.
            (
                r#"{"claudeAiOauth":{"accessToken":"","expiresAt":0,"loginEnded":"time_limit"}}"#,
                None,
            ),
            // Only MCP server logins in the item.
            (r#"{"mcpOAuth":{}}"#, None),
            (
                r#"{"claudeAiOauth":{"accessToken":"fixture","expiresAt":"soon"}}"#,
                Some(KeychainLoginStatus::Invalid),
            ),
            ("not json", Some(KeychainLoginStatus::Invalid)),
            (
                r#"{"claudeAiOauth":{"accessToken":"fixture"}}"#,
                Some(KeychainLoginStatus::Readable),
            ),
        ] {
            core.update_claude_credentials(Ok(Some(credential.to_owned())), true)
                .unwrap();
            check_pending(false);
            core.update_claude_credentials(silently_denied(), false)
                .unwrap();
            check_pending(false);
            assert_eq!(core.ui_state().claude_code_login, expected, "{credential}");
        }
    }

    #[test]
    fn browser_authorization_is_scoped_to_the_current_provider_selection() {
        let mut prefs = Prefs::default();
        let item = KeychainItem::Browser {
            provider: "cursor".into(),
            browser: "chrome".into(),
        };
        assert!(!keychain_item_allowed(&prefs, &item));
        prefs
            .providers
            .entry("claude".into())
            .or_default()
            .cookie_browser = Some("chrome".into());
        assert!(!keychain_item_allowed(&prefs, &item));
        prefs
            .providers
            .entry("cursor".into())
            .or_default()
            .cookie_browser = Some("chrome".into());
        assert!(keychain_item_allowed(&prefs, &item));
        prefs.providers.get_mut("cursor").unwrap().cookie_browser = Some("safari".into());
        assert!(!keychain_item_allowed(&prefs, &item));
    }
    fn entry(status: ProviderStatus, windows: Vec<QuotaWindow>) -> ProviderEntry {
        let mut e = ok(
            "claude",
            Plan::subscription("Claude", None),
            DataMode::LiveOauth,
            Utc::now(),
            windows,
        );
        e.snap.status = status;
        e
    }

    fn core(dir: &std::path::Path) -> AppCore {
        AppCore::new(
            "0b6f4a8e-1c2d-4e5f-8a9b-0c1d2e3f4a5b".into(),
            dir.join("cache"),
            dir.join("data"),
            Arc::new(PrefsStore::load(&dir.join("config"))),
            vec![],
        )
    }

    #[test]
    fn failed_refresh_keeps_previous_windows_as_stale() {
        let w = WindowSpec::percent(WindowId::Session5h, "5h", Some(18000), 40.0, None)
            .build(Utc::now());
        let mut good = entry(ProviderStatus::Ok, vec![w]);
        good.snap.plan_name = "Claude Max 20x".into();
        let merged = keep_last_good(entry(ProviderStatus::Error, vec![]), Some(&good));
        assert_eq!(merged.snap.status, ProviderStatus::Stale);
        assert_eq!(merged.snap.windows.len(), 1);
        assert_eq!(merged.snap.plan_name, "Claude Max 20x");
        let rl = keep_last_good(entry(ProviderStatus::RateLimited, vec![]), Some(&good));
        assert_eq!(rl.snap.status, ProviderStatus::RateLimited);
        assert_eq!(rl.snap.windows.len(), 1);
    }

    #[test]
    fn grok_quota_and_history_follow_the_selected_source() {
        let dir = tempfile::tempdir().unwrap();
        let core = core(dir.path());
        let now = Utc::now();
        let mut prefs = Prefs::default();
        assert_eq!(prefs.grok_source(), None);
        let make = |source: &str, used: f64| {
            let w = WindowSpec::percent(
                WindowId::Weekly,
                "Weekly included usage",
                Some(604800),
                used,
                None,
            )
            .build(now);
            let mut e = ok(
                "grok",
                Plan::subscription("Grok", None),
                DataMode::LiveCookie,
                now,
                vec![w],
            );
            e.grok_source = Some(source.into());
            e
        };
        let chrome = make("chrome", 63.0);
        let cli = make("cli", 97.0);
        core.record_samples(&[chrome.clone(), cli.clone()], now);
        *core.entries.write().unwrap() = vec![chrome.clone()];
        assert!(core.entries().is_empty());
        prefs
            .providers
            .entry("grok".into())
            .or_default()
            .cookie_browser = Some("chrome".into());
        core.set_prefs(prefs.clone()).unwrap();
        let samples = core.quota_history(Some("grok"), 7);
        assert_eq!(samples.len(), 1);
        assert!(samples[0].account.is_empty());
        assert_eq!(samples[0].used_percent, 63.0);
        let p = prefs.providers.get_mut("grok").unwrap();
        p.cookie_browser = None;
        p.grok_cli = Some(true);
        core.set_prefs(prefs.clone()).unwrap();
        assert!(core.entries().is_empty());
        assert!(core.quota_history(Some("grok"), 7).is_empty());
        *core.entries.write().unwrap() = vec![cli.clone()];
        assert_eq!(core.quota_history(Some("grok"), 7)[0].used_percent, 97.0);
        let mut error = cli.clone();
        error.snap.windows.clear();
        error.snap.status = ProviderStatus::Error;
        assert!(keep_last_good(error, Some(&chrome)).snap.windows.is_empty());
        assert!(events::diff(&[chrome], &[cli], &prefs, now, "zh").is_empty());
    }

    #[test]
    fn locked_cursor_cookie_does_not_select_the_desktop_login() {
        let dir = tempfile::tempdir().unwrap();
        let core = core(dir.path());
        core.keychain_pending
            .lock()
            .unwrap()
            .insert(KeychainItem::Secret {
                name: catalog::cookie_secret("cursor"),
            });
        assert_eq!(
            crate::providers::cursor_source(&core.provider_prefs(), false),
            "saved"
        );
        let mut prefs = core.prefs.get();
        prefs
            .providers
            .entry("cursor".into())
            .or_default()
            .cursor_login = Some(crate::prefs::CursorLogin::Desktop);
        core.set_prefs(prefs).unwrap();
        assert_eq!(
            crate::providers::cursor_source(&core.provider_prefs(), false),
            "desktop"
        );
    }

    #[test]
    fn cursor_switch_does_not_reuse_quota_history_or_raise_a_threshold_alert() {
        let dir = tempfile::tempdir().unwrap();
        let core = core(dir.path());
        let now = Utc::now();
        let make = |key: &str, used: f64| {
            let w =
                WindowSpec::percent(WindowId::Monthly, "Monthly member usage", None, used, None)
                    .build(now);
            let mut e = ok(
                "cursor",
                Plan::subscription("Cursor", None),
                DataMode::LiveCookie,
                now,
                vec![w],
            );
            e.cursor_session = Some(
                serde_json::from_value(serde_json::json!({
                    "source": "desktop", "accountHint": null, "historyKey": key
                }))
                .unwrap(),
            );
            e
        };
        let first = make("work", 10.0);
        let second = make("personal", 99.0);
        let both = [first.clone(), second.clone()];
        core.record_samples(&both, now);
        *core.entries.write().unwrap() = vec![second.clone()];
        let history = core.quota_history(Some("cursor"), 7);
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].used_percent, 99.0);
        assert!(history[0].account.is_empty());
        assert!(events::diff(&both[..1], &both[1..], &Prefs::default(), now, "en").is_empty());
        let alerts = |key| {
            events::diff(
                &[make(key, 10.0)],
                &[make(key, 99.0)],
                &Prefs::default(),
                now,
                "en",
            )
        };
        assert!(alerts("").is_empty());
        assert_ne!(alerts("work")[0].dedupe, alerts("personal")[0].dedupe);
        let mut error = second;
        error.snap.windows.clear();
        error.snap.status = ProviderStatus::Error;
        assert!(keep_last_good(error, Some(&first)).snap.windows.is_empty());
        let mut prefs = Prefs::default();
        prefs
            .providers
            .entry("cursor".into())
            .or_default()
            .cookie_browser = Some("chrome".into());
        core.set_prefs(prefs).unwrap();
        assert!(core.entries().is_empty());
        assert!(core.quota_history(None, 7).is_empty());
    }

    #[test]
    fn snapshot_has_contract_header() {
        let dir = tempfile::tempdir().unwrap();
        let core = core(dir.path());
        let v = serde_json::to_value(core.snapshot(30)).unwrap();
        assert_eq!(v["schemaVersion"], "tokenbar-schema/v1");
        assert_eq!(v["source"]["app"], "tokenbar-desktop");
        assert_eq!(v["source"]["appVersion"], env!("CARGO_PKG_VERSION"));
        assert!(v["generatedAt"].as_str().unwrap().ends_with('Z'));
        assert!(v["providers"].is_array() && v["usageBuckets"].is_array());
        assert_eq!(v.as_object().unwrap().len(), 5);
    }

    #[test]
    fn menu_bar_auto_pick_prefers_live_providers() {
        let now = Utc::now();
        let w = |left: f64| {
            WindowSpec::percent(WindowId::Session5h, "5h", Some(18_000), 100.0 - left, None)
                .build(now)
        };
        let mut signed_out = entry(ProviderStatus::AuthRequired, vec![w(0.0)]);
        signed_out.key = "claude".into();
        let mut live = entry(ProviderStatus::Ok, vec![w(30.0)]);
        live.key = "openai".into();
        let mut roomy = entry(ProviderStatus::Ok, vec![w(90.0)]);
        roomy.key = "cursor".into();
        let pick = |v: Vec<ProviderEntry>| AppCore::auto_tray_pick(&v).map(|e| e.key);
        assert_eq!(
            pick(vec![signed_out.clone(), roomy.clone(), live]).as_deref(),
            Some("openai")
        );
        assert_eq!(pick(vec![signed_out]).as_deref(), Some("claude"));
        assert_eq!(pick(vec![]), None);
    }

    #[test]
    fn meter_uses_shortest_and_longest_windows() {
        let now = Utc::now();
        let e = entry(
            ProviderStatus::Ok,
            vec![
                WindowSpec::percent(WindowId::Weekly, "Gemini weekly", Some(604_800), 20.0, None)
                    .build(now),
                WindowSpec::percent(
                    WindowId::Session5h,
                    "Gemini 5-hour",
                    Some(18_000),
                    10.0,
                    None,
                )
                .build(now),
                WindowSpec::percent(
                    WindowId::Session5h,
                    "Claude & GPT 5-hour",
                    Some(18_000),
                    60.0,
                    None,
                )
                .build(now),
            ],
        );
        assert_eq!(AppCore::meter_values(&e), (Some(40.0), Some(80.0)));
        let single = entry(
            ProviderStatus::Ok,
            vec![WindowSpec::percent(WindowId::Monthly, "M", None, 25.0, None).build(now)],
        );
        assert_eq!(AppCore::meter_values(&single), (Some(75.0), None));
    }

    #[test]
    fn menu_bar_reference_window_follows_the_setting() {
        let now = Utc::now();
        let w = |id, label: &str, span, used| {
            WindowSpec::percent(id, label, span, used, None).build(now)
        };
        // Codex-like: the weekly window is the tighter one.
        let e = entry(
            ProviderStatus::Ok,
            vec![
                w(WindowId::Session5h, "5h", Some(18_000), 10.0),
                w(WindowId::Weekly, "Weekly", Some(604_800), 70.0),
                w(WindowId::Session5h, "Other 5h", Some(18_000), 40.0),
            ],
        );
        let pick = |which| AppCore::reference_window(&e, which).map(|w| w.label.clone());
        assert_eq!(pick(TrayWindow::Tightest).as_deref(), Some("Weekly"));
        assert_eq!(pick(TrayWindow::Short).as_deref(), Some("Other 5h"));
        assert_eq!(pick(TrayWindow::Long).as_deref(), Some("Weekly"));
        // A single window answers every choice.
        let monthly = entry(
            ProviderStatus::Ok,
            vec![w(WindowId::Monthly, "Month", None, 50.0)],
        );
        for which in [TrayWindow::Tightest, TrayWindow::Short, TrayWindow::Long] {
            assert_eq!(
                AppCore::reference_window(&monthly, which).map(|w| w.remaining_percent),
                Some(50.0)
            );
        }
        // Spans fall back to the window kind when the provider omits them.
        let unsized_spans = entry(
            ProviderStatus::Ok,
            vec![
                w(WindowId::Session5h, "5h", None, 20.0),
                w(WindowId::Weekly, "Weekly", None, 60.0),
            ],
        );
        assert_eq!(
            AppCore::meter_values(&unsized_spans),
            (Some(80.0), Some(40.0))
        );
    }

    #[test]
    fn entries_persist_across_restarts_and_respect_order() {
        let dir = tempfile::tempdir().unwrap();
        let c = core(dir.path());
        let mut a = entry(ProviderStatus::Ok, vec![]);
        a.key = "openai".into();
        let b = entry(ProviderStatus::Ok, vec![]);
        let mut both = vec![a, b];
        sort_entries(&mut both, &Prefs::default());
        assert_eq!(both[0].key, "claude", "catalog order by default");
        let p = Prefs {
            provider_order: vec!["openai".into()],
            ..Default::default()
        };
        sort_entries(&mut both, &p);
        assert_eq!(both[0].key, "openai");
        c.store()
            .unwrap()
            .kv_set("entries", &serde_json::to_string(&both).unwrap())
            .unwrap();
        drop(c);
        let again = core(dir.path());
        assert_eq!(again.entries().len(), 2);
    }
}
