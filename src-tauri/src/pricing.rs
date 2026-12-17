//! Model price table from `https://tokencostsai.com/prices-current.json`
//! (USD per 1M tokens), cached on disk for 12h with a bundled fallback.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

pub const PRICES_URL: &str = "https://tokencostsai.com/prices-current.json";
pub const CACHE_TTL: Duration = Duration::from_secs(12 * 3600);
const BUNDLED: &str = include_str!("../resources/prices-fallback.json");
const CACHE_FILE: &str = "prices-current.json";

/// Anthropic 5-minute cache writes cost 1.25x base input, 1-hour writes 2x.
const ANTHROPIC_CACHE_WRITE_5M: f64 = 1.25;
const ANTHROPIC_CACHE_WRITE_1H: f64 = 2.0;

#[derive(Deserialize)]
struct PriceFeed {
    #[serde(rename = "updatedAt")]
    updated_at: Option<String>,
    models: Vec<FeedModel>,
}

#[derive(Deserialize)]
struct FeedModel {
    id: String,
    provider: Option<String>,
    input: f64,
    output: f64,
    cached: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct ModelPrice {
    pub input: f64,
    pub output: f64,
    pub cached: f64,
    pub anthropic: bool,
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum PriceSource {
    Live,
    Cache,
    Bundled,
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct TokenCounts {
    /// Fresh (non-cached) input tokens.
    pub input: u64,
    /// Visible output tokens, excluding `reasoning`.
    pub output: u64,
    pub cache_read: u64,
    /// All cache-write tokens; `cache_write_1h` is the subset written with a 1h TTL.
    pub cache_write: u64,
    pub cache_write_1h: u64,
    pub reasoning: u64,
}

impl TokenCounts {
    pub fn max_merge(&mut self, o: &TokenCounts) {
        self.input = self.input.max(o.input);
        self.output = self.output.max(o.output);
        self.cache_read = self.cache_read.max(o.cache_read);
        self.cache_write = self.cache_write.max(o.cache_write);
        self.cache_write_1h = self.cache_write_1h.max(o.cache_write_1h);
        self.reasoning = self.reasoning.max(o.reasoning);
    }

    pub fn add(&mut self, o: &TokenCounts) {
        self.input += o.input;
        self.output += o.output;
        self.cache_read += o.cache_read;
        self.cache_write += o.cache_write;
        self.cache_write_1h += o.cache_write_1h;
        self.reasoning += o.reasoning;
    }

    pub fn is_zero(&self) -> bool {
        *self == TokenCounts::default()
    }
}

#[derive(Clone)]
pub struct PriceTable {
    pub updated_at: Option<String>,
    pub source: PriceSource,
    by_id: HashMap<String, ModelPrice>,
    /// Price ids sorted longest-first for prefix matching.
    ids_by_len: Vec<String>,
}

impl PriceTable {
    pub fn parse(raw: &str, source: PriceSource) -> Result<Self, String> {
        let feed: PriceFeed = serde_json::from_str(raw).map_err(|e| e.to_string())?;
        if feed.models.is_empty() {
            return Err("price feed has no models".into());
        }
        let mut by_id = HashMap::new();
        for m in feed.models {
            let anthropic =
                m.provider.as_deref() == Some("Anthropic") || m.id.starts_with("claude");
            by_id.insert(
                m.id.to_ascii_lowercase(),
                ModelPrice {
                    input: m.input,
                    output: m.output,
                    cached: m.cached.unwrap_or(m.input),
                    anthropic,
                },
            );
        }
        let mut ids_by_len: Vec<String> = by_id.keys().cloned().collect();
        ids_by_len.sort_by(|a, b| b.len().cmp(&a.len()).then(a.cmp(b)));
        Ok(PriceTable {
            updated_at: feed.updated_at,
            source,
            by_id,
            ids_by_len,
        })
    }

    /// Applies user price overrides (USD per million tokens) on top of the feed.
    pub fn with_overrides(
        mut self,
        overrides: &std::collections::BTreeMap<String, crate::prefs::PriceOverride>,
    ) -> Self {
        if overrides.is_empty() {
            return self;
        }
        for (id, o) in overrides {
            let id = id.trim().to_ascii_lowercase();
            if id.is_empty() || o.input < 0.0 || o.output < 0.0 {
                continue;
            }
            self.by_id.insert(
                id.clone(),
                ModelPrice {
                    input: o.input,
                    output: o.output,
                    cached: o.cache_read.unwrap_or(o.input),
                    anthropic: id.starts_with("claude"),
                },
            );
        }
        self.ids_by_len = self.by_id.keys().cloned().collect();
        self.ids_by_len
            .sort_by(|a, b| b.len().cmp(&a.len()).then(a.cmp(b)));
        self
    }

    pub fn bundled() -> Self {
        Self::parse(BUNDLED, PriceSource::Bundled).expect("bundled price table is valid")
    }

    /// Cached copy if present (even when stale), otherwise the bundled table.
    pub fn load_cached(cache_dir: &Path) -> Self {
        std::fs::read_to_string(cache_dir.join(CACHE_FILE))
            .ok()
            .and_then(|raw| Self::parse(&raw, PriceSource::Cache).ok())
            .unwrap_or_else(Self::bundled)
    }

    pub fn cache_is_fresh(cache_dir: &Path) -> bool {
        cache_age(&cache_dir.join(CACHE_FILE)).is_some_and(|age| age < CACHE_TTL)
    }

    pub async fn fetch(http: &reqwest::Client, cache_dir: &Path) -> Result<Self, String> {
        let raw = http
            .get(PRICES_URL)
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|e| e.to_string())?
            .text()
            .await
            .map_err(|e| e.to_string())?;
        let table = Self::parse(&raw, PriceSource::Live)?;
        if std::fs::create_dir_all(cache_dir).is_ok() {
            if let Err(e) = std::fs::write(cache_dir.join(CACHE_FILE), &raw) {
                log::warn!("could not cache price table: {e}");
            }
        }
        Ok(table)
    }

    /// Maps a raw model name from logs (e.g. `claude-opus-4-1-20250805`,
    /// `anthropic/claude-sonnet-4.5`, `gpt-5-codex`) to a price-feed id.
    pub fn resolve(&self, raw_model: &str) -> Option<(&str, &ModelPrice)> {
        let exact = raw_model.trim().to_ascii_lowercase();
        let base = normalize_model_id(raw_model);
        let dotted = dotted_version(&base);
        let candidates: Vec<&str> = [exact.as_str(), base.as_str()]
            .into_iter()
            .chain(dotted.as_deref())
            .collect();
        let lookup = |id: &str| self.by_id.get_key_value(id).map(|(k, v)| (k.as_str(), v));
        if let Some(price) = candidates.iter().find_map(|id| lookup(id)) {
            return Some(price);
        }

        // Only try aliases after all original exact matches, including overrides.
        let mut variant = base.as_str();
        loop {
            if let Some(aliases) = claude_versions(variant) {
                if let Some(price) = aliases.iter().find_map(|id| lookup(id)) {
                    return Some(price);
                }
            }
            let Some(stem) = VARIANTS.iter().find_map(|s| variant.strip_suffix(s)) else {
                break;
            };
            if let Some(price) =
                lookup(stem).or_else(|| dotted_version(stem).as_deref().and_then(lookup))
            {
                return Some(price);
            }
            variant = stem;
        }
        for c in &candidates {
            for id in &self.ids_by_len {
                if let Some(tail) = c.strip_prefix(id).and_then(|s| s.strip_prefix('-')) {
                    // A missing price tier must not silently inherit the base rate.
                    if !tail.split('-').any(|p| {
                        matches!(p, "lite" | "mini" | "pro" | "flash" | "preview" | "image")
                    }) {
                        return lookup(id);
                    }
                }
            }
        }
        None
    }

    pub fn cost_usd(price: &ModelPrice, t: &TokenCounts) -> f64 {
        let write_1h = t.cache_write_1h.min(t.cache_write);
        let write_5m = t.cache_write - write_1h;
        let (w5, w1) = if price.anthropic {
            (
                price.input * ANTHROPIC_CACHE_WRITE_5M,
                price.input * ANTHROPIC_CACHE_WRITE_1H,
            )
        } else {
            (price.input, price.input)
        };
        let usd = t.input as f64 * price.input
            + (t.output + t.reasoning) as f64 * price.output
            + t.cache_read as f64 * price.cached
            + write_5m as f64 * w5
            + write_1h as f64 * w1;
        usd / 1_000_000.0
    }
}

fn cache_age(path: &PathBuf) -> Option<Duration> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    SystemTime::now().duration_since(modified).ok()
}

/// Lowercases, drops a `vendor/` prefix, `[1m]`-style suffixes and trailing date stamps.
pub fn normalize_model_id(raw: &str) -> String {
    let mut s = raw.trim().to_ascii_lowercase();
    if let Some(i) = s.find('[') {
        s.truncate(i);
    }
    if let Some(i) = s.rfind('/') {
        s = s[i + 1..].to_string();
    }
    // `-20250805`
    if let Some(i) = s.rfind('-') {
        let tail = &s[i + 1..];
        if tail.len() == 8 && tail.bytes().all(|b| b.is_ascii_digit()) {
            s.truncate(i);
        }
    }
    // `-2024-11-20`
    let b = s.as_bytes();
    if b.len() > 11 {
        let tb = &b[b.len() - 11..];
        if tb[0] == b'-'
            && tb[5] == b'-'
            && tb[8] == b'-'
            && tb[1..5]
                .iter()
                .chain(&tb[6..8])
                .chain(&tb[9..])
                .all(u8::is_ascii_digit)
        {
            s.truncate(s.len() - 11);
        }
    }
    s.trim_end_matches('-').to_string()
}

const VARIANTS: &[&str] = &[
    "-high-thinking",
    "-medium-thinking",
    "-low-thinking",
    "-thinking",
    "-n",
    "-tiered",
    "-high",
    "-medium",
    "-low",
    "-max",
    "-latest",
    "-exp",
    "-fast",
];

/// Claude logs can put the version before the family, with either separator.
fn claude_versions(s: &str) -> Option<[String; 2]> {
    let (version, family) = s.strip_prefix("claude-")?.rsplit_once('-')?;
    let (major, minor) = version.split_once(['.', '-'])?;
    if !is_small_num(major) || !is_small_num(minor) || family.is_empty() {
        return None;
    }
    let sep = if version.contains('.') { '-' } else { '.' };
    Some([
        format!("claude-{major}{sep}{minor}-{family}"),
        format!("claude-{family}-{major}.{minor}"),
    ])
}

/// `claude-opus-4-1` → `claude-opus-4.1` (the feed uses dotted versions).
fn dotted_version(s: &str) -> Option<String> {
    let parts: Vec<&str> = s.split('-').collect();
    let n = parts.len();
    if n >= 3 && is_small_num(parts[n - 1]) && is_small_num(parts[n - 2]) {
        Some(format!(
            "{}-{}.{}",
            parts[..n - 2].join("-"),
            parts[n - 2],
            parts[n - 1]
        ))
    } else {
        None
    }
}

fn is_small_num(p: &str) -> bool {
    !p.is_empty() && p.len() <= 2 && p.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> PriceTable {
        PriceTable::bundled()
    }

    #[test]
    fn normalizes_raw_model_names() {
        assert_eq!(
            normalize_model_id("claude-opus-4-1-20250805"),
            "claude-opus-4-1"
        );
        assert_eq!(
            normalize_model_id("anthropic/Claude-Sonnet-4.5"),
            "claude-sonnet-4.5"
        );
        assert_eq!(normalize_model_id("claude-opus-5-5[1m]"), "claude-opus-5-5");
        assert_eq!(normalize_model_id("gpt-4o-2024-11-20"), "gpt-4o");
        assert_eq!(normalize_model_id("gpt-5-codex"), "gpt-5-codex");
        assert_eq!(normalize_model_id("模型名称"), "模型名称");
    }

    #[test]
    fn resolves_against_bundled_feed() {
        let t = table();
        assert_eq!(t.resolve("claude-opus-5-5").unwrap().0, "claude-opus-5.5");
        assert_eq!(
            t.resolve("claude-opus-4-1-20250805").unwrap().0,
            "claude-opus-4.1"
        );
        assert_eq!(
            t.resolve("claude-3-5-sonnet-20241022").unwrap().0,
            "claude-3-5-sonnet"
        );
        assert_eq!(t.resolve("gpt-5.1-codex").unwrap().0, "gpt-5.1-codex");
        // Unknown suffix falls back to the longest known prefix on a `-` boundary.
        assert_eq!(t.resolve("gpt-5-codex").unwrap().0, "gpt-5");
        assert_eq!(t.resolve("gemini-2.5-pro").unwrap().0, "gemini-2.5-pro");
        assert!(t.resolve("<synthetic>").is_none());
        assert!(t.resolve("totally-unknown-model").is_none());
    }

    #[test]
    fn resolves_variants_and_claude_versions_without_changing_tiers() {
        let t = table();
        for (raw, id) in [
            ("gemini-3.8-flash-n", "gemini-3.8-flash"),
            ("gemini-3.8-flash-tiered", "gemini-3.8-flash"),
            ("models/gemini-3.8-flash-n-fast", "gemini-3.8-flash"),
            ("google/gemini-3.5-flash-lite", "gemini-3.5-flash-lite"),
            ("gemini-3.5-flash-lite", "gemini-3.5-flash-lite"),
            ("claude-sonnet-4-6-thinking", "claude-sonnet-4.6"),
            ("claude-3.5-sonnet", "claude-3-5-sonnet"),
            ("claude-4.6-opus", "claude-opus-4.6"),
            ("claude-4-6-opus-high-thinking-latest", "claude-opus-4.6"),
        ] {
            assert_eq!(t.resolve(raw).map(|p| p.0), Some(id), "{raw}");
        }
        for tier in ["lite", "mini", "pro", "flash", "preview", "image"] {
            assert!(t.resolve(&format!("gemini-3.8-flash-{tier}-n")).is_none());
        }
    }

    #[test]
    fn exact_variants_win_before_aliases_and_prefixes() {
        let t = PriceTable::parse(
            r#"{"models":[
            {"id":"claude-3.5-sonnet","input":1,"output":2},
            {"id":"claude-3.5-sonnet-fast","input":3,"output":4},
            {"id":"claude-opus-4","input":5,"output":6},
            {"id":"claude-opus-4.6","input":7,"output":8}
        ]}"#,
            PriceSource::Live,
        )
        .unwrap();
        assert_eq!(
            t.resolve("claude-3-5-sonnet").unwrap().0,
            "claude-3.5-sonnet"
        );
        assert_eq!(t.resolve("claude-3.5-sonnet-fast").unwrap().1.input, 3.0);
        assert_eq!(t.resolve("claude-3.5-sonnet-fast-n").unwrap().1.input, 3.0);
        assert_eq!(t.resolve("claude-opus-4-6-fast").unwrap().1.input, 7.0);
    }

    #[test]
    fn cost_applies_anthropic_cache_write_multipliers() {
        let p = ModelPrice {
            input: 4.0,
            output: 20.0,
            cached: 0.4,
            anthropic: true,
        };
        let t = TokenCounts {
            input: 1_000_000,
            output: 500_000,
            reasoning: 500_000,
            cache_read: 1_000_000,
            cache_write: 2_000_000,
            cache_write_1h: 1_000_000,
        };
        // 4 + 20 + 0.4 + 1M*5 + 1M*8
        let c = PriceTable::cost_usd(&p, &t);
        assert!((c - (4.0 + 20.0 + 0.4 + 5.0 + 8.0)).abs() < 1e-9, "{c}");
    }

    #[test]
    fn rejects_empty_feed() {
        assert!(PriceTable::parse(r#"{"models":[]}"#, PriceSource::Live).is_err());
    }

    #[test]
    fn overrides_replace_and_add_models() {
        let mut o = std::collections::BTreeMap::new();
        o.insert(
            "my-local-model".to_string(),
            crate::prefs::PriceOverride {
                input: 1.0,
                output: 2.0,
                cache_read: None,
            },
        );
        let t = PriceTable::bundled().with_overrides(&o);
        let (id, p) = t.resolve("my-local-model-20260101").unwrap();
        assert_eq!(id, "my-local-model");
        assert_eq!((p.input, p.output, p.cached), (1.0, 2.0, 1.0));
    }
}
