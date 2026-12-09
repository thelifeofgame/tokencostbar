mod app_core;
mod bridge;
mod catalog;
pub mod cli;
mod cookies;
mod env_path;
mod events;
mod forecast;
mod hooks;
mod prefs;
mod pricing;
mod providers;
mod reap;
mod schema;
mod settings;
mod status_pages;
mod store;
mod tray_icon;
mod usage;

use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Timelike;
use serde::Serialize;
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::window::{Effect, EffectState, EffectsBuilder};
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_autostart::ManagerExt as _;
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_opener::OpenerExt;
use tauri_plugin_positioner::{Position, WindowExt};

use crate::app_core::{AppCore, UiState};
use crate::events::{Event, EventKind};
use crate::prefs::{Prefs, RefreshMode, TrayIcon, TrayLayout, TrayMode, TrayPrefs, TrayWindow};
use crate::providers::{GenericSpec, ProviderEntry};

const TRAY_ID: &str = "tokenbar";
const POPOVER_MAX_H: f64 = 680.0;
const POPOVER_MIN_H: f64 = 220.0;
const STATE_EVENT: &str = "tokenbar://state";
const FOCUS_EVENT: &str = "tokenbar://focus-provider";
const TICK: Duration = Duration::from_secs(20);
const ACTIVE_INTERVAL_SECS: i64 = 120;
const IDLE_INTERVAL_SECS: i64 = 600;

/// Set once the tray reported its position, so the popover can anchor to it.
static TRAY_POSITIONED: AtomicBool = AtomicBool::new(false);
/// When the popover last auto-hid on blur; a tray click right after that
/// is the same gesture and must not reopen it.
static LAST_BLUR_HIDE_MS: AtomicI64 = AtomicI64::new(0);
static LAST_SHOWN_MS: AtomicI64 = AtomicI64::new(0);
/// A `watch_popover` loop is running.
static FLYOUT_WATCHED: AtomicBool = AtomicBool::new(false);

/// Ids of the per-provider status items currently shown.
#[derive(Default)]
struct TrayState {
    extra: Mutex<Vec<String>>,
}

#[derive(Default)]
struct AppWindowRequests(tokio::sync::Mutex<()>);

type Core<'a> = State<'a, Arc<AppCore>>;

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn zh(core: &AppCore) -> bool {
    core.locale().starts_with("zh")
}

// ---------------------------------------------------------------- commands

#[tauri::command]
fn get_state(core: Core<'_>) -> UiState {
    core.ui_state()
}

#[tauri::command]
async fn refresh(app: AppHandle, core: Core<'_>) -> Result<UiState, String> {
    let core = core.inner().clone();
    let fired = core.refresh_all(true).await;
    notify(&app, &core, &fired);
    Ok(publish(&app, &core))
}

/// Spends one banked usage reset, then refreshes so the new limits show.
#[tauri::command]
async fn redeem_reset(
    app: AppHandle,
    core: Core<'_>,
    provider: String,
    account: Option<String>,
) -> Result<providers::ResetOutcome, String> {
    let core = core.inner().clone();
    let r = core.redeem_reset(&provider, account.as_deref()).await?;
    let fired = core.refresh_all(true).await;
    notify(&app, &core, &fired);
    publish(&app, &core);
    Ok(r)
}

#[tauri::command]
fn set_locale(core: Core<'_>, lang: String) {
    core.set_locale(&lang);
}

#[tauri::command]
async fn set_prefs(app: AppHandle, core: Core<'_>, prefs: Prefs) -> Result<UiState, String> {
    let core = core.inner().clone();
    let before = core.prefs.get();
    let saved = core.set_prefs(prefs)?;
    if before.hotkey != saved.hotkey {
        register_hotkey(&app, saved.hotkey.as_deref());
    }
    let sources_changed = before.accounts != saved.accounts
        || before.custom_providers != saved.custom_providers
        || before.providers != saved.providers;
    let state = publish(&app, &core);
    if sources_changed {
        // A browser or Keychain prompt must not delay the saved selection in Settings.
        tauri::async_runtime::spawn(async move {
            let c = core.clone();
            tauri::async_runtime::spawn_blocking(move || c.load_secrets())
                .await
                .ok();
            let fired = core.refresh_all(true).await;
            notify(&app, &core, &fired);
            publish(&app, &core);
        });
    }
    Ok(state)
}

#[tauri::command]
async fn set_secret(
    app: AppHandle,
    core: Core<'_>,
    name: String,
    value: Option<String>,
) -> Result<UiState, String> {
    let core = core.inner().clone();
    let c = core.clone();
    tauri::async_runtime::spawn_blocking(move || c.set_secret(&name, value.as_deref()))
        .await
        .map_err(|e| e.to_string())??;
    let fired = core.refresh_all(true).await;
    notify(&app, &core, &fired);
    Ok(publish(&app, &core))
}

#[tauri::command]
async fn authorize_keychain(
    app: AppHandle,
    core: Core<'_>,
    item: settings::KeychainItem,
) -> Result<UiState, String> {
    let core = core.inner().clone();
    let c = core.clone();
    tauri::async_runtime::spawn_blocking(move || c.authorize_keychain(&item))
        .await
        .map_err(|e| e.to_string())??;
    let state = publish(&app, &core);
    tauri::async_runtime::spawn(async move {
        let fired = core.refresh_all(true).await;
        notify(&app, &core, &fired);
        publish(&app, &core);
    });
    Ok(state)
}

#[tauri::command]
fn usage_report(core: Core<'_>, days: u32) -> usage::UsageReport {
    core.report(days, true)
}

#[tauri::command]
fn quota_history(core: Core<'_>, provider: Option<String>, days: u32) -> Vec<store::QuotaSample> {
    core.quota_history(provider.as_deref(), days)
}

