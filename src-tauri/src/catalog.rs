//! Static facts about every supported provider: names, where to look, how to
//! fix a broken sign-in. The UI renders from this instead of special cases.

use serde::Serialize;

use crate::schema::ProviderId;

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Category {
    /// Plan quotas (5-hour, weekly, monthly windows).
    Subscription,
    /// Pay-as-you-go API spend or prepaid credits.
    Api,
    /// Agent tools whose usage TokenBar reads from local logs only.
    Tool,
}

#[derive(Serialize, Clone, Copy, Debug)]
#[serde(rename_all = "camelCase", tag = "kind", content = "value")]
pub enum Fix {
    /// A terminal command the user runs (copied, then a terminal opens).
    Command(&'static str),
    /// A web page to open.
    Url(&'static str),
}

#[derive(Serialize, Clone, Copy, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ApiKeySpec {
    /// Keychain entry name.
    pub secret: &'static str,
    pub label: &'static str,
    pub placeholder: &'static str,
    pub env: &'static [&'static str],
    pub help_url: &'static str,
}

/// Identity color for small marks (a dot, the menu-bar abbreviation), as hex
/// tuned to stay readable on light and on dark backgrounds. Every provider has
/// its own; ChatGPT is white and Cursor black. Never used for quota levels,
/// which keep their own orange and red.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Brand {
    pub light: &'static str,
    pub dark: &'static str,
}

const fn brand_of(light: &'static str, dark: &'static str) -> Brand {
    Brand { light, dark }
}

/// Custom providers take these in the order they were added.
pub const CUSTOM_BRANDS: &[Brand] = &[
    brand_of("#594501", "#F7CC4B"),
    brand_of("#4E7902", "#85B649"),
    brand_of("#027882", "#06B9C8"),
    brand_of("#9C4CA9", "#D98BE6"),
    brand_of("#B9416F", "#F982AA"),
    brand_of("#3769CA", "#79A8FF"),
];

#[derive(Serialize, Clone, Copy, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ProviderMeta {
    pub key: &'static str,
    pub name: &'static str,
    pub category: Category,
    /// The provider's own usage/billing page.
    pub usage_url: &'static str,
    /// Statuspage-compatible base URL (`/api/v2/summary.json`).
    pub status_page: Option<&'static str>,
    /// Domains whose browser cookies identify the user, when cookie import applies.
    pub cookie_domains: &'static [&'static str],
    pub api_key: Option<ApiKeySpec>,
    pub fixes: &'static [Fix],
    /// Whether TokenBar reads this tool's local session logs.
    pub local_logs: bool,
    /// The UI reads brands from the state (`brand_for`), which also covers custom providers.
    #[serde(skip)]
    pub brand: Option<Brand>,
}

const fn meta(key: &'static str, name: &'static str, category: Category) -> ProviderMeta {
    ProviderMeta {
        key,
        name,
        category,
        usage_url: "",
        status_page: None,
        cookie_domains: &[],
        api_key: None,
        fixes: &[],
        local_logs: false,
        brand: None,
    }
}

pub const OPENROUTER_KEY: &str = "openrouter-api-key";
pub const OPENAI_ADMIN_KEY: &str = "openai-admin-key";
pub const ANTHROPIC_ADMIN_KEY: &str = "anthropic-admin-key";
pub const WARP_KEY: &str = "warp-api-key";
pub const AMP_KEY: &str = "amp-access-token";
pub const FACTORY_KEY: &str = "factory-api-key";

