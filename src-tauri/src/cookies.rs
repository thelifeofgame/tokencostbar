//! Opt-in browser session import. Reads only the cookies of the domains a
//! provider names, from the one browser the user picked for that provider.
//! Values stay in memory for the request; nothing is written anywhere.
//!
//! - Chromium family (Chrome, Edge, Brave, Arc, Chromium): `Cookies` SQLite.
//!   macOS: AES-128-CBC with a key from the browser's "Safe Storage" Keychain
//!   item (authorization starts from Settings). Windows: AES-256-GCM with a DPAPI-held
//!   key; Chrome 127+ "app-bound" (`v20`) cookies can't be read by other apps.
//! - Firefox: `cookies.sqlite`, stored in plain text.
//! - Safari (macOS): `Cookies.binarycookies`; needs Full Disk Access.
//!
//! macOS 27 also guards Chrome's, Edge's and Firefox's data folders with no
//! prompt; Full Disk Access lets TokenBar read them. The grant follows the
//! code signature.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::Serialize;

use crate::settings::KeychainReadError;

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct BrowserInfo {
    pub id: &'static str,
    pub name: &'static str,
}

struct Chromium {
    id: &'static str,
    name: &'static str,
    /// User-data dir relative to Application Support (macOS) / LocalAppData (Windows).
    mac_dir: &'static str,
    win_dir: &'static str,
    /// macOS Keychain service holding the cookie key.
    safe_storage: &'static str,
    safe_storage_account: &'static str,
}

const CHROMIUM: &[Chromium] = &[
    Chromium {
        id: "chrome",
        name: "Google Chrome",
        mac_dir: "Google/Chrome",
        win_dir: "Google/Chrome/User Data",
        safe_storage: "Chrome Safe Storage",
        safe_storage_account: "Chrome",
    },
    Chromium {
        id: "edge",
        name: "Microsoft Edge",
        mac_dir: "Microsoft Edge",
        win_dir: "Microsoft/Edge/User Data",
        safe_storage: "Microsoft Edge Safe Storage",
        safe_storage_account: "Microsoft Edge",
    },
    Chromium {
        id: "brave",
        name: "Brave",
        mac_dir: "BraveSoftware/Brave-Browser",
        win_dir: "BraveSoftware/Brave-Browser/User Data",
        safe_storage: "Brave Safe Storage",
        safe_storage_account: "Brave",
    },
    Chromium {
        id: "arc",
        name: "Arc",
        mac_dir: "Arc/User Data",
        win_dir: "Packages/TheBrowserCompany.Arc_ttt1ap7aakyb4/LocalCache/Local/Arc/User Data",
        safe_storage: "Arc Safe Storage",
        safe_storage_account: "Arc",
    },
    Chromium {
        id: "chromium",
        name: "Chromium",
        mac_dir: "Chromium",
        win_dir: "Chromium/User Data",
        safe_storage: "Chromium Safe Storage",
        safe_storage_account: "Chromium",
    },
];

/// Cookie keys read this session, so the Keychain prompt appears once.
static KEY_CACHE: Mutex<Option<HashMap<&'static str, Vec<u8>>>> = Mutex::new(None);

#[derive(Clone, Debug, PartialEq)]
pub struct Cookie {
    pub host: String,
    pub name: String,
    pub value: String,
}

fn host_matches(host: &str, domain: &str) -> bool {
    let h = host.trim_start_matches('.');
    h == domain || h.ends_with(&format!(".{domain}"))
}

/// `Cookie:` header for `domains`, most specific host last so it wins on name clashes.
pub fn header(cookies: &[Cookie]) -> Option<String> {
    let mut by_name: Vec<&Cookie> = cookies.iter().filter(|c| !c.value.is_empty()).collect();
    by_name.sort_by_key(|c| c.host.trim_start_matches('.').len());
    let mut seen: HashMap<&str, &str> = HashMap::new();
    for c in &by_name {
        seen.insert(&c.name, &c.value);
    }
    let mut parts: Vec<String> = seen.into_iter().map(|(n, v)| format!("{n}={v}")).collect();
    parts.sort();
    (!parts.is_empty()).then(|| parts.join("; "))
}