#[tauri::command]
fn recent_events(core: Core<'_>, limit: u32) -> Vec<store::StoredEvent> {
    core.recent_events(limit.min(200))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CatalogView {
    providers: &'static [catalog::ProviderMeta],
    tools: &'static [catalog::ProviderMeta],
    browsers: Vec<cookies::BrowserInfo>,
    templates: Vec<GenericSpec>,
    cli_path: Option<String>,
}

#[tauri::command]
fn get_catalog() -> CatalogView {
    CatalogView {
        providers: catalog::PROVIDERS,
        tools: catalog::TOOLS,
        browsers: cookies::available(),
        templates: providers::custom_templates(),
        cli_path: std::env::current_exe()
            .ok()
            .map(|p| p.display().to_string()),
    }
}

#[tauri::command]
async fn test_custom_provider(
    core: Core<'_>,
    spec: GenericSpec,
    key: Option<String>,
) -> Result<ProviderEntry, String> {
    spec.validate()?;
    let core = core.inner().clone();
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?;
    let prefs = core.prefs.get();
    let detected = Default::default();
    let secrets = Default::default();
    let no_cookies = |_: &str, _: &[&str]| None;
    let ctx = providers::CollectContext {
        http: &http,
        now: chrono::Utc::now(),
        detected_logs: &detected,
        codex_rate_limits: None,
        secrets: &secrets,
        claude_credentials: None,
        prefs: &prefs,
        cookies: &no_cookies,
    };
    let key = key.or_else(|| core.saved_secret(&spec.secret_name()));
    providers::generic_fetch(&ctx, &spec, key.as_deref())
        .await
        .map_err(|e| e.message())
}

/// Copies the gateway address and key from Sub2API Bar's config into a custom
/// provider; the key goes straight to the keychain and is never shown.
#[tauri::command]
async fn import_sub2api_bar(app: AppHandle, core: Core<'_>) -> Result<UiState, String> {
    #[derive(serde::Deserialize)]
    struct Cfg {
        base_url: String,
        api_key: String,
    }
    let core = core.inner().clone();
    let path = dirs::home_dir()
        .ok_or("no home folder")?
        .join(providers::SUB2API_BAR_CONFIG);
    let raw = std::fs::read(&path)
        .map_err(|_| "Sub2API Bar settings not found on this Mac".to_string())?;
    let cfg: Cfg = serde_json::from_slice(&raw)
        .map_err(|_| "Sub2API Bar settings are missing base_url or api_key".to_string())?;
    let url = cfg.base_url.trim().trim_end_matches('/').to_string();
    let mut prefs = core.prefs.get();
    let spec = match prefs
        .custom_providers
        .iter()
        .find(|c| c.kind == "sub2api" && c.url == url)
    {
        Some(existing) => existing.clone(),
        None => {
            let mut id = "sub2api".to_string();
            let mut n = 2;
            while prefs.custom_providers.iter().any(|c| c.id == id) {
                id = format!("sub2api-{n}");
                n += 1;
            }
            let spec = GenericSpec {
                id,
                name: "Sub2API".into(),
                url,
                kind: "sub2api".into(),
                ..Default::default()
            };
            spec.validate()?;
            prefs.custom_providers.push(spec.clone());
            core.set_prefs(prefs)?;
            spec
        }
    };
    let c = core.clone();
    let secret = spec.secret_name();
    tauri::async_runtime::spawn_blocking(move || c.set_secret(&secret, Some(&cfg.api_key)))
        .await
        .map_err(|e| e.to_string())??;
    let fired = core.refresh_all(true).await;
    notify(&app, &core, &fired);
    Ok(publish(&app, &core))
}

#[tauri::command]
fn get_autostart(app: AppHandle) -> bool {
    app.autolaunch().is_enabled().unwrap_or(false)
}

#[tauri::command]
fn set_autostart(app: AppHandle, enabled: bool) -> Result<bool, String> {
    let m = app.autolaunch();
    if enabled { m.enable() } else { m.disable() }.map_err(|e| e.to_string())?;
    Ok(m.is_enabled().unwrap_or(enabled))
}

#[tauri::command]
async fn open_window(app: AppHandle, name: String) -> Result<(), String> {
    // WebView2 can deadlock when a new window is built from a synchronous IPC
    // handler. Serialize requests so repeated clicks reuse the same window.
    let requests = app.state::<AppWindowRequests>();
    let _request = requests.0.lock().await;
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || open_app_window(&handle, &name))
        .await
        .map_err(|err| err.to_string())?
}

#[tauri::command]
fn open_url(app: AppHandle, url: String) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err("only https links can be opened".into());
    }
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|e| e.to_string())
}

/// Opens a provider's page in the browser TokenBar reads its session from, so
/// signing in there is what the next refresh sees. Falls back to the default browser.
#[tauri::command]
fn open_in_browser(app: AppHandle, url: String, browser: String) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err("only https links can be opened".into());
    }
    app.opener()
        .open_url(url, cookies::app_name(&browser))
        .map_err(|e| e.to_string())
}

/// Full Disk Access, which macOS 27 requires to read Chrome, Edge or Firefox data.
#[tauri::command]
fn open_privacy_settings(app: AppHandle) -> Result<(), String> {
    if !cfg!(target_os = "macos") {
        return Err("only available on macOS".into());
    }
    app.opener()
        .open_url(
            "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles",
            None::<&str>,
        )
        .map_err(|e| e.to_string())
}

/// Opens a terminal window; the UI has already copied the command to the clipboard.
#[tauri::command]
fn open_terminal() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open")
        .args(["-a", "Terminal"])
        .spawn();
    #[cfg(windows)]
    let r = std::process::Command::new("cmd")
        .args(["/c", "start", "cmd.exe"])
        .spawn();
    #[cfg(not(any(target_os = "macos", windows)))]
    let r = std::process::Command::new("x-terminal-emulator").spawn();
    r.map(|_| ()).map_err(|e| e.to_string())
}

#[tauri::command]
fn export_snapshot(app: AppHandle, core: Core<'_>) -> Result<String, String> {
    let body =
        serde_json::to_vec_pretty(&core.snapshot(usage::MAX_DAYS)).map_err(|e| e.to_string())?;
    save_download(&app, "tokenbar-snapshot.json", &body)
}

#[tauri::command]
fn export_diagnostics(app: AppHandle, core: Core<'_>) -> Result<String, String> {
    let body = serde_json::to_vec_pretty(&core.diagnostics()).map_err(|e| e.to_string())?;
    save_download(&app, "tokenbar-diagnostics.json", &body)
}

/// Saves a CSV/JSON export built by the UI into Downloads.
#[tauri::command]
fn save_export(app: AppHandle, filename: String, content: String) -> Result<String, String> {
    let ok = !filename.is_empty()
        && filename.len() <= 80
        && filename
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        && (filename.ends_with(".csv") || filename.ends_with(".json"));
    if !ok {
        return Err("invalid export file name".into());
    }
    save_download(&app, &filename, content.as_bytes())
}

fn save_download(app: &AppHandle, name: &str, body: &[u8]) -> Result<String, String> {
    let dir = dirs::download_dir()
        .or_else(dirs::home_dir)
        .ok_or("no downloads folder")?;
    let path = dir.join(name);
    std::fs::write(&path, body).map_err(|e| e.to_string())?;
    if let Err(e) = app.opener().reveal_item_in_dir(&path) {
        log::warn!("could not reveal export: {e}");
    }
    Ok(path.display().to_string())
}