pub static PROVIDERS: &[ProviderMeta] = &[
    ProviderMeta {
        usage_url: "https://claude.ai/settings/usage",
        status_page: Some("https://status.claude.com"),
        cookie_domains: &["claude.ai"],
        fixes: &[Fix::Command("claude /login")],
        local_logs: true,
        brand: Some(brand_of("#AB4501", "#FE8F5B")),
        ..meta("claude", "Claude", Category::Subscription)
    },
    ProviderMeta {
        usage_url: "https://chatgpt.com/codex/settings/usage",
        status_page: Some("https://status.openai.com"),
        fixes: &[Fix::Command("codex login")],
        local_logs: true,
        brand: Some(brand_of("#FFFFFF", "#FFFFFF")),
        ..meta("openai", "ChatGPT", Category::Subscription)
    },
    ProviderMeta {
        usage_url: "https://grok.com/dashboard/",
        cookie_domains: &["grok.com"],
        fixes: &[Fix::Url("https://grok.com/dashboard/")],
        brand: Some(brand_of("#364F68", "#9FC7E8")),
        ..meta("grok", "Grok", Category::Subscription)
    },
    ProviderMeta {
        usage_url: "https://cursor.com/dashboard?tab=usage",
        status_page: Some("https://status.cursor.com"),
        cookie_domains: &["cursor.com"],
        fixes: &[Fix::Url("https://cursor.com/dashboard")],
        brand: Some(brand_of("#000000", "#000000")),
        ..meta("cursor", "Cursor", Category::Subscription)
    },
    ProviderMeta {
        usage_url: "https://github.com/settings/copilot",
        status_page: Some("https://www.githubstatus.com"),
        fixes: &[Fix::Command("gh auth login")],
        brand: Some(brand_of("#7D1453", "#FE8DC5")),
        ..meta("copilot", "GitHub Copilot", Category::Subscription)
    },
    ProviderMeta {
        usage_url: "https://aistudio.google.com/usage",
        fixes: &[Fix::Command("gemini")],
        local_logs: true,
        brand: Some(brand_of("#443493", "#CBCBFF")),
        ..meta("gemini", "Gemini CLI", Category::Subscription)
    },
    ProviderMeta {
        usage_url: "https://antigravity.google",
        fixes: &[Fix::Command("agy")],
        local_logs: true,
        brand: Some(brand_of("#006BB9", "#6FB6FF")),
        ..meta("antigravity", "Antigravity", Category::Subscription)
    },
    ProviderMeta {
        usage_url: "https://windsurf.com/subscription/usage",
        status_page: Some("https://status.windsurf.com"),
        fixes: &[Fix::Url("https://windsurf.com/profile")],
        brand: Some(brand_of("#01797A", "#03BBBB")),
        ..meta("windsurf", "Windsurf", Category::Subscription)
    },
    ProviderMeta {
        usage_url: "https://app.kiro.dev/account/usage",
        fixes: &[Fix::Command("kiro-cli login")],
        brand: Some(brand_of("#944FB1", "#D18EEE")),
        ..meta("kiro", "Kiro", Category::Subscription)
    },
    ProviderMeta {
        usage_url: "https://account.jetbrains.com/licenses",
        brand: Some(brand_of("#627402", "#9AB235")),
        ..meta("jetbrains", "JetBrains AI", Category::Subscription)
    },
    ProviderMeta {
        usage_url: "https://ampcode.com/settings",
        status_page: Some("https://ampcodestatus.com"),
        cookie_domains: &["ampcode.com"],
        local_logs: true,
        api_key: Some(ApiKeySpec {
            secret: AMP_KEY,
            label: "Amp access token",
            placeholder: "sgamp_…",
            env: &["AMP_API_KEY"],
            help_url: "https://ampcode.com/settings",
        }),
        fixes: &[Fix::Command("amp login")],
        brand: Some(brand_of("#BC405D", "#FD8298")),
        ..meta("amp", "Amp", Category::Subscription)
    },
    ProviderMeta {
        usage_url: "https://app.factory.ai/settings/billing",
        status_page: Some("https://status.factory.ai"),
        cookie_domains: &["factory.ai", "app.factory.ai"],
        local_logs: true,
        api_key: Some(ApiKeySpec {
            secret: FACTORY_KEY,
            label: "Factory API key",
            placeholder: "fk-…",
            env: &["FACTORY_API_KEY"],
            help_url: "https://app.factory.ai/settings/api-keys",
        }),
        brand: Some(brand_of("#4C65CB", "#89A4FF")),
        ..meta("factory", "Factory Droid", Category::Subscription)
    },
    ProviderMeta {
        usage_url: "https://app.augmentcode.com/account/subscription",
        status_page: Some("https://status.augmentcode.com"),
        cookie_domains: &["augmentcode.com", "app.augmentcode.com"],
        fixes: &[Fix::Url("https://app.augmentcode.com")],
        brand: Some(brand_of("#A4499E", "#E289DB")),
        ..meta("augment", "Augment Code", Category::Subscription)
    },
    ProviderMeta {
        usage_url: "https://zed.dev/account",
        cookie_domains: &["zed.dev"],
        fixes: &[Fix::Url("https://zed.dev/account")],
        brand: Some(brand_of("#04778B", "#02B8D6")),
        ..meta("zed", "Zed", Category::Subscription)
    },
    ProviderMeta {
        usage_url: "https://app.warp.dev/settings/billing",
        status_page: Some("https://status.warp.dev"),
        api_key: Some(ApiKeySpec {
            secret: WARP_KEY,
            label: "Warp API key",
            placeholder: "wk-…",
            env: &["WARP_API_KEY", "WARP_TOKEN"],
            help_url: "https://docs.warp.dev/reference/cli/api-keys",
        }),
        brand: Some(brand_of("#017B66", "#05BD9E")),
        ..meta("warp", "Warp", Category::Subscription)
    },
    ProviderMeta {
        usage_url: "https://openrouter.ai/settings/credits",
        api_key: Some(ApiKeySpec {
            secret: OPENROUTER_KEY,
            label: "OpenRouter API key",
            placeholder: "sk-or-…",
            env: &["OPENROUTER_API_KEY"],
            help_url: "https://openrouter.ai/settings/keys",
        }),
        brand: Some(brand_of("#297D0E", "#6DBA5C")),
        ..meta("openrouter", "OpenRouter", Category::Api)
    },
    ProviderMeta {
        usage_url: "https://platform.openai.com/usage",
        status_page: Some("https://status.openai.com"),
        api_key: Some(ApiKeySpec {
            secret: OPENAI_ADMIN_KEY,
            label: "OpenAI Admin key",
            placeholder: "sk-admin-…",
            env: &["OPENAI_ADMIN_KEY"],
            help_url: "https://platform.openai.com/settings/organization/admin-keys",
        }),
        brand: Some(brand_of("#027C51", "#2BBE81")),
        ..meta("openai-api", "OpenAI API", Category::Api)
    },
    ProviderMeta {
        usage_url: "https://platform.claude.com/usage",
        status_page: Some("https://status.claude.com"),
        api_key: Some(ApiKeySpec {
            secret: ANTHROPIC_ADMIN_KEY,
            label: "Anthropic Admin key",
            placeholder: "sk-ant-admin…",
            env: &["ANTHROPIC_ADMIN_KEY"],
            help_url: "https://platform.claude.com/settings/admin-keys",
        }),
        brand: Some(brand_of("#9E5D01", "#EA942F")),
        ..meta("anthropic-api", "Claude API", Category::Api)
    },
];

