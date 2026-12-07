//! User hooks: local programs run when an event fires (quota low, reset,
//! sign-in lost, incident). Off unless configured; details go in environment
//! variables, never in arguments, and no secret is ever passed.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::events::Event;
use crate::prefs::HookPrefs;

pub fn wants(h: &HookPrefs, e: &Event) -> bool {
    h.enabled && (h.events.is_empty() || h.events.iter().any(|k| k == e.kind.as_str()))
}

/// Starts matching hooks without waiting; each gets 30 seconds before it is stopped.
pub fn run(hooks: &[HookPrefs], e: &Event) {
    for h in hooks.iter().filter(|h| wants(h, e)) {
        let mut cmd = Command::new(&h.command);
        cmd.args(&h.args)
            .env("TOKENBAR_EVENT", e.kind.as_str())
            .env("TOKENBAR_PROVIDER", &e.provider)
            .env("TOKENBAR_TITLE", &e.title)
            .env("TOKENBAR_BODY", &e.body)
            .env(
                "TOKENBAR_REMAINING",
                e.remaining.map(|r| format!("{r:.1}")).unwrap_or_default(),
            )
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        match cmd.spawn() {
            Ok(mut child) => {
                std::thread::spawn(move || {
                    let deadline = Instant::now() + Duration::from_secs(30);
                    loop {
                        match child.try_wait() {
                            Ok(Some(_)) => break,
                            Ok(None) if Instant::now() < deadline => {
                                std::thread::sleep(Duration::from_millis(200))
                            }
                            _ => {
                                let _ = child.kill();
                                let _ = child.wait();
                                break;
                            }
                        }
                    }
                });
            }
            Err(err) => log::warn!("hook {} failed to start: {err}", h.command),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::EventKind;

    #[test]
    fn filters_by_event_kind() {
        let e = Event {
            kind: EventKind::Threshold,
            provider: "openai".into(),
            entry_id: "openai".into(),
            title: "t".into(),
            body: "b".into(),
            dedupe: "d".into(),
            ts: 0,
            remaining: Some(5.0),
        };
        let mut h = HookPrefs {
            enabled: true,
            events: vec![],
            command: "/bin/true".into(),
            args: vec![],
        };
        assert!(wants(&h, &e));
        h.events = vec!["reset".into()];
        assert!(!wants(&h, &e));
        h.events.push("threshold".into());
        assert!(wants(&h, &e));
        h.enabled = false;
        assert!(!wants(&h, &e));
    }
}