#[tauri::command]
fn open_dashboard(app: AppHandle, core: Core<'_>) -> Result<(), String> {
    app.opener()
        .open_url(core.dashboard_url(), None::<&str>)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn clear_data(app: AppHandle, core: Core<'_>) -> Result<UiState, String> {
    core.clear_data()?;
    Ok(publish(&app, &core))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CliInstall {
    path: String,
    on_path: bool,
}

/// Links the bundled binary as `~/.local/bin/tokenbar` (macOS/Linux).
#[tauri::command]
fn install_cli() -> Result<CliInstall, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        let dir = dirs::home_dir()
            .ok_or("no home folder")?
            .join(".local")
            .join("bin");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let link = dir.join("tokenbar");
        if link.symlink_metadata().is_ok() {
            std::fs::remove_file(&link).map_err(|e| e.to_string())?;
        }
        std::os::unix::fs::symlink(&exe, &link).map_err(|e| e.to_string())?;
        let on_path =
            std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d == dir));
        Ok(CliInstall {
            path: link.display().to_string(),
            on_path,
        })
    }
    #[cfg(not(unix))]
    Ok(CliInstall {
        path: exe.display().to_string(),
        on_path: false,
    })
}

#[tauri::command]
fn quit_app(app: AppHandle) {
    app.exit(0);
}

// ---------------------------------------------------------------- publishing

/// Pushes fresh state to every window and updates the status items.
fn publish(app: &AppHandle, core: &AppCore) -> UiState {
    let state = core.ui_state();
    if let Err(e) = app.emit(STATE_EVENT, &state) {
        log::warn!("emit failed: {e}");
    }
    // AppKit also requires the final tray handle to be dropped on the main thread.
    let handle = app.clone();
    if let Err(e) = app.run_on_main_thread(move || {
        let core = handle.state::<Arc<AppCore>>();
        update_trays(&handle, &core, &core.prefs.get());
    }) {
        log::warn!("could not schedule tray update: {e}");
    }
    state
}

fn tray_seg(e: &ProviderEntry, which: TrayWindow, customs: &[String]) -> tray_icon::ProviderSeg {
    let (top, bottom) = AppCore::meter_values(e);
    let focus = AppCore::reference_window(e, which);
    let countdown = focus
        .and_then(|w| w.resets_at.as_deref())
        .and_then(providers::parse_time)
        .map(|t| tray_icon::short_countdown((t - chrono::Utc::now()).num_seconds()));
    tray_icon::ProviderSeg {
        label: tray_icon::abbreviation(&e.key, &e.snap.display_name),
        top,
        bottom,
        focus: focus.map(|w| w.remaining_percent),
        countdown,
        dim: e.snap.status != schema::ProviderStatus::Ok,
        brand: catalog::brand_for(&e.key, customs),
    }
}

/// `money`: whether this item carries today's spend and the balance (only the
/// first item does when each provider has its own).
fn tray_model(
    core: &AppCore,
    tray: &TrayPrefs,
    entries: &[ProviderEntry],
    money: bool,
) -> tray_icon::TrayModel {
    tray_icon::TrayModel {
        segs: {
            let customs = core.custom_keys();
            entries
                .iter()
                .map(|e| tray_seg(e, tray.window, &customs))
                .collect()
        },
        today_spend: (money && tray.today_spend).then(|| core.today_cost()),
        balance: if money && tray.balance {
            core.total_balance()
        } else {
            None
        },
        alert: entries.iter().any(|e| core.has_incident(&e.key)),
    }
}

/// macOS draws the whole composition; Windows and Linux tray icons are square,
/// so they get the first provider's icon (or its percent when there's no icon).
fn tray_render(m: &tray_icon::TrayModel, tray: &TrayPrefs, dark: bool) -> tray_icon::Rendered {
    if cfg!(target_os = "macos") {
        return tray_icon::render(m, tray, dark);
    }
    let one = tray_icon::TrayModel {
        segs: m.segs.iter().take(1).cloned().collect(),
        today_spend: None,
        balance: None,
        alert: m.alert,
    };
    let p = TrayPrefs {
        percent: tray.icon == TrayIcon::None,
        label: false,
        countdown: false,
        today_spend: false,
        balance: false,
        layout: TrayLayout::Inline,
        ..tray.clone()
    };
    tray_icon::squared(tray_icon::render(&one, &p, dark))
}

fn tray_image(r: tray_icon::Rendered) -> Image<'static> {
    Image::new_owned(r.rgba, r.width, r.height)
}

fn dark_appearance(app: &AppHandle) -> bool {
    app.get_webview_window("main")
        .and_then(|w| w.theme().ok())
        .is_some_and(|t| t == tauri::Theme::Dark)
}

/// Entries per status item: one merged item, or one item per provider.
fn tray_groups(core: &AppCore, tray: &TrayPrefs) -> Vec<Vec<ProviderEntry>> {
    if tray.mode == TrayMode::PerProvider {
        let shown: Vec<ProviderEntry> = if tray.providers.is_empty() {
            core.entries()
                .into_iter()
                .filter(|e| !e.snap.windows.is_empty())
                .collect()
        } else {
            core.tray_entries(tray)
        };
        if shown.is_empty() {
            return vec![Vec::new()];
        }
        shown.into_iter().map(|e| vec![e]).collect()
    } else {
        vec![core.tray_entries(tray)]
    }
}

#[derive(Serialize)]
struct TrayPreview {
    images: Vec<String>,
    template: bool,
}

/// The menu bar as it would look with `tray` (unsaved), for Settings.
#[tauri::command]
fn tray_preview(core: State<'_, Arc<AppCore>>, tray: TrayPrefs, dark: bool) -> TrayPreview {
    use base64::Engine;
    let mut template = false;
    let images = tray_groups(&core, &tray)
        .iter()
        .enumerate()
        .map(|(i, group)| {
            let r = tray_render(&tray_model(&core, &tray, group, i == 0), &tray, dark);
            template = r.template;
            format!(
                "data:image/png;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(tray_icon::to_png(&r))
            )
        })
        .collect();
    TrayPreview { images, template }
}

