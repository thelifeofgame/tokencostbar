//! `tokenbar` command line, built into the app binary:
//!
//! ```text
//! tokenbar usage [--json]            live quotas (from the running app, else the last saved state)
//! tokenbar cost [--days N] [--json]  local API-equivalent cost by provider and model
//! tokenbar statusline                one line for Claude Code / tmux status bars
//! ```

use std::path::PathBuf;
use std::time::Duration;

use chrono::Utc;

use crate::bridge::{DEFAULT_PORT, LAST_PORT};
use crate::pricing::PriceTable;
use crate::providers::ProviderEntry;
use crate::store::Store;
use crate::usage::{ReportQuery, UsageIndex, HISTORY_DAYS};

const IDENTIFIER: &str = "com.tokencostsai.tokenbar";

const HELP: &str = "TokenBar command line

USAGE:
  tokenbar usage [--json]            Live quota windows per provider
  tokenbar cost [--days N] [--json]  API-equivalent cost of local CLI usage (default 7 days)
  tokenbar statusline                One compact line for status bars
  tokenbar --version

Quotas come from the running TokenBar app; when it isn't running, the last
saved state is shown. Nothing is sent anywhere.";

/// Runs a CLI command when the first argument is one; `None` means start the app.
pub fn run_from_args() -> Option<i32> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first()?.as_str();
    if !matches!(
        cmd,
        "usage" | "cost" | "statusline" | "help" | "--help" | "-h" | "--version" | "-V"
    ) {
        return None;
    }
    attach_console();
    let json = args.iter().any(|a| a == "--json");
    let code = match cmd {
        "--version" | "-V" => {
            println!("tokenbar {}", env!("CARGO_PKG_VERSION"));
            0
        }
        "usage" => usage(json),
        "cost" => {
            let days = args
                .iter()
                .position(|a| a == "--days")
                .and_then(|i| args.get(i + 1))
                .and_then(|d| d.parse().ok())
                .unwrap_or(7u32);
            cost(days, json)
        }
        "statusline" => statusline(),
        _ => {
            println!("{HELP}");
            0
        }
    };
    Some(code)
}

/// Release builds are GUI-subsystem binaries on Windows; reuse the parent console.
fn attach_console() {
    #[cfg(windows)]
    // SAFETY: plain Win32 call; failure (no parent console) is harmless.
    unsafe {
        windows_sys::Win32::System::Console::AttachConsole(
            windows_sys::Win32::System::Console::ATTACH_PARENT_PROCESS,
        );
    }
}

fn data_dir() -> Option<PathBuf> {
    Some(dirs::data_dir()?.join(IDENTIFIER))
}

fn cache_dir() -> Option<PathBuf> {
    Some(dirs::cache_dir()?.join(IDENTIFIER))
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
}

/// Provider entries from the running app (UI state is internal, so read the
/// saved state the app keeps up to date), or `None` when nothing is saved.
fn load_entries() -> Option<(Vec<ProviderEntry>, Option<String>, bool)> {
    let running = runtime().block_on(app_running());
    let store = Store::open_read_only(&data_dir()?.join("tokenbar.db")).ok()?;
    let entries: Vec<ProviderEntry> = serde_json::from_str(&store.kv_get("entries")?).ok()?;
    Some((entries, store.kv_get("last_refresh"), running))
}

async fn app_running() -> bool {
    let http = match reqwest::Client::builder()
        .timeout(Duration::from_millis(400))
        .build()
    {
        Ok(c) => c,
        Err(_) => return false,
    };
    for port in DEFAULT_PORT..=LAST_PORT {
        let url = format!("http://127.0.0.1:{port}/v1/health");
        if let Ok(r) = http.get(&url).send().await {
            if r.status().is_success() {
                return true;
            }
        }
    }
    false
}

fn usage(json: bool) -> i32 {
    let Some((entries, last, running)) = load_entries() else {
        eprintln!("No TokenBar data yet. Start the TokenBar app once.");
        return 1;
    };
    if json {
        let v = serde_json::json!({ "appRunning": running, "lastRefreshAt": last, "providers": entries });
        println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
        return 0;
    }
    if !running {
        println!(
            "(TokenBar isn't running; showing the state saved at {})",
            last.as_deref().unwrap_or("an unknown time")
        );
    }
    for e in &entries {
        let name = match &e.account {
            Some(a) => format!("{} ({a})", e.snap.display_name),
            None => e.snap.display_name.clone(),
        };
        println!("{name} — {}", e.snap.plan_name);
        if e.snap.windows.is_empty() {
            if let Some(m) = &e.snap.status_message {
                println!("  {m}");
            }
        }
        for w in &e.snap.windows {
            let reset = w
                .resets_at
                .as_deref()
                .map(|r| format!("  resets {r}"))
                .unwrap_or_default();
            println!(
                "  {:<24} {:>5.1}% left{reset}",
                w.label, w.remaining_percent
            );
        }
        for d in &e.details {
            println!("  {:<24} {}", d.label, d.value);
        }
    }
    0
}

fn load_index() -> Option<UsageIndex> {
    let store = Store::open_read_only(&data_dir()?.join("tokenbar.db")).ok()?;
    let since = Utc::now().timestamp() - HISTORY_DAYS * 86_400;
    Some(UsageIndex::restore(
        store.load_records(since).ok()?,
        vec![],
        None,
    ))
}