fn chromium_root(b: &Chromium) -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        Some(dirs::config_dir()?.join(b.mac_dir))
    } else if cfg!(windows) {
        Some(dirs::data_local_dir()?.join(b.win_dir))
    } else {
        None
    }
}

fn chromium_dbs(root: &Path) -> std::io::Result<Vec<PathBuf>> {
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e),
    };
    let mut dbs = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name != "Default" && !name.starts_with("Profile ") {
            continue;
        }
        for path in [
            entry.path().join("Network/Cookies"),
            entry.path().join("Cookies"),
        ] {
            match std::fs::metadata(&path) {
                Ok(meta) => dbs.push((meta.modified()?, path)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
    }
    dbs.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
    Ok(dbs.into_iter().map(|(_, path)| path).collect())
}

/// The browser keeps a cookie store here, or macOS guards its folder (the
/// error from `load` then says how to allow it).
fn installed(dbs: std::io::Result<Vec<PathBuf>>) -> bool {
    match dbs {
        Ok(dbs) => !dbs.is_empty(),
        Err(e) => e.kind() == std::io::ErrorKind::PermissionDenied,
    }
}

/// The UI matches the "macOS blocked access to" prefix to offer the settings link.
fn access_error(browser: &str, e: &std::io::Error) -> String {
    if cfg!(target_os = "macos") && e.kind() == std::io::ErrorKind::PermissionDenied {
        format!(
            "macOS blocked access to {browser} data. Give TokenBar Full Disk Access in System Settings → Privacy & Security, then refresh."
        )
    } else {
        format!("Cannot access {browser} profile data: {e}")
    }
}

fn preferred_chromium_db<'a>(root: &Path, dbs: &'a [PathBuf]) -> Option<&'a Path> {
    // An inactive profile's background writes can make its database newer.
    let state = std::fs::read(root.join("Local State"))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
    state
        .as_ref()
        .and_then(|s| s["profile"]["last_used"].as_str())
        .and_then(|name| dbs.iter().find(|db| db.starts_with(root.join(name))))
        .or_else(|| dbs.first())
        .map(PathBuf::as_path)
}

fn firefox_dbs() -> std::io::Result<Vec<PathBuf>> {
    let base = if cfg!(target_os = "macos") {
        dirs::config_dir().map(|d| d.join("Firefox").join("Profiles"))
    } else if cfg!(windows) {
        dirs::config_dir().map(|d| d.join("Mozilla").join("Firefox").join("Profiles"))
    } else {
        dirs::home_dir().map(|h| h.join(".mozilla").join("firefox"))
    };
    let Some(base) = base else { return Ok(vec![]) };
    let entries = match std::fs::read_dir(base) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e),
    };
    let mut dbs: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .map(|e| e.path().join("cookies.sqlite"))
        .filter_map(|p| Some((std::fs::metadata(&p).ok()?.modified().ok()?, p)))
        .collect();
    dbs.sort_by_key(|d| std::cmp::Reverse(d.0));
    Ok(dbs.into_iter().map(|d| d.1).collect())
}

fn safari_file() -> Option<PathBuf> {
    let home = dirs::home_dir()?;
    [
        home.join("Library/Containers/com.apple.Safari/Data/Library/Cookies/Cookies.binarycookies"),
        home.join("Library/Cookies/Cookies.binarycookies"),
    ]
    .into_iter()
    .find(|p| p.exists())
}

/// The name `open -a` (macOS) or `start` (Windows) knows a browser by, so a
/// sign-in page opens in the browser whose session TokenBar reads.
pub fn app_name(id: &str) -> Option<&'static str> {
    let mac = cfg!(target_os = "macos");
    Some(match id {
        "chrome" if mac => "Google Chrome",
        "chrome" => "chrome",
        "edge" if mac => "Microsoft Edge",
        "edge" => "msedge",
        "brave" if mac => "Brave Browser",
        "brave" => "brave",
        "arc" => "Arc",
        "chromium" if mac => "Chromium",
        "chromium" => "chromium",
        "firefox" if mac => "Firefox",
        "firefox" => "firefox",
        "safari" if mac => "Safari",
        _ => return None,
    })
}