fn update_trays(app: &AppHandle, core: &AppCore, prefs: &Prefs) {
    let Some(main) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    let lines = core.summary_lines();
    let tooltip = if lines.is_empty() {
        "TokenBar".to_string()
    } else {
        format!("TokenBar\n{}", lines.join("\n"))
    };
    let _ = main.set_tooltip(Some(&tooltip));
    if let Ok(menu) = build_menu(app, core, &lines) {
        let _ = main.set_menu(Some(menu));
    }

    let dark = dark_appearance(app);
    let set_look = |tray: &tauri::tray::TrayIcon, entries: &[ProviderEntry], money: bool| {
        let r = tray_render(
            &tray_model(core, &prefs.tray, entries, money),
            &prefs.tray,
            dark,
        );
        let template = r.template;
        let _ = tray.set_icon(Some(tray_image(r)));
        #[cfg(target_os = "macos")]
        let _ = tray.set_icon_as_template(template);
        #[cfg(not(target_os = "macos"))]
        let _ = template;
    };

    let groups = tray_groups(core, &prefs.tray);
    set_look(&main, &groups[0], true);
    let state = app.state::<TrayState>();
    let mut extra = state.extra.lock().unwrap();
    let wanted: Vec<(String, &ProviderEntry)> = groups
        .iter()
        .skip(1)
        .filter_map(|g| g.first())
        .map(|e| (format!("{TRAY_ID}:{}", e.id()), e))
        .collect();
    for id in extra
        .iter()
        .filter(|id| !wanted.iter().any(|(w, _)| w == *id))
    {
        let _ = app.remove_tray_by_id(id.as_str());
    }
    for (id, e) in &wanted {
        let tray = match app.tray_by_id(id.as_str()) {
            Some(t) => t,
            None => match new_status_item(app, id, &e.id()) {
                Ok(t) => t,
                Err(err) => {
                    log::warn!("status item {id}: {err}");
                    continue;
                }
            },
        };
        let _ = tray.set_tooltip(Some(&e.snap.display_name));
        set_look(&tray, std::slice::from_ref(*e), false);
    }
    *extra = wanted.into_iter().map(|(id, _)| id).collect();
}

/// Placeholder until the first refresh, in the user's chosen style.
fn blank_tray_image(tray: &TrayPrefs) -> Image<'static> {
    tray_image(tray_render(&tray_icon::TrayModel::default(), tray, false))
}

fn new_status_item(
    app: &AppHandle,
    id: &str,
    entry_id: &str,
) -> tauri::Result<tauri::tray::TrayIcon> {
    let entry_id = entry_id.to_string();
    let tray = app.state::<Arc<AppCore>>().prefs.get().tray;
    TrayIconBuilder::with_id(id)
        .icon(blank_tray_image(&tray))
        .icon_as_template(cfg!(target_os = "macos"))
        .on_tray_icon_event(move |tray, event| {
            tauri_plugin_positioner::on_tray_event(tray.app_handle(), &event);
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let app = tray.app_handle();
                let _ = app.emit(FOCUS_EVENT, &entry_id);
                toggle_popover(app);
            }
        })
        .build(app)
}

fn build_menu(
    app: &AppHandle,
    core: &AppCore,
    lines: &[String],
) -> tauri::Result<Menu<tauri::Wry>> {
    let zh = zh(core);
    let t = |en: &'static str, cn: &'static str| if zh { cn } else { en };
    let menu = Menu::new(app)?;
    for (i, l) in lines.iter().take(14).enumerate() {
        menu.append(&MenuItem::with_id(
            app,
            format!("line-{i}"),
            l,
            false,
            None::<&str>,
        )?)?;
    }
    if !lines.is_empty() {
        menu.append(&PredefinedMenuItem::separator(app)?)?;
    }
    menu.append(&MenuItem::with_id(
        app,
        "open",
        t("Open TokenBar", "打开 TokenBar"),
        true,
        None::<&str>,
    )?)?;
    menu.append(&MenuItem::with_id(
        app,
        "usage",
        t("Usage & Spend…", "用量与花费…"),
        true,
        None::<&str>,
    )?)?;
    menu.append(&MenuItem::with_id(
        app,
        "settings",
        t("Settings…", "设置…"),
        true,
        None::<&str>,
    )?)?;
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    menu.append(&MenuItem::with_id(
        app,
        "refresh",
        t("Refresh Now", "立即刷新"),
        true,
        None::<&str>,
    )?)?;
    menu.append(&MenuItem::with_id(
        app,
        "dashboard",
        t("Open Full Dashboard", "打开完整仪表盘"),
        true,
        None::<&str>,
    )?)?;
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    menu.append(&MenuItem::with_id(
        app,
        "quit",
        t("Quit TokenBar", "退出 TokenBar"),
        true,
        None::<&str>,
    )?)?;
    Ok(menu)
}

fn should_notify(e: &Event, p: &Prefs) -> bool {
    let n = &p.notifications;
    if !n.enabled {
        return false;
    }
    let local = chrono::Local::now();
    if prefs::in_quiet_hours(n, local.hour() * 60 + local.minute()) {
        return false;
    }
    match e.kind {
        EventKind::Threshold | EventKind::Exhausted => true,
        EventKind::Reset => n.on_reset,
        EventKind::UnusedBeforeReset => n.unused_before_reset,
        EventKind::AuthLost | EventKind::AuthRestored => n.on_auth_change,
        EventKind::IncidentOpened | EventKind::IncidentResolved => n.on_incident,
    }
}

fn notify(app: &AppHandle, core: &AppCore, fired: &[Event]) {
    let prefs = core.prefs.get();
    for e in fired.iter().filter(|e| should_notify(e, &prefs)) {
        let mut b = app.notification().builder().title(&e.title);
        if !e.body.is_empty() {
            b = b.body(&e.body);
        }
        if let Err(err) = b.show() {
            log::warn!("notification failed: {err}");
        }
    }
}

// ---------------------------------------------------------------- windows

// ---------------------------------------------------------------- flyout

/// Side panel next to the popover with one section's details (a provider or
/// the usage summary). It never takes focus, so the popover stays open.
const FLYOUT: &str = "flyout";
const FLYOUT_EVENT: &str = "tokenbar://flyout";
const CLEANUP_PANEL: &str = "cleanup";
const CLEANUP_EVENT: &str = "tokenbar://cleanup-panel";
const CLEANUP_W: f64 = 320.0;
const FLYOUT_W: f64 = 340.0;
const FLYOUT_GAP: f64 = 8.0;

#[derive(Serialize, serde::Deserialize, Clone, PartialEq, Debug)]
#[serde(rename_all = "camelCase")]
struct FlyoutTarget {
    kind: String,
    id: Option<String>,
}

#[derive(Default)]
struct FlyoutState {
    target: Option<FlyoutTarget>,
    pinned: bool,
    /// Row top, in popover CSS pixels.
    anchor_y: f64,
    height: f64,
    cleanup_anchor_y: Option<f64>,
    /// Bumped by every show/hide so a pending hover-out hide can tell it's stale.
    generation: u64,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct FlyoutPayload {
    target: Option<FlyoutTarget>,
    pinned: bool,
}

fn build_side_panel(app: &AppHandle, label: &str, width: f64) -> tauri::Result<()> {
    let win = WebviewWindowBuilder::new(app, label, WebviewUrl::default())
        .title(if label == CLEANUP_PANEL {
            "TokenBar Reap"
        } else {
            "TokenBar"
        })
        .inner_size(width, 320.0)
        .resizable(false)
        .decorations(false)
        .visible(false)
        .focused(false)
        .focusable(false)
        .accept_first_mouse(true)
        .skip_taskbar(true)
        .always_on_top(true)
        .visible_on_all_workspaces(true)
        .transparent(true)
        .effects(
            EffectsBuilder::new()
                .effects([Effect::LiquidGlassRegular, Effect::Popover])
                .state(EffectState::Active)
                .radius(16.0)
                .build(),
        )
        .build()?;
    #[cfg(target_os = "macos")]
    configure_macos_popover(&win)?;
    #[cfg(not(target_os = "macos"))]
    let _ = win;
    Ok(())
}

#[cfg(windows)]
fn set_flyout_visible(window: &tauri::WebviewWindow, visible: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
        SWP_SHOWWINDOW,
    };