pub static TOOLS: &[ProviderMeta] = &[
    ProviderMeta {
        usage_url: "https://opencode.ai",
        local_logs: true,
        ..meta("opencode", "OpenCode", Category::Tool)
    },
    ProviderMeta {
        usage_url: "https://block.github.io/goose",
        local_logs: true,
        ..meta("goose", "Goose", Category::Tool)
    },
];

pub fn get(key: &str) -> Option<&'static ProviderMeta> {
    PROVIDERS.iter().chain(TOOLS).find(|p| p.key == key)
}

/// Display name; custom providers carry their own name after the prefix.
pub fn display_name(key: &str) -> String {
    match get(key) {
        Some(m) => m.name.to_string(),
        None => key.strip_prefix("custom:").unwrap_or(key).to_string(),
    }
}

/// The v1 contract only knows a fixed set of ids; everything else is "custom".
pub fn v1_id(key: &str) -> ProviderId {
    match key {
        "claude" => ProviderId::Claude,
        "openai" => ProviderId::Openai,
        "grok" => ProviderId::Grok,
        "cursor" => ProviderId::Cursor,
        "copilot" => ProviderId::Copilot,
        "gemini" => ProviderId::Gemini,
        "openrouter" => ProviderId::Openrouter,
        "anthropic-api" => ProviderId::AnthropicApi,
        "openai-api" => ProviderId::OpenaiApi,
        "windsurf" => ProviderId::Windsurf,
        "kiro" => ProviderId::Kiro,
        "antigravity" => ProviderId::Antigravity,
        _ => ProviderId::Custom,
    }
}