/// Browsers installed here that keep a cookie store TokenBar knows how to read.
pub fn available() -> Vec<BrowserInfo> {
    let mut out: Vec<BrowserInfo> = CHROMIUM
        .iter()
        .filter(|b| chromium_root(b).is_some_and(|root| installed(chromium_dbs(&root))))
        .map(|b| BrowserInfo {
            id: b.id,
            name: b.name,
        })
        .collect();
    if installed(firefox_dbs()) {
        out.push(BrowserInfo {
            id: "firefox",
            name: "Firefox",
        });
    }
    if cfg!(target_os = "macos") && safari_file().is_some() {
        out.push(BrowserInfo {
            id: "safari",
            name: "Safari",
        });
    }
    out
}

/// Opens a browser's SQLite store without taking its locks (the browser may be running).
fn open_immutable(path: &Path) -> Result<rusqlite::Connection, String> {
    let uri = format!("file:{}?immutable=1", path.display());
    rusqlite::Connection::open_with_flags(
        uri,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
            | rusqlite::OpenFlags::SQLITE_OPEN_URI
            | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("cannot open cookie store: {e}"))
}

/// Reads the cookies for `domains` from `browser`; `Ok(None)` when none exist.
pub fn load(browser: &str, domains: &[&str]) -> Result<Option<String>, KeychainReadError> {
    let cookies = match browser {
        "firefox" => firefox_cookies(domains)?,
        "safari" => safari_cookies(domains)?,
        id => {
            let b = CHROMIUM
                .iter()
                .find(|b| b.id == id)
                .ok_or_else(|| format!("unknown browser {id}"))?;
            chromium_cookies(b, domains)?
        }
    };
    Ok(header(&cookies))
}

fn firefox_cookies(domains: &[&str]) -> Result<Vec<Cookie>, String> {
    let dbs = firefox_dbs().map_err(|e| access_error("Firefox", &e))?;
    let Some(db) = dbs.into_iter().next() else {
        return Ok(vec![]);
    };
    let conn = open_immutable(&db)?;
    let mut stmt = conn
        .prepare("SELECT host, name, value FROM moz_cookies")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            Ok(Cookie {
                host: r.get(0)?,
                name: r.get(1)?,
                value: r.get(2)?,
            })
        })
        .map_err(|e| e.to_string())?;
    Ok(rows
        .flatten()
        .filter(|c| domains.iter().any(|d| host_matches(&c.host, d)))
        .collect())
}

fn chromium_cookies(b: &Chromium, domains: &[&str]) -> Result<Vec<Cookie>, KeychainReadError> {
    let Some(root) = chromium_root(b) else {
        return Ok(vec![]);
    };
    let dbs = chromium_dbs(&root).map_err(|e| access_error(b.name, &e))?;
    let Some(db) = preferred_chromium_db(&root, &dbs) else {
        return Ok(vec![]);
    };
    let conn = open_immutable(db)?;
    // Since meta version 24 the plaintext starts with SHA-256(host_key).
    let meta_version: i64 = conn
        .query_row("SELECT value FROM meta WHERE key = 'version'", [], |r| {
            r.get::<_, String>(0)
        })
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut stmt = conn
        .prepare("SELECT host_key, name, value, encrypted_value FROM cookies")
        .map_err(|e| e.to_string())?;
    let rows: Vec<(String, String, String, Vec<u8>)> = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Vec<u8>>(3)?,
            ))
        })
        .map_err(|e| e.to_string())?
        .flatten()
        .filter(|(host, ..)| domains.iter().any(|d| host_matches(host, d)))
        .collect();
    if rows.is_empty() {
        return Ok(vec![]);
    }
    let key = if rows.iter().any(|(_, _, value, _)| value.is_empty()) {
        cookie_key(b, false)?
    } else {
        Vec::new()
    };
    let mut out = Vec::new();
    for (host, name, value, enc) in rows {
        let value = if !value.is_empty() {
            value
        } else {
            match decrypt(&key, &enc, meta_version >= 24) {
                Ok(v) => v,
                Err(e) => return Err(format!("{}: {e}", b.name).into()),
            }
        };
        out.push(Cookie { host, name, value });
    }
    Ok(out)
}