    let flyout = window.clone();
    if let Err(err) = window.run_on_main_thread(move || {
        let hwnd = match flyout.hwnd() {
            Ok(hwnd) => hwnd,
            Err(err) => {
                log::warn!("flyout window handle: {err}");
                return;
            }
        };
        // Tao's show() can activate an existing window even with focusable(false).
        // Use native visibility for both transitions so the popover keeps focus.
        let visibility = if visible {
            SWP_SHOWWINDOW
        } else {
            SWP_HIDEWINDOW
        };
        let flags = visibility | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER;
        // This runs on the UI thread and the webview window owns the HWND.
        if unsafe { SetWindowPos(hwnd.0, std::ptr::null_mut(), 0, 0, 0, 0, flags) } == 0 {
            log::warn!(
                "flyout window visibility: {}",
                std::io::Error::last_os_error()
            );
        }
    }) {
        log::warn!("could not schedule flyout visibility change: {err}");
    }
}

#[cfg(not(windows))]
fn set_flyout_visible(window: &tauri::WebviewWindow, visible: bool) {
    let _ = if visible {
        window.show()
    } else {
        window.hide()
    };
}

/// Puts the flyout beside the popover (left, or right when there's no room),
/// top-aligned with the hovered row and kept on screen. Returns the side.
fn place_flyout(app: &AppHandle, st: &FlyoutState) -> Option<&'static str> {
    let pop = app.get_webview_window("main")?;
    let fly = app.get_webview_window(FLYOUT)?;
    let scale = pop.scale_factor().ok()?;
    let pp = pop.outer_position().ok()?.to_logical::<f64>(scale);
    let ps = pop.outer_size().ok()?.to_logical::<f64>(scale);
    let mon = pop.current_monitor().ok()??;
    let area = mon.work_area();
    let mp = area.position.to_logical::<f64>(scale);
    let ms = area.size.to_logical::<f64>(scale);
    let h = st.height.clamp(60.0, (ms.height - 16.0).max(60.0));
    let left = pp.x - FLYOUT_W - FLYOUT_GAP;
    let (x, side) = if left >= mp.x + 4.0 {
        (left, "left")
    } else {
        (pp.x + ps.width + FLYOUT_GAP, "right")
    };
    let y = (pp.y + st.anchor_y - 8.0)
        .min(mp.y + ms.height - h - 8.0)
        .max(mp.y + 8.0);
    let _ = fly.set_size(tauri::LogicalSize::new(FLYOUT_W, h));
    let _ = fly.set_position(tauri::LogicalPosition::new(x, y));
    Some(side)
}

fn hide_flyout(app: &AppHandle) {
    let state = app.state::<Mutex<FlyoutState>>();
    let mut st = state.lock().unwrap();
    st.generation += 1;
    if st.target.take().is_none() {
        return;
    }
    st.pinned = false;
    hide_cleanup_panel(app, &mut st);
    if let Some(w) = app.get_webview_window(FLYOUT) {
        set_flyout_visible(&w, false);
    }
    let _ = app.emit(
        FLYOUT_EVENT,
        FlyoutPayload {
            target: None,
            pinned: false,
        },
    );
}

/// The flyout only exists beside a popover that is on screen and key: a hover
/// timer or a height report landing after the popover closed must not bring it
/// back on its own.
fn popover_active(app: &AppHandle) -> bool {
    app.get_webview_window("main")
        .is_some_and(|w| w.is_visible().unwrap_or(false) && w.is_focused().unwrap_or(false))
}

/// Hides the flyout if the popover went away without a blur event reaching us.
fn watch_popover(app: AppHandle) {
    if FLYOUT_WATCHED.swap(true, Ordering::Relaxed) {
        return;
    }
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(300)).await;
            let shown = app
                .get_webview_window(FLYOUT)
                .is_some_and(|w| w.is_visible().unwrap_or(false));
            if !shown || !popover_active(&app) {
                if shown {
                    hide_flyout(&app);
                }
                FLYOUT_WATCHED.store(false, Ordering::Relaxed);
                return;
            }
        }
    });
}

/// Cursor over a panel or the small horizontal gap beside it.
fn cursor_in_side_panel(app: &AppHandle, label: &str) -> bool {
    let (Some(fly), Ok(c)) = (app.get_webview_window(label), app.cursor_position()) else {
        return false;
    };
    let (Ok(p), Ok(s), Ok(scale)) = (fly.outer_position(), fly.outer_size(), fly.scale_factor())
    else {
        return false;
    };
    let pad = FLYOUT_GAP * scale + 2.0;
    let (x0, y0) = (f64::from(p.x) - pad, f64::from(p.y));
    let (x1, y1) = (
        x0 + f64::from(s.width) + pad * 2.0,
        y0 + f64::from(s.height),
    );
    fly.is_visible().unwrap_or(false) && c.x >= x0 && c.x <= x1 && c.y >= y0 && c.y <= y1
}

/// Shows `target` for the row at `anchor_y`. The window appears once the page
/// has rendered it and reported its height (`flyout_resize`), so it never
/// flashes the previous content.
#[tauri::command]
fn flyout_show(
    app: AppHandle,
    state: State<'_, Mutex<FlyoutState>>,
    target: FlyoutTarget,
    anchor_y: f64,
    pinned: bool,
) {
    if !popover_active(&app) {
        return;
    }
    let mut st = state.lock().unwrap();
    if st.target.as_ref() != Some(&target) {
        hide_cleanup_panel(&app, &mut st);
    }
    st.generation += 1;
    st.anchor_y = anchor_y;
    st.pinned = pinned;
    st.target = Some(target.clone());
    let _ = app.emit(
        FLYOUT_EVENT,
        FlyoutPayload {
            target: Some(target),
            pinned,
        },
    );
}

#[tauri::command]
fn flyout_resize(
    app: AppHandle,
    state: State<'_, Mutex<FlyoutState>>,
    height: f64,
) -> Option<String> {
    if !popover_active(&app) {
        hide_flyout(&app);
        return None;
    }
    let mut st = state.lock().unwrap();
    st.target.as_ref()?;
    st.height = height;
    let side = place_flyout(&app, &st)?;
    if let Some(w) = app.get_webview_window(FLYOUT) {
        if !w.is_visible().unwrap_or(false) {
            set_flyout_visible(&w, true);
            drop(st);
            watch_popover(app.clone());
        }
    }
    Some(side.into())
}