/// A provider's identity color. Custom providers (`custom_keys`, in the order
/// they were added) take the next color from `CUSTOM_BRANDS`.
pub fn brand_for(key: &str, custom_keys: &[String]) -> Option<Brand> {
    get(key).and_then(|m| m.brand).or_else(|| {
        let i = custom_keys.iter().position(|k| k == key)?;
        Some(CUSTOM_BRANDS[i % CUSTOM_BRANDS.len()])
    })
}

/// Keychain entry for a provider's pasted `Cookie:` header.
pub fn cookie_secret(key: &str) -> String {
    format!("cookie:{key}")
}

/// Every keychain entry a refresh may need.
pub fn secret_names(custom_keys: &[String]) -> Vec<String> {
    let mut names: Vec<String> = PROVIDERS
        .iter()
        .filter_map(|p| p.api_key.map(|k| k.secret.to_string()))
        .collect();
    names.extend(
        PROVIDERS
            .iter()
            .filter(|p| !p.cookie_domains.is_empty() && p.key != "grok")
            .map(|p| cookie_secret(p.key)),
    );
    names.extend(custom_keys.iter().map(|k| format!("{k}:api-key")));
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_unique_and_v1_ids_stay_in_contract() {
        let mut keys: Vec<_> = PROVIDERS.iter().map(|p| p.key).collect();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), PROVIDERS.len());
        assert_eq!(v1_id("windsurf"), ProviderId::Windsurf);
        assert_eq!(v1_id("grok"), ProviderId::Grok);
        assert_eq!(get("grok").unwrap().cookie_domains, &["grok.com"]);
        assert!(!secret_names(&[]).contains(&cookie_secret("grok")));
        assert_eq!(v1_id("antigravity"), ProviderId::Antigravity);
        assert!(get("antigravity").unwrap().local_logs);
        assert_eq!(v1_id("amp"), ProviderId::Custom);
        assert_eq!(display_name("custom:My Proxy"), "My Proxy");
        assert_eq!(display_name("zed"), "Zed");
        let v = serde_json::to_value(get("claude").unwrap()).unwrap();
        assert_eq!(v["fixes"][0]["kind"], "command");
        assert!(secret_names(&["custom:x".into()]).contains(&"cookie:claude".to_string()));
    }

    #[test]
    fn every_provider_has_its_own_brand_color() {
        let hex = |s: &str| {
            s.len() == 7 && s.starts_with('#') && u32::from_str_radix(&s[1..], 16).is_ok()
        };
        let mut seen = Vec::new();
        for b in PROVIDERS
            .iter()
            .map(|m| m.brand.expect(m.key))
            .chain(CUSTOM_BRANDS.iter().copied())
        {
            assert!(hex(b.light) && hex(b.dark), "{b:?}");
            assert!(!seen.contains(&b), "duplicate {b:?}");
            seen.push(b);
        }
        let customs = vec!["custom:a".to_string(), "custom:b".to_string()];
        assert_eq!(brand_for("custom:b", &customs), Some(CUSTOM_BRANDS[1]));
        assert_eq!(brand_for("custom:gone", &customs), None);
        assert_eq!(
            brand_for("openai", &customs).map(|b| b.dark),
            Some("#FFFFFF")
        );
    }
}
