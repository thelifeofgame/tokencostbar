//! Apps started from Finder, the Dock or a login item inherit launchd's
//! minimal PATH, so CLIs installed by Homebrew, npm or cargo (`gh`, `claude`,
//! `kiro-cli`, ...) are invisible to them. Merge in the login shell's PATH.

use std::path::Path;

/// Directories CLIs commonly live in, used when the login shell can't be read.
#[cfg(unix)]
const FALLBACK_DIRS: &[&str] = &[
    "/opt/homebrew/bin",
    "/usr/local/bin",
    "~/.local/bin",
    "~/.npm-global/bin",
    "~/.bun/bin",
    "~/.cargo/bin",
    "~/.volta/bin",
];

pub fn fix_path() {
    #[cfg(unix)]
    {
        let current = std::env::var("PATH").unwrap_or_default();
        let login = login_shell_path().unwrap_or_default();
        let home = dirs::home_dir();
        let fallbacks: Vec<String> = FALLBACK_DIRS
            .iter()
            .filter_map(|d| match (d.strip_prefix("~/"), &home) {
                (Some(rest), Some(h)) => Some(h.join(rest).display().to_string()),
                (Some(_), None) => None,
                (None, _) => Some((*d).to_string()),
            })
            .filter(|d| Path::new(d).is_dir())
            .collect();
        let merged = merge_paths(&current, &login, &fallbacks);
        if merged != current {
            log::info!("PATH extended for GUI launch");
            std::env::set_var("PATH", merged);
        }
    }
}

/// Keeps `current` first (the launch environment wins), then adds entries
/// from the login shell and fallbacks that are not already present.
pub fn merge_paths(current: &str, login: &str, fallbacks: &[String]) -> String {
    let mut out: Vec<&str> = Vec::new();
    let parts = current
        .split(':')
        .chain(login.split(':'))
        .chain(fallbacks.iter().map(String::as_str));
    for p in parts {
        if !p.is_empty() && !out.contains(&p) {
            out.push(p);
        }
    }
    out.join(":")
}

#[cfg(unix)]
fn login_shell_path() -> Option<String> {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
    // Markers fence the value off from anything rc files print.
    let mut child = Command::new(shell)
        .args(["-ilc", "printf '__TB_PATH__%s__TB_END__' \"$PATH\""])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                log::warn!("login shell PATH lookup timed out");
                return None;
            }
        }
    }
    let out = child.wait_with_output().ok()?;
    extract_marked(&String::from_utf8_lossy(&out.stdout))
}

fn extract_marked(s: &str) -> Option<String> {
    let start = s.find("__TB_PATH__")? + "__TB_PATH__".len();
    let end = s[start..].find("__TB_END__")? + start;
    Some(s[start..end].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_keeps_order_and_dedupes() {
        let merged = merge_paths(
            "/usr/bin:/bin",
            "/opt/homebrew/bin:/usr/bin:/Users/x/.local/bin",
            &["/usr/local/bin".into(), "/bin".into()],
        );
        assert_eq!(
            merged,
            "/usr/bin:/bin:/opt/homebrew/bin:/Users/x/.local/bin:/usr/local/bin"
        );
        assert_eq!(merge_paths("", "", &[]), "");
    }

    #[test]
    fn extracts_value_between_markers() {
        let noisy = "Welcome!\n__TB_PATH__/a:/b__TB_END__\nbye";
        assert_eq!(extract_marked(noisy).as_deref(), Some("/a:/b"));
        assert_eq!(extract_marked("no markers"), None);
    }
}