#[tauri::command]
fn flyout_hide(app: AppHandle) {
    hide_flyout(&app);
}

/// The pointer left a row: hide unless it moved onto the flyout, and then only
/// once it leaves the flyout too. Polls the cursor rather than relying on
/// hover events, which a window that never takes focus may not get.
#[tauri::command]
fn flyout_leave(app: AppHandle, state: State<'_, Mutex<FlyoutState>>) {
    let generation = {
        let st = state.lock().unwrap();
        if st.pinned || st.target.is_none() {
            return;
        }
        st.generation
    };
    tauri::async_runtime::spawn(async move {
        let current =
            |app: &AppHandle| app.state::<Mutex<FlyoutState>>().lock().unwrap().generation;
        tokio::time::sleep(Duration::from_millis(220)).await;
        while cursor_in_side_panel(&app, FLYOUT) || cursor_in_side_panel(&app, CLEANUP_PANEL) {
            tokio::time::sleep(Duration::from_millis(120)).await;
            if current(&app) != generation {
                return;
            }
        }
        // Give the popover a beat to claim the next row.
        tokio::time::sleep(Duration::from_millis(80)).await;
        if current(&app) == generation {
            hide_flyout(&app);
        }
    });
}

#[tauri::command]
fn flyout_current(state: State<'_, Mutex<FlyoutState>>) -> FlyoutPayload {
    let st = state.lock().unwrap();
    FlyoutPayload {
        target: st.target.clone(),
        pinned: st.pinned,
    }
}

fn hide_cleanup_panel(app: &AppHandle, state: &mut FlyoutState) {
    if state.cleanup_anchor_y.take().is_some() {
        if let Some(panel) = app.get_webview_window(CLEANUP_PANEL) {
            set_flyout_visible(&panel, false);
        }
        let _ = app.emit_to(CLEANUP_PANEL, CLEANUP_EVENT, false);
    }
}

#[tauri::command]
fn cleanup_panel_show(app: AppHandle, window: tauri::WebviewWindow, anchor_y: f64) {
    if window.label() != FLYOUT || !anchor_y.is_finite() || !popover_active(&app) {
        return;
    }
    let state = app.state::<Mutex<FlyoutState>>();
    let mut state = state.lock().unwrap();
    if state.target.is_some() && app.get_webview_window(CLEANUP_PANEL).is_some() {
        state.cleanup_anchor_y = Some(anchor_y);
        let _ = app.emit_to(CLEANUP_PANEL, CLEANUP_EVENT, true);
    }
}

#[tauri::command]
fn cleanup_panel_hide(app: AppHandle) {
    hide_cleanup_panel(&app, &mut app.state::<Mutex<FlyoutState>>().lock().unwrap());
}

#[tauri::command]
fn cleanup_panel_current(state: State<'_, Mutex<FlyoutState>>) -> bool {
    state.lock().unwrap().cleanup_anchor_y.is_some()
}

#[tauri::command]
fn cleanup_panel_resize(
    app: AppHandle,
    window: tauri::WebviewWindow,
    height: f64,
) -> Option<&'static str> {
    if window.label() != CLEANUP_PANEL || !height.is_finite() || !popover_active(&app) {
        return None;
    }
    let state = app.state::<Mutex<FlyoutState>>();
    let state = state.lock().unwrap();
    let anchor = state.cleanup_anchor_y?;
    let details = app.get_webview_window(FLYOUT)?;
    let main = app.get_webview_window("main")?;
    if !details.is_visible().ok()? {
        return None;
    }
    let scale = details.scale_factor().ok()?;
    let pos = details.outer_position().ok()?.to_logical::<f64>(scale);
    let size = details.outer_size().ok()?.to_logical::<f64>(scale);
    let main_pos = main.outer_position().ok()?.to_logical::<f64>(scale);
    let main_size = main.outer_size().ok()?.to_logical::<f64>(scale);
    let monitor = details.current_monitor().ok()??;
    let area = monitor.work_area();
    let start = area.position.to_logical::<f64>(scale);
    let bounds = area.size.to_logical::<f64>(scale);
    let left = pos.x.min(main_pos.x) - CLEANUP_W - FLYOUT_GAP;
    let right = (pos.x + size.width).max(main_pos.x + main_size.width) + FLYOUT_GAP;
    let max_x = (start.x + bounds.width - CLEANUP_W - 4.0).max(start.x + 4.0);
    let prefer_left = pos.x <= main_pos.x;
    let side = if prefer_left {
        left >= start.x + 4.0 || right > max_x
    } else {
        right > max_x
    };
    let x = if side { left } else { right }.clamp(start.x + 4.0, max_x);
    let h = height.clamp(90.0, (bounds.height - 16.0).clamp(90.0, 500.0));
    let y = (pos.y + anchor - 8.0).clamp(
        start.y + 8.0,
        (start.y + bounds.height - h - 8.0).max(start.y + 8.0),
    );
    let _ = window.set_size(tauri::LogicalSize::new(CLEANUP_W, h));
    let _ = window.set_position(tauri::LogicalPosition::new(x, y));
    if !window.is_visible().unwrap_or(false) {
        set_flyout_visible(&window, true);
    }
    Some(if side { "left" } else { "right" })
}

type ReapMonitor = Arc<Mutex<reap::Monitor>>;

#[tauri::command]
async fn reap_leftovers(
    app: AppHandle,
    window: tauri::WebviewWindow,
) -> Result<Vec<reap::Leftover>, String> {
    if window.label() != CLEANUP_PANEL {
        return Err("unavailable".into());
    }
    let monitor = app.state::<ReapMonitor>().inner().clone();
    tauri::async_runtime::spawn_blocking(move || monitor.lock().unwrap().list())
        .await
        .map_err(|_| "unavailable".into())
}

#[tauri::command]
async fn reap_end(app: AppHandle, window: tauri::WebviewWindow, id: String) -> Result<(), String> {
    if window.label() != CLEANUP_PANEL || !window.is_visible().unwrap_or(false) {
        return Err("unavailable".into());
    }
    let monitor = app.state::<ReapMonitor>().inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        monitor.lock().unwrap().end(&id).map_err(str::to_owned)
    })
    .await
    .map_err(|_| "unavailable".to_owned())?
}

fn watch_agent_processes(monitor: ReapMonitor) {
    tauri::async_runtime::spawn(async move {
        loop {
            let current = monitor.clone();
            if tauri::async_runtime::spawn_blocking(move || current.lock().unwrap().refresh())
                .await
                .is_err()
            {
                break;
            }
            tokio::time::sleep(Duration::from_secs(15)).await;
        }
    });
}