fn prices() -> PriceTable {
    cache_dir()
        .map(|d| PriceTable::load_cached(&d))
        .unwrap_or_else(PriceTable::bundled)
}

fn cost(days: u32, json: bool) -> i32 {
    let Some(idx) = load_index() else {
        eprintln!("No TokenBar data yet. Start the TokenBar app once.");
        return 1;
    };
    let q = ReportQuery {
        days: days.clamp(1, HISTORY_DAYS as u32),
        tz_offset_minutes: crate::app_core::AppCore::tz_offset_minutes(),
        detail: false,
    };
    let r = idx.report(&q, Utc::now(), &prices());
    let mut by: std::collections::BTreeMap<(String, String), (u64, u64, f64)> = Default::default();
    for d in &r.days {
        let t = &d.totals;
        let e = by.entry((d.provider.clone(), d.model.clone())).or_default();
        e.0 += t.requests;
        e.1 += t.tokens.input
            + t.tokens.output
            + t.tokens.cache_read
            + t.tokens.cache_write
            + t.tokens.reasoning;
        e.2 += t.cost_usd;
    }
    let total: f64 = by.values().map(|v| v.2).sum();
    if json {
        let rows: Vec<serde_json::Value> = by
            .iter()
            .map(|((p, m), (req, tok, usd))| serde_json::json!({"provider": p, "model": m, "requests": req, "tokens": tok, "costUsd": usd}))
            .collect();
        println!(
            "{}",
            serde_json::to_string_pretty(
                &serde_json::json!({"days": days, "totalUsd": total, "rows": rows})
            )
            .unwrap_or_default()
        );
        return 0;
    }
    println!("API-equivalent cost, last {days} days (local time)");
    let mut rows: Vec<_> = by.into_iter().collect();
    rows.sort_by(|a, b| b.1 .2.total_cmp(&a.1 .2));
    for ((p, m), (req, tok, usd)) in rows {
        println!(
            "  {p:<12} {m:<32} {req:>7} req {:>10} tok  ${usd:>9.2}",
            fmt_tokens(tok)
        );
    }
    println!("  {:<46} total  ${total:>9.2}", "");
    0
}

fn fmt_tokens(n: u64) -> String {
    match n {
        n if n >= 1_000_000_000 => format!("{:.1}B", n as f64 / 1e9),
        n if n >= 1_000_000 => format!("{:.1}M", n as f64 / 1e6),
        n if n >= 1_000 => format!("{:.1}K", n as f64 / 1e3),
        n => n.to_string(),
    }
}

fn short_name(key: &str, display: &str) -> String {
    match key {
        "copilot" => "Copilot".into(),
        "jetbrains" => "JetBrains".into(),
        _ => display
            .split([' ', '/'])
            .next()
            .unwrap_or(display)
            .to_string(),
    }
}

/// "Claude 5h 72% · ChatGPT 5h 90% · today $12.40"
pub fn statusline_text(entries: &[ProviderEntry], today_usd: Option<f64>) -> String {
    let mut parts: Vec<String> = entries
        .iter()
        .filter(|e| e.account.is_none())
        .filter_map(|e| {
            let w = e
                .snap
                .windows
                .iter()
                .min_by(|a, b| a.remaining_percent.total_cmp(&b.remaining_percent))?;
            let short = short_name(&e.key, &e.snap.display_name);
            let span = match w.window_id {
                crate::schema::WindowId::Session5h => "5h",
                crate::schema::WindowId::Weekly => "wk",
                crate::schema::WindowId::Daily => "day",
                crate::schema::WindowId::Monthly => "mo",
                crate::schema::WindowId::Credits => "cr",
            };
            Some(format!("{short} {span} {:.0}%", w.remaining_percent))
        })
        .collect();
    if let Some(t) = today_usd.filter(|t| *t > 0.0) {
        parts.push(format!("today ${t:.2}"));
    }
    parts.join(" · ")
}

fn statusline() -> i32 {
    let entries = load_entries().map(|e| e.0).unwrap_or_default();
    let today = load_index().map(|idx| {
        let q = ReportQuery {
            days: 1,
            tz_offset_minutes: crate::app_core::AppCore::tz_offset_minutes(),
            detail: false,
        };
        idx.report(&q, Utc::now(), &prices())
            .days
            .iter()
            .map(|d| d.totals.cost_usd)
            .sum::<f64>()
    });
    println!("{}", statusline_text(&entries, today));
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::{ok, Plan, WindowSpec};
    use crate::schema::{DataMode, WindowId};

    #[test]
    fn statusline_shows_tightest_window_per_provider() {
        let now = Utc::now();
        let e = ok(
            "openai",
            Plan::subscription("ChatGPT Plus", None),
            DataMode::LiveOauth,
            now,
            vec![
                WindowSpec::percent(WindowId::Session5h, "5-hour", Some(18_000), 28.0, None)
                    .build(now),
                WindowSpec::percent(WindowId::Weekly, "Weekly", Some(604_800), 61.0, None)
                    .build(now),
            ],
        );
        assert_eq!(
            statusline_text(&[e], Some(12.4)),
            "ChatGPT wk 39% · today $12.40"
        );
        assert_eq!(statusline_text(&[], None), "");
        assert_eq!(fmt_tokens(1_234_567), "1.2M");
    }
}
