//! Local identity and secrets. The device id is a random UUID (never the OS
//! username or hostname); API keys live in the macOS Keychain / Windows
//! Credential Manager, never in plain files.

use std::path::Path;

use serde::{Deserialize, Serialize};

const SETTINGS_FILE: &str = "settings.json";
const KEYCHAIN_SERVICE: &str = "com.tokencostsai.tokenbar";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Settings {
    device_id: String,
}

pub fn device_id(config_dir: &Path) -> String {
    let path = config_dir.join(SETTINGS_FILE);
    if let Some(s) = std::fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice::<Settings>(&b).ok())
    {
        if uuid::Uuid::parse_str(&s.device_id).is_ok() {
            return s.device_id;
        }
    }
    let id = uuid::Uuid::new_v4().to_string();
    let saved = std::fs::create_dir_all(config_dir).and_then(|_| {
        std::fs::write(
            &path,
            serde_json::to_vec_pretty(&Settings {
                device_id: id.clone(),
            })
            .unwrap_or_default(),
        )
    });
    if let Err(e) = saved {
        log::warn!("could not persist device id: {e}");
    }
    id
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum KeychainItem {
    Secret { name: String },
    Browser { provider: String, browser: String },
    ClaudeCode,
}

#[derive(Debug)]
pub enum KeychainReadError {
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    AuthorizationRequired,
    Other(String),
}

impl std::fmt::Display for KeychainReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::AuthorizationRequired => "Keychain access requires authorization",
            Self::Other(message) => message,
        })
    }
}

impl From<String> for KeychainReadError {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}

#[cfg(target_os = "macos")]
impl From<security_framework::base::Error> for KeychainReadError {
    fn from(err: security_framework::base::Error) -> Self {
        match err.code() {
            -25308 | -25315 | -25293 | -128 => Self::AuthorizationRequired,
            _ => Self::Other(err.to_string()),
        }
    }
}

#[cfg(target_os = "macos")]
fn keychain_call<T>(
    interactive: bool,
    action: impl FnOnce() -> Result<T, KeychainReadError>,
) -> Result<T, KeychainReadError> {
    use security_framework::os::macos::keychain::SecKeychain;

    // Keychain Services uses a process-wide interaction setting. Serialize reads
    // and writes so a silent read cannot suppress a user-initiated request.
    static KEYCHAIN_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _lock = KEYCHAIN_LOCK.lock().unwrap();
    let _silent = if !interactive && SecKeychain::user_interaction_allowed()? {
        Some(SecKeychain::disable_user_interaction()?)
    } else {
        None
    };
    action()
}

#[cfg(not(target_os = "macos"))]
fn keychain_call<T>(
    _interactive: bool,
    action: impl FnOnce() -> Result<T, KeychainReadError>,
) -> Result<T, KeychainReadError> {
    action()
}

pub fn read_password(
    service: &str,
    account: &str,
    interactive: bool,
) -> Result<Option<String>, KeychainReadError> {
    keychain_call(interactive, || {
        match keyring::Entry::new(service, account).and_then(|entry| entry.get_password()) {
            Ok(password) => Ok(Some(password).filter(|s| !s.is_empty())),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => {
                #[cfg(target_os = "macos")]
                if let keyring::Error::PlatformFailure(cause) = &err {
                    if let Some(status) = cause.downcast_ref::<security_framework::base::Error>() {
                        return Err((*status).into());
                    }
                }
                Err(err.to_string().into())
            }
        }
    })
}

pub fn get_secret(name: &str, interactive: bool) -> Result<Option<String>, KeychainReadError> {
    read_password(KEYCHAIN_SERVICE, name, interactive)
}

#[cfg(target_os = "macos")]
pub fn claude_code_credentials(interactive: bool) -> Result<Option<String>, KeychainReadError> {
    use security_framework::item::{ItemClass, ItemSearchOptions, Limit, SearchResult};

    keychain_call(interactive, || {
        let mut query = ItemSearchOptions::new();
        query
            .class(ItemClass::generic_password())
            .service("Claude Code-credentials")
            .load_data(true)
            .limit(Limit::Max(1));
        match query.search() {
            Ok(results) => match results.into_iter().next() {
                Some(SearchResult::Data(data)) => String::from_utf8(data)
                    .map(Some)
                    .map_err(|_| "Claude Code credentials are not UTF-8".to_string().into()),
                _ => Ok(None),
            },
            Err(err) if err.code() == -25300 => Ok(None),
            Err(err) => Err(err.into()),
        }
    })
}

#[cfg(not(target_os = "macos"))]
pub fn claude_code_credentials(_interactive: bool) -> Result<Option<String>, KeychainReadError> {
    Ok(None)
}

/// `None` or an empty value deletes the stored secret.
pub fn set_secret(name: &str, value: Option<&str>) -> Result<(), String> {
    keychain_call(true, || {
        let entry = keyring::Entry::new(KEYCHAIN_SERVICE, name).map_err(|e| e.to_string())?;
        match value.map(str::trim).filter(|v| !v.is_empty()) {
            Some(v) => entry.set_password(v),
            None => match entry.delete_credential() {
                Err(keyring::Error::NoEntry) => Ok(()),
                result => result,
            },
        }
        .map_err(|e| e.to_string().into())
    })
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_id_is_stable_random_uuid() {
        let dir = tempfile::tempdir().unwrap();
        let a = device_id(dir.path());
        let b = device_id(dir.path());
        assert_eq!(a, b);
        assert_eq!(uuid::Uuid::parse_str(&a).unwrap().get_version_num(), 4);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn silent_keychain_call_restores_interaction() {
        use security_framework::os::macos::keychain::SecKeychain;

        let before = keychain_call(true, || Ok(SecKeychain::user_interaction_allowed()?)).unwrap();
        let denied: Result<(), _> = keychain_call(false, || {
            assert!(!SecKeychain::user_interaction_allowed()?);
            Err(KeychainReadError::AuthorizationRequired)
        });
        assert!(matches!(
            denied,
            Err(KeychainReadError::AuthorizationRequired)
        ));
        let after = keychain_call(true, || Ok(SecKeychain::user_interaction_allowed()?)).unwrap();
        assert_eq!(before, after);
    }
}