/// The popover sizes itself to its content (bounded), so one provider doesn't
/// sit in a mostly empty panel. It grows downward from the menu bar on macOS
/// and upward from the taskbar elsewhere.
#[tauri::command]
fn popover_resize(app: AppHandle, height: f64) {
    let Some(win) = app.get_webview_window("main") else {
        return;
    };
    let Ok(scale) = win.scale_factor() else {
        return;
    };
    let max = win
        .current_monitor()
        .ok()
        .flatten()
        .map_or(POPOVER_MAX_H, |m| {
            (m.work_area().size.to_logical::<f64>(scale).height - 24.0).min(POPOVER_MAX_H)
        });
    let h = height.clamp(POPOVER_MIN_H, max.max(POPOVER_MIN_H)).round();
    let (Ok(size), Ok(pos)) = (win.outer_size(), win.outer_position()) else {
        return;
    };
    let old = size.to_logical::<f64>(scale);
    if (old.height - h).abs() < 1.0 {
        return;
    }
    let _ = win.set_size(tauri::LogicalSize::new(old.width, h));
    let bottom_anchored = !cfg!(target_os = "macos") && TRAY_POSITIONED.load(Ordering::Relaxed);
    if bottom_anchored {
        let p = pos.to_logical::<f64>(scale);
        let _ = win.set_position(tauri::LogicalPosition::new(p.x, p.y + old.height - h));
    }
}

#[cfg(target_os = "macos")]
fn configure_macos_popover(window: &tauri::WebviewWindow) -> tauri::Result<()> {
    use objc2_app_kit::{NSMainMenuWindowLevel, NSWindow, NSWindowCollectionBehavior};

    let native = window.ns_window()?.cast::<NSWindow>();
    // Setup runs on the main thread and the WebviewWindow owns this native window.
    if let Some(native) = unsafe { native.as_ref() } {
        let mut behavior = NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary;
        if objc2::available!(macos = 13.0) {
            behavior |= NSWindowCollectionBehavior::CanJoinAllApplications;
        }
        native.setCollectionBehavior(behavior);
        // Keep the menu bar clickable while the popover is open.
        native.setLevel(NSMainMenuWindowLevel - 1);
    }
    Ok(())
}

fn show_popover(app: &AppHandle) {
    let Some(win) = app.get_webview_window("main") else {
        return;
    };
    let anchor = if TRAY_POSITIONED.load(Ordering::Relaxed) {
        if cfg!(target_os = "macos") {
            Position::TrayBottomCenter // menu bar is at the top
        } else {
            Position::TrayCenter // taskbar is usually at the bottom
        }
    } else {
        Position::TopRight
    };
    let _ = win.move_window(anchor);
    let _ = win.show();
    let _ = win.set_focus();
    let last = LAST_SHOWN_MS.swap(now_ms(), Ordering::Relaxed);
    // Opening after a while away: fetch fresh numbers (adaptive refresh).
    let core = app.state::<Arc<AppCore>>().inner().clone();
    let stale = core
        .ui_state()
        .last_refresh_at
        .as_deref()
        .and_then(providers::parse_time)
        .map_or(true, |t| (chrono::Utc::now() - t).num_seconds() > 90);
    if stale && now_ms() - last > 5_000 && core.prefs.get().refresh_mode != RefreshMode::Manual {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            let fired = core.refresh_all(false).await;
            notify(&app, &core, &fired);
            publish(&app, &core);
        });
    }
}

fn toggle_popover(app: &AppHandle) {
    let Some(win) = app.get_webview_window("main") else {
        return;
    };
    if win.is_visible().unwrap_or(false) {
        hide_flyout(app);
        let _ = win.hide();
    } else if now_ms() - LAST_BLUR_HIDE_MS.load(Ordering::Relaxed) > 300 {
        show_popover(app);
    }
}

fn open_app_window(app: &AppHandle, name: &str) -> Result<(), String> {
    if let Some(w) = app.get_webview_window(name) {
        let _ = w.show();
        let _ = w.unminimize();
        return w.set_focus().map_err(|e| e.to_string());
    }
    let core = app.state::<Arc<AppCore>>();
    let zh = zh(&core);
    let (title, w, h, min_w, min_h) = match name {
        "settings" => (
            if zh {
                "TokenBar 设置"
            } else {
                "TokenBar Settings"
            },
            780.0,
            600.0,
            640.0,
            480.0,
        ),
        "usage" => (
            if zh {
                "用量与花费"
            } else {
                "Usage & Spend"
            },
            1000.0,
            720.0,
            760.0,
            520.0,
        ),
        "onboarding" => (
            if zh {
                "欢迎使用 TokenBar"
            } else {
                "Welcome to TokenBar"
            },
            560.0,
            600.0,
            520.0,
            520.0,
        ),
        _ => return Err(format!("unknown window {name}")),
    };
    let win = WebviewWindowBuilder::new(
        app,
        name,
        WebviewUrl::App(format!("index.html#{name}").into()),
    )
    .title(title)
    .inner_size(w, h)
    .min_inner_size(min_w, min_h)
    .resizable(true)
    .center()
    .build()
    .map_err(|e| e.to_string())?;
    let _ = win.set_focus();
    Ok(())
}

fn register_hotkey(app: &AppHandle, hotkey: Option<&str>) {
    let gs = app.global_shortcut();
    let _ = gs.unregister_all();
    let Some(h) = hotkey else { return };
    match Shortcut::from_str(h) {
        Ok(s) => {
            if let Err(e) = gs.register(s) {
                log::warn!("global shortcut {h} unavailable: {e}");
            }
        }
        Err(e) => log::warn!("invalid global shortcut {h}: {e}"),
    }
}

fn build_tray(app: &tauri::App) -> tauri::Result<()> {
    let menu = Menu::with_items(
        app,
        &[
            &MenuItem::with_id(app, "open", "Open TokenBar", true, None::<&str>)?,
            &MenuItem::with_id(app, "quit", "Quit TokenBar", true, None::<&str>)?,
        ],
    )?;
    let tray = app.state::<Arc<AppCore>>().prefs.get().tray;
    TrayIconBuilder::with_id(TRAY_ID)
        .icon(blank_tray_image(&tray))
        .icon_as_template(cfg!(target_os = "macos"))
        .tooltip("TokenBar")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| handle_menu(app, event.id().as_ref()))
        .on_tray_icon_event(|tray, event| {
            tauri_plugin_positioner::on_tray_event(tray.app_handle(), &event);
            TRAY_POSITIONED.store(true, Ordering::Relaxed);
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                toggle_popover(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}

fn handle_menu(app: &AppHandle, id: &str) {
    match id {
        "open" => show_popover(app),
        "usage" | "settings" => {
            let app = app.clone();
            let name = id.to_owned();
            tauri::async_runtime::spawn(async move {
                if let Err(e) = open_window(app, name.clone()).await {
                    log::warn!("open {name}: {e}");
                }
            });
        }
        "dashboard" => {
            let core = app.state::<Arc<AppCore>>();
            if let Err(e) = app.opener().open_url(core.dashboard_url(), None::<&str>) {
                log::warn!("open dashboard: {e}");
            }
        }
        "refresh" => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let core = app.state::<Arc<AppCore>>().inner().clone();
                let fired = core.refresh_all(true).await;
                notify(&app, &core, &fired);
                publish(&app, &core);
            });
        }
        "quit" => app.exit(0),
        _ => {}
    }
}