pub fn authorize_browser(browser: &str) -> Result<(), KeychainReadError> {
    let b = CHROMIUM
        .iter()
        .find(|b| b.id == browser)
        .ok_or_else(|| format!("unknown Chromium browser {browser}"))?;
    cookie_key(b, true).map(drop)
}

fn cookie_key(b: &Chromium, interactive: bool) -> Result<Vec<u8>, KeychainReadError> {
    let mut cache = KEY_CACHE.lock().unwrap();
    if let Some(k) = cache.as_ref().and_then(|m| m.get(b.id)) {
        return Ok(k.clone());
    }
    let key = platform_key(b, interactive)?;
    cache
        .get_or_insert_with(HashMap::new)
        .insert(b.id, key.clone());
    Ok(key)
}

#[cfg(target_os = "macos")]
fn platform_key(b: &Chromium, interactive: bool) -> Result<Vec<u8>, KeychainReadError> {
    let password =
        crate::settings::read_password(b.safe_storage, b.safe_storage_account, interactive)?
            .ok_or_else(|| format!("{} cookie key was not found in Keychain", b.name))?;
    Ok(mac_key(password.as_bytes()))
}

#[cfg(windows)]
fn platform_key(b: &Chromium, _interactive: bool) -> Result<Vec<u8>, String> {
    use base64::Engine;
    let root = chromium_root(b).ok_or("no profile directory")?;
    let state: serde_json::Value = serde_json::from_slice(
        &std::fs::read(root.join("Local State")).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let enc = state["os_crypt"]["encrypted_key"]
        .as_str()
        .ok_or("no encrypted_key in Local State")?;
    let raw = base64::engine::general_purpose::STANDARD
        .decode(enc)
        .map_err(|e| e.to_string())?;
    let blob = raw.strip_prefix(b"DPAPI").ok_or("unexpected key format")?;
    dpapi_unprotect(blob)
}

#[cfg(not(any(target_os = "macos", windows)))]
fn platform_key(_: &Chromium, _interactive: bool) -> Result<Vec<u8>, String> {
    Err(
        "Chromium cookie import isn't supported on this platform; use Firefox or paste the cookie"
            .into(),
    )
}

#[cfg(windows)]
fn dpapi_unprotect(data: &[u8]) -> Result<Vec<u8>, String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CryptUnprotectData, CRYPT_INTEGER_BLOB};
    let mut input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // SAFETY: input points at `data` for the call; output is allocated by the API and freed below.
    let ok = unsafe {
        CryptUnprotectData(
            &mut input,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
            &mut output,
        )
    };
    if ok == 0 {
        return Err("Windows refused to unlock the browser's cookie key".into());
    }
    // SAFETY: on success output holds cbData bytes owned by us until LocalFree.
    let key = unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec() };
    unsafe { LocalFree(output.pbData as _) };
    Ok(key)
}

/// Chromium's macOS cookie key: PBKDF2-HMAC-SHA1(password, "saltysalt", 1003) → 16 bytes.
pub fn mac_key(password: &[u8]) -> Vec<u8> {
    let mut key = [0u8; 16];
    pbkdf2::pbkdf2_hmac::<sha1::Sha1>(password, b"saltysalt", 1003, &mut key);
    key.to_vec()
}

fn decrypt(key: &[u8], enc: &[u8], strip_hash: bool) -> Result<String, String> {
    let plain = if enc.starts_with(b"v20") {
        return Err("this browser locks its cookies to itself (app-bound encryption); use Firefox or paste the Cookie header".into());
    } else if key.len() == 16 && enc.starts_with(b"v10") {
        use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
        let iv = [b' '; 16];
        cbc::Decryptor::<aes::Aes128>::new_from_slices(key, &iv)
            .map_err(|e| e.to_string())?
            .decrypt_padded_vec_mut::<Pkcs7>(&enc[3..])
            .map_err(|_| "cookie decryption failed".to_string())?
    } else if key.len() == 32
        && (enc.starts_with(b"v10") || enc.starts_with(b"v11"))
        && enc.len() > 15
    {
        use aes_gcm::aead::{Aead, KeyInit};
        let cipher = aes_gcm::Aes256Gcm::new_from_slice(key).map_err(|e| e.to_string())?;
        cipher
            .decrypt(aes_gcm::Nonce::from_slice(&enc[3..15]), &enc[15..])
            .map_err(|_| "cookie decryption failed".to_string())?
    } else {
        return Err("unsupported cookie encryption".into());
    };
    let body = if strip_hash && plain.len() >= 32 {
        &plain[32..]
    } else {
        &plain[..]
    };
    String::from_utf8(body.to_vec()).map_err(|_| "cookie is not text".into())
}

