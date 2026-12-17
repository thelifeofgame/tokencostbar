//! User preferences (non-secret) in `prefs.json` under the app config dir.
//! Secrets never go here: they live in the system keychain (see `settings`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use serde::{Deserialize, Serialize};

use crate::providers::GenericSpec;

const PREFS_FILE: &str = "prefs.json";
pub const PREFS_VERSION: u32 = 1;
const REFRESH_MINUTES: &[u32] = &[1, 2, 5, 15, 30];

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum RefreshMode {
    #[default]
    Adaptive,
    Fixed,
    Manual,
}

/// Pre-1.1 menu bar presets, read once from old prefs files and migrated.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum TrayStyle {
    Meter,
    MeterPercent,
    Percent,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum TrayMode {
    /// One status item showing the providers in `tray.providers`.
    #[default]
    Merged,
    /// One status item per enabled provider that has quota windows.
    PerProvider,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum TrayIcon {
    /// Two capsules: shortest window on top, longest below.
    #[default]
    Meter,
    /// A ring for the tightest window.
    Ring,
    None,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum TrayLayout {
    /// Everything on one line.
    #[default]
    Inline,
    /// Two small lines, one provider each.
    Stacked,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum TrayColor {
    /// Template image: the system tints it for light and dark menu bars.
    #[default]
    Mono,
    /// Meters colored by how much is left.
    Level,
    /// Like `Level`, plus each provider's abbreviation in its brand color.
    Brand,
}

/// Which quota window the ring, percent and countdown describe.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum TrayWindow {
    /// The one with the least left.
    #[default]
    Tightest,
    /// The shortest span (usually 5 hours).
    Short,
    /// The longest span (usually weekly or monthly).
    Long,
}

/// What the menu bar shows; every element is drawn by TokenBar into one image.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct TrayPrefs {
    pub mode: TrayMode,
    /// Entry ids shown in merged mode, at most 3; empty follows the tightest provider.
    pub providers: Vec<String>,
    pub icon: TrayIcon,
    pub percent: bool,
    /// Two-letter provider abbreviation before each value.
    pub label: bool,
    pub countdown: bool,
    pub today_spend: bool,
    pub balance: bool,
    pub layout: TrayLayout,
    pub color: TrayColor,
    pub window: TrayWindow,
    #[serde(skip_serializing)]
    pub style: Option<TrayStyle>,
    #[serde(skip_serializing)]
    pub pinned: Option<String>,
}

impl Default for TrayPrefs {
    fn default() -> Self {
        TrayPrefs {
            mode: TrayMode::Merged,
            providers: Vec::new(),
            icon: TrayIcon::Meter,
            percent: true,
            label: false,
            countdown: false,
            today_spend: false,
            balance: false,
            layout: TrayLayout::Inline,
            color: TrayColor::Mono,
            window: TrayWindow::Tightest,
            style: None,
            pinned: None,
        }
    }
}

impl TrayPrefs {
    /// Maps the old preset and pinned provider onto the element switches.
    fn migrate(&mut self) {
        match self.style.take() {
            Some(TrayStyle::Meter) => self.percent = false,
            Some(TrayStyle::MeterPercent) => self.percent = true,
            Some(TrayStyle::Percent) => {
                self.icon = TrayIcon::None;
                self.percent = true;
            }
            None => {}
        }
        if let Some(p) = self.pinned.take() {
            if self.providers.is_empty() {
                self.providers.push(p);
            }
        }
        self.providers.dedup();
        self.providers.truncate(3);
        let shows_something = self.icon != TrayIcon::None
            || self.percent
            || self.countdown
            || self.today_spend
            || self.balance;
        if !shows_something {
            self.icon = TrayIcon::Meter;
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct NotifyPrefs {
    pub enabled: bool,
    /// Remaining-percent levels that trigger a warning, e.g. `[20, 5]`.
    pub thresholds: Vec<u8>,
    pub on_reset: bool,
    pub on_auth_change: bool,
    pub on_incident: bool,
    /// Warn when a weekly window resets soon with plenty left over.
    pub unused_before_reset: bool,
    pub unused_percent: u8,
    pub unused_hours: u8,
    /// Local "HH:MM"; both set means notifications pause in between.
    pub quiet_start: Option<String>,
    pub quiet_end: Option<String>,
}

impl Default for NotifyPrefs {
    fn default() -> Self {
        NotifyPrefs {
            enabled: true,
            thresholds: vec![20, 5],
            on_reset: false,
            on_auth_change: true,
            on_incident: false,
            unused_before_reset: false,
            unused_percent: 40,
            unused_hours: 12,
            quiet_start: None,
            quiet_end: None,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ProviderPrefs {
    pub enabled: Option<bool>,
    /// `None` uses the global thresholds; an empty list disables warnings.
    pub thresholds: Option<Vec<u8>>,
    /// Browser to read session cookies from, when the user opted in.
    pub cookie_browser: Option<String>,
    /// Cursor without a selected browser. Older settings prefer a saved cookie if present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor_login: Option<CursorLogin>,
    /// Run Grok Build only after the user chooses the CLI as the quota source.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grok_cli: Option<bool>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum CursorLogin {
    Desktop,
    Saved,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct AccountsPrefs {
    /// Extra Codex homes besides `$CODEX_HOME` / `~/.codex`.
    pub codex_homes: Vec<String>,
    /// Extra Claude config dirs besides `$CLAUDE_CONFIG_DIR` / `~/.claude`.
    pub claude_config_dirs: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct HookPrefs {
    pub enabled: bool,
    /// Event kinds this hook runs for (see `events::EventKind`); empty means all.
    pub events: Vec<String>,
    /// Executable path; event details arrive as `TOKENBAR_*` environment variables.
    pub command: String,
    pub args: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct PriceOverride {
    pub input: f64,
    pub output: f64,
    pub cache_read: Option<f64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Prefs {
    pub version: u32,
    /// "system", "zh-CN" or "en".
    pub language: String,
    pub refresh_mode: RefreshMode,
    pub refresh_minutes: u32,
    pub tray: TrayPrefs,
    pub notifications: NotifyPrefs,
    pub providers: BTreeMap<String, ProviderPrefs>,
    /// Display order of provider keys; unknown keys follow in catalog order.
    pub provider_order: Vec<String>,
    pub accounts: AccountsPrefs,
    pub hooks: Vec<HookPrefs>,
    /// Global shortcut that toggles the popover, e.g. "Alt+Super+T"; `None` disables it.
    pub hotkey: Option<String>,
    pub privacy_mode: bool,
    pub status_pages: bool,
    /// Per-model USD prices per million tokens, overriding the price feed.
    pub price_overrides: BTreeMap<String, PriceOverride>,
    /// User-declared balance providers (see `providers::generic`).
    pub custom_providers: Vec<GenericSpec>,
    pub onboarded: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            version: PREFS_VERSION,
            language: "system".into(),
            refresh_mode: RefreshMode::Adaptive,
            refresh_minutes: 5,
            tray: TrayPrefs::default(),
            notifications: NotifyPrefs::default(),
            providers: BTreeMap::new(),
            provider_order: Vec::new(),
            accounts: AccountsPrefs::default(),
            hooks: Vec::new(),
            hotkey: Some(default_hotkey().into()),
            privacy_mode: false,
            status_pages: true,
            price_overrides: BTreeMap::new(),
            custom_providers: Vec::new(),
            onboarded: false,
        }
    }
}

fn default_hotkey() -> &'static str {
    if cfg!(target_os = "macos") {
        "Alt+Super+T"
    } else {
        "Ctrl+Alt+T"
    }
}

impl Prefs {
    /// Clamps values the UI or a hand-edited file could get wrong.
    pub fn normalized(mut self) -> Self {
        self.version = PREFS_VERSION;
        if !REFRESH_MINUTES.contains(&self.refresh_minutes) {
            self.refresh_minutes = 5;
        }
        if !matches!(self.language.as_str(), "system" | "zh-CN" | "en") {
            self.language = "system".into();
        }
        let clamp = |v: &mut Vec<u8>| {
            v.retain(|t| (1..=99).contains(t));
            v.sort_unstable_by(|a, b| b.cmp(a));
            v.dedup();
        };
        clamp(&mut self.notifications.thresholds);
        for p in self.providers.values_mut() {
            if let Some(t) = p.thresholds.as_mut() {
                clamp(t);
            }
        }
        self.notifications.unused_percent = self.notifications.unused_percent.clamp(1, 99);
        self.notifications.unused_hours = self.notifications.unused_hours.clamp(1, 72);
        for q in [
            &mut self.notifications.quiet_start,
            &mut self.notifications.quiet_end,
        ] {
            if q.as_deref().is_some_and(|s| parse_hhmm(s).is_none()) {
                *q = None;
            }
        }
        self.tray.migrate();
        self.hooks.retain(|h| !h.command.trim().is_empty());
        self.custom_providers.retain(|c| c.validate().is_ok());
        let mut seen = std::collections::HashSet::new();
        self.custom_providers.retain(|c| seen.insert(c.id.clone()));
        self.hotkey = self.hotkey.filter(|h| !h.trim().is_empty());
        self
    }

    pub fn provider_enabled(&self, key: &str) -> bool {
        self.providers
            .get(key)
            .and_then(|p| p.enabled)
            .unwrap_or(true)
    }

    pub fn thresholds_for(&self, key: &str) -> &[u8] {
        self.providers
            .get(key)
            .and_then(|p| p.thresholds.as_deref())
            .unwrap_or(&self.notifications.thresholds)
    }

    pub fn cookie_browser(&self, key: &str) -> Option<&str> {
        self.providers.get(key)?.cookie_browser.as_deref()
    }

    pub fn grok_source(&self) -> Option<&str> {
        let p = self.providers.get("grok")?;
        p.cookie_browser
            .as_deref()
            .or_else(|| (p.grok_cli == Some(true)).then_some("cli"))
    }
}

/// Minutes after midnight for "HH:MM".
pub fn parse_hhmm(s: &str) -> Option<u32> {
    let (h, m) = s.split_once(':')?;
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// Whether `minute_of_day` falls in the quiet window, which may wrap midnight.
pub fn in_quiet_hours(n: &NotifyPrefs, minute_of_day: u32) -> bool {
    let (Some(s), Some(e)) = (
        n.quiet_start.as_deref().and_then(parse_hhmm),
        n.quiet_end.as_deref().and_then(parse_hhmm),
    ) else {
        return false;
    };
    if s <= e {
        (s..e).contains(&minute_of_day)
    } else {
        minute_of_day >= s || minute_of_day < e
    }
}

pub struct PrefsStore {
    path: PathBuf,
    current: RwLock<Prefs>,
}

impl PrefsStore {
    pub fn load(config_dir: &Path) -> Self {
        let path = config_dir.join(PREFS_FILE);
        let current = std::fs::read(&path)
            .ok()
            .and_then(|b| match serde_json::from_slice::<Prefs>(&b) {
                Ok(p) => Some(p),
                Err(e) => {
                    log::warn!("prefs.json unreadable, using defaults: {e}");
                    None
                }
            })
            .unwrap_or_default()
            .normalized();
        PrefsStore {
            path,
            current: RwLock::new(current),
        }
    }

    pub fn get(&self) -> Prefs {
        self.current.read().unwrap().clone()
    }

    /// Validates, persists atomically and returns what was stored.
    pub fn set(&self, prefs: Prefs) -> Result<Prefs, String> {
        let prefs = prefs.normalized();
        let mut current = self.current.write().unwrap();
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let tmp = self.path.with_extension("json.tmp");
        let body = serde_json::to_vec_pretty(&prefs).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, body).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &self.path).map_err(|e| e.to_string())?;
        *current = prefs.clone();
        Ok(prefs)
    }

    #[cfg(test)]
    pub fn update(&self, f: impl FnOnce(&mut Prefs)) -> Result<Prefs, String> {
        let mut p = self.get();
        f(&mut p);
        self.set(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_round_trip_and_unknown_fields_are_ignored() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(PREFS_FILE),
            r#"{"refreshMinutes":7,"language":"fr","futureField":1,"notifications":{"thresholds":[5,120,20,20]}}"#,
        )
        .unwrap();
        let store = PrefsStore::load(dir.path());
        let p = store.get();
        assert_eq!(p.refresh_minutes, 5);
        assert_eq!(p.language, "system");
        assert_eq!(p.notifications.thresholds, vec![20, 5]);
        assert!(p.notifications.on_auth_change);

        let saved = store
            .update(|p| {
                p.tray.mode = TrayMode::PerProvider;
                p.tray.countdown = true;
                p.providers.entry("cursor".into()).or_default().enabled = Some(false);
            })
            .unwrap();
        assert!(!saved.provider_enabled("cursor"));
        assert!(saved.provider_enabled("claude"));
        let reloaded = PrefsStore::load(dir.path()).get();
        assert_eq!(reloaded, saved);
    }

    #[test]
    fn quiet_hours_wrap_midnight() {
        let n = NotifyPrefs {
            quiet_start: Some("22:30".into()),
            quiet_end: Some("07:00".into()),
            ..Default::default()
        };
        assert!(in_quiet_hours(&n, 23 * 60));
        assert!(in_quiet_hours(&n, 6 * 60 + 59));
        assert!(!in_quiet_hours(&n, 7 * 60));
        assert!(!in_quiet_hours(&n, 12 * 60));
        let day = NotifyPrefs {
            quiet_start: Some("12:00".into()),
            quiet_end: Some("13:00".into()),
            ..Default::default()
        };
        assert!(in_quiet_hours(&day, 12 * 60 + 30));
        assert!(!in_quiet_hours(&NotifyPrefs::default(), 0));
        assert_eq!(parse_hhmm("24:00"), None);
    }

    #[test]
    fn per_provider_thresholds_override_global() {
        let mut p = Prefs::default();
        p.providers.insert(
            "openai".into(),
            ProviderPrefs {
                thresholds: Some(vec![]),
                ..Default::default()
            },
        );
        assert!(p.thresholds_for("openai").is_empty());
        assert_eq!(p.thresholds_for("claude"), &[20, 5]);
    }

    #[test]
    fn migrates_old_tray_presets() {
        let old: Prefs = serde_json::from_str(
            r#"{"tray":{"style":"percent","mode":"merged","pinned":"openai"}}"#,
        )
        .unwrap();
        let p = old.normalized();
        assert_eq!(p.tray.icon, TrayIcon::None);
        assert!(p.tray.percent);
        assert_eq!(p.tray.providers, vec!["openai".to_string()]);
        let v = serde_json::to_value(&p.tray).unwrap();
        assert!(v.get("style").is_none() && v.get("pinned").is_none());
        let blank: Prefs =
            serde_json::from_str(r#"{"tray":{"icon":"none","percent":false}}"#).unwrap();
        assert_eq!(
            blank.normalized().tray.icon,
            TrayIcon::Meter,
            "never an empty menu bar item"
        );
    }
}