// ---------------------------------------------------------------- refresh loop

/// Seconds between live-quota refreshes for the current mode, `None` = manual.
fn provider_interval(core: &AppCore) -> Option<i64> {
    let p = core.prefs.get();
    match p.refresh_mode {
        RefreshMode::Manual => None,
        RefreshMode::Fixed => Some(i64::from(p.refresh_minutes) * 60),
        RefreshMode::Adaptive => {
            let now = chrono::Utc::now().timestamp();
            let popover_recent = now_ms() - LAST_SHOWN_MS.load(Ordering::Relaxed) < 5 * 60_000;
            let agent_active = core.latest_activity().is_some_and(|t| now - t < 10 * 60);
            Some(if popover_recent || agent_active {
                ACTIVE_INTERVAL_SECS
            } else {
                IDLE_INTERVAL_SECS
            })
        }
    }
}

fn spawn_refresh_loop(app: AppHandle, core: Arc<AppCore>) {
    tauri::async_runtime::spawn(async move {
        core.set_bridge_port(bridge::start(core.clone()).await);
        let c = core.clone();
        tauri::async_runtime::spawn_blocking(move || c.load_secrets())
            .await
            .ok();
        publish(&app, &core); // saved state first, so the popover never starts empty
        let fired = core.refresh_all(true).await;
        notify(&app, &core, &fired);
        publish(&app, &core);

        let mut last_providers = Instant::now();
        let mut last_tick = Instant::now();
        loop {
            tokio::time::sleep(TICK).await;
            // A long gap means the machine slept: everything is stale.
            let woke = last_tick.elapsed() > TICK * 4;
            last_tick = Instant::now();
            let new_logs = core.refresh_usage_only().await;
            let due = provider_interval(&core)
                .is_some_and(|secs| last_providers.elapsed().as_secs() as i64 >= secs);
            if woke || due {
                let fired = core.refresh_all(false).await;
                notify(&app, &core, &fired);
                last_providers = Instant::now();
                publish(&app, &core);
            } else if new_logs {
                publish(&app, &core);
            }
        }
    });
}

// ---------------------------------------------------------------- entry point

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    env_path::fix_path();
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_popover(app)
        }))
        .plugin(
            tauri_plugin_log::Builder::new()
                .level(log::LevelFilter::Info)
                .target(tauri_plugin_log::Target::new(
                    tauri_plugin_log::TargetKind::LogDir { file_name: None },
                ))
                .target(tauri_plugin_log::Target::new(
                    tauri_plugin_log::TargetKind::Stdout,
                ))
                .build(),
        )
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_positioner::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ))
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _shortcut, event| {
                    if event.state == ShortcutState::Pressed {
                        toggle_popover(app);
                    }
                })
                .build(),
        )
        .manage(TrayState::default())
        .invoke_handler(tauri::generate_handler![
            get_state,
            refresh,
            set_locale,
            set_prefs,
            set_secret,
            authorize_keychain,
            usage_report,
            quota_history,
            recent_events,
            get_catalog,
            test_custom_provider,
            import_sub2api_bar,
            tray_preview,
            flyout_show,
            flyout_resize,
            flyout_hide,
            flyout_leave,
            flyout_current,
            cleanup_panel_show,
            cleanup_panel_hide,
            cleanup_panel_current,
            cleanup_panel_resize,
            reap_leftovers,
            reap_end,
            popover_resize,
            get_autostart,
            set_autostart,
            open_window,
            open_url,
            open_in_browser,
            redeem_reset,
            open_privacy_settings,
            open_terminal,
            export_snapshot,
            export_diagnostics,
            save_export,
            open_dashboard,
            clear_data,
            install_cli,
            quit_app
        ])
        .setup(|app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            let paths = app.path();
            let config_dir = paths.app_config_dir()?;
            let device_id = settings::device_id(&config_dir);
            let prefs = Arc::new(prefs::PrefsStore::load(&config_dir));
            let core = Arc::new(AppCore::new(
                device_id,
                paths.app_cache_dir()?,
                paths.app_data_dir()?,
                prefs.clone(),
                providers::all(),
            ));
            app.manage(core.clone());
            app.manage(AppWindowRequests::default());

            build_tray(app)?;
            app.manage(Mutex::new(FlyoutState::default()));
            if let Err(e) = build_side_panel(app.handle(), FLYOUT, FLYOUT_W) {
                log::warn!("flyout window: {e}");
            }
            if let Err(e) = build_side_panel(app.handle(), CLEANUP_PANEL, CLEANUP_W) {
                log::warn!("cleanup panel: {e}");
            } else {
                let monitor = ReapMonitor::default();
                app.manage(monitor.clone());
                watch_agent_processes(monitor);
            }
            register_hotkey(app.handle(), prefs.get().hotkey.as_deref());
            if let Some(win) = app.get_webview_window("main") {
                #[cfg(target_os = "macos")]
                if let Err(e) = configure_macos_popover(&win) {
                    log::warn!("could not configure popover for full screen: {e}");
                }
                let w = win.clone();
                let handle = app.handle().clone();
                win.on_window_event(move |e| match e {
                    WindowEvent::Focused(false) => {
                        hide_flyout(&handle);
                        if w.is_visible().unwrap_or(false) {
                            LAST_BLUR_HIDE_MS.store(now_ms(), Ordering::Relaxed);
                            let _ = w.hide();
                        }
                    }
                    // Colored menu-bar text follows the light/dark appearance.
                    WindowEvent::ThemeChanged(_) => {
                        let core = handle.state::<Arc<AppCore>>();
                        update_trays(&handle, &core, &core.prefs.get());
                    }
                    _ => {}
                });
            }
            if !prefs.get().onboarded {
                if let Err(e) = open_app_window(app.handle(), "onboarding") {
                    log::warn!("onboarding window: {e}");
                }
            }
            spawn_refresh_loop(app.handle().clone(), core);
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running TokenBar");
}