fn safari_cookies(domains: &[&str]) -> Result<Vec<Cookie>, String> {
    let Some(path) = safari_file() else {
        return Ok(vec![]);
    };
    let raw = std::fs::read(&path).map_err(|_| {
        "Safari cookies need Full Disk Access for TokenBar (System Settings → Privacy & Security)".to_string()
    })?;
    Ok(parse_binarycookies(&raw)
        .into_iter()
        .filter(|c| domains.iter().any(|d| host_matches(&c.host, d)))
        .collect())
}

/// Parses Safari's `Cookies.binarycookies`.
pub fn parse_binarycookies(raw: &[u8]) -> Vec<Cookie> {
    let be = |b: &[u8], at: usize| {
        b.get(at..at + 4)
            .map(|s| u32::from_be_bytes(s.try_into().unwrap()) as usize)
    };
    let le = |b: &[u8], at: usize| {
        b.get(at..at + 4)
            .map(|s| u32::from_le_bytes(s.try_into().unwrap()) as usize)
    };
    let cstr = |b: &[u8], at: usize| -> Option<String> {
        let s = b.get(at..)?;
        let end = s.iter().position(|&c| c == 0)?;
        String::from_utf8(s[..end].to_vec()).ok()
    };
    let mut out = Vec::new();
    if raw.get(..4) != Some(b"cook") {
        return out;
    }
    let Some(pages) = be(raw, 4) else { return out };
    let sizes: Vec<usize> = (0..pages).filter_map(|i| be(raw, 8 + i * 4)).collect();
    let mut offset = 8 + pages * 4;
    for size in sizes {
        let Some(page) = raw.get(offset..offset + size) else {
            break;
        };
        offset += size;
        let Some(count) = le(page, 4) else { continue };
        for i in 0..count {
            let Some(start) = le(page, 8 + i * 4) else {
                break;
            };
            let Some(rec) = page.get(start..) else {
                continue;
            };
            let (Some(url), Some(name), Some(value)) = (le(rec, 16), le(rec, 20), le(rec, 28))
            else {
                continue;
            };
            if let (Some(host), Some(name), Some(value)) =
                (cstr(rec, url), cstr(rec, name), cstr(rec, value))
            {
                out.push(Cookie { host, name, value });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chromium_uses_last_profile_before_newest_cookie_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let default = root.join("Default/Network/Cookies");
        let last_used = root.join("Profile 2/Network/Cookies");
        let newest_first = [default.clone(), last_used.clone()];
        assert_eq!(
            preferred_chromium_db(root, &newest_first),
            Some(default.as_path())
        );
        std::fs::write(
            root.join("Local State"),
            r#"{"profile":{"last_used":"Profile 2"}}"#,
        )
        .unwrap();
        assert_eq!(
            preferred_chromium_db(root, &newest_first),
            Some(last_used.as_path())
        );
    }

    #[test]
    fn every_listed_browser_can_be_opened_by_name() {
        for b in CHROMIUM {
            assert!(app_name(b.id).is_some(), "{}", b.id);
        }
        assert!(app_name("firefox").is_some());
        assert_eq!(app_name("safari").is_some(), cfg!(target_os = "macos"));
        assert_eq!(app_name("netscape"), None);
    }

    #[test]
    fn guarded_browser_folder_is_listed_and_explained() {
        use std::io::{Error, ErrorKind};
        // macOS 27 refuses to list a guarded folder with EPERM.
        let eperm = Error::from_raw_os_error(1);
        assert!(installed(Err(Error::from_raw_os_error(1))));
        assert!(!installed(Err(Error::from(ErrorKind::NotFound))));
        assert!(!installed(Ok(vec![])));
        let msg = access_error("Google Chrome", &eperm);
        if cfg!(target_os = "macos") {
            assert!(msg.starts_with("macOS blocked access to Google Chrome data."));
            assert!(msg.contains("Full Disk Access"));
        } else {
            assert!(msg.starts_with("Cannot access Google Chrome profile data"));
        }
        assert!(
            access_error("Firefox", &Error::from(ErrorKind::InvalidData))
                .starts_with("Cannot access Firefox profile data")
        );
    }

    #[test]
    fn decrypts_macos_v10_cookie_with_hash_prefix() {
        use aes::cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyIvInit};
        let key = mac_key(b"peanuts-test-password");
        let mut plain = vec![7u8; 32]; // SHA-256(host) prefix stand-in
        plain.extend_from_slice(b"session-value");
        let ct = cbc::Encryptor::<aes::Aes128>::new_from_slices(&key, &[b' '; 16])
            .unwrap()
            .encrypt_padded_vec_mut::<Pkcs7>(&plain);
        let mut enc = b"v10".to_vec();
        enc.extend(ct);
        assert_eq!(decrypt(&key, &enc, true).unwrap(), "session-value");
        assert!(decrypt(&key, b"v20abc", true)
            .unwrap_err()
            .contains("app-bound"));
    }

    #[test]
    fn decrypts_windows_gcm_cookie() {
        use aes_gcm::aead::{Aead, KeyInit};
        let key = [3u8; 32];
        let nonce = [9u8; 12];
        let ct = aes_gcm::Aes256Gcm::new_from_slice(&key)
            .unwrap()
            .encrypt(aes_gcm::Nonce::from_slice(&nonce), b"tok".as_ref())
            .unwrap();
        let mut enc = b"v10".to_vec();
        enc.extend_from_slice(&nonce);
        enc.extend(ct);
        assert_eq!(decrypt(&key, &enc, false).unwrap(), "tok");
    }

    #[test]
    fn builds_header_for_matching_domains_only() {
        let cs = vec![
            Cookie {
                host: ".claude.ai".into(),
                name: "sessionKey".into(),
                value: "a".into(),
            },
            Cookie {
                host: "claude.ai".into(),
                name: "sessionKey".into(),
                value: "b".into(),
            },
            Cookie {
                host: ".evilclaude.ai".into(),
                name: "x".into(),
                value: "y".into(),
            },
        ];
        assert!(host_matches(".claude.ai", "claude.ai"));
        assert!(host_matches("app.factory.ai", "factory.ai"));
        assert!(!host_matches(".evilclaude.ai", "claude.ai"));
        let mine: Vec<Cookie> = cs
            .into_iter()
            .filter(|c| host_matches(&c.host, "claude.ai"))
            .collect();
        assert_eq!(header(&mine).as_deref(), Some("sessionKey=b"));
        assert_eq!(header(&[]), None);
    }

    #[test]
    fn parses_binarycookies() {
        // One page holding one cookie record.
        let mut rec = vec![0u8; 56];
        let strings = b"example.com\0sid\0/\0abc\0";
        let size = (56 + strings.len()) as u32;
        rec[0..4].copy_from_slice(&size.to_le_bytes());
        rec[16..20].copy_from_slice(&56u32.to_le_bytes()); // url
        rec[20..24].copy_from_slice(&(56u32 + 12).to_le_bytes()); // name
        rec[24..28].copy_from_slice(&(56u32 + 16).to_le_bytes()); // path
        rec[28..32].copy_from_slice(&(56u32 + 18).to_le_bytes()); // value
        rec.extend_from_slice(strings);
        let mut page = vec![0, 0, 1, 0];
        page.extend_from_slice(&1u32.to_le_bytes());
        page.extend_from_slice(&16u32.to_le_bytes());
        page.extend_from_slice(&[0, 0, 0, 0]);
        page.extend(rec);
        let mut file = b"cook".to_vec();
        file.extend_from_slice(&1u32.to_be_bytes());
        file.extend_from_slice(&(page.len() as u32).to_be_bytes());
        file.extend(page);
        let cs = parse_binarycookies(&file);
        assert_eq!(
            cs,
            vec![Cookie {
                host: "example.com".into(),
                name: "sid".into(),
                value: "abc".into()
            }]
        );
        assert!(parse_binarycookies(b"nope").is_empty());
    }
}
