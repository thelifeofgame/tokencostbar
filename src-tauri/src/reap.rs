//! Watch the ancestry of local agent workers using Reap's shared agent rules.
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use sysinfo::{ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System, UpdateKind};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Agent {
    name: String,
    host_names: Vec<String>,
    host_path_contains: Vec<String>,
    ignore_path_contains: Vec<String>,
    ignore_exe_prefixes: HashMap<String, Vec<String>>,
}

fn agents() -> &'static [Agent] {
    static AGENTS: OnceLock<Vec<Agent>> = OnceLock::new();
    #[derive(Deserialize)]
    struct Rules {
        agents: Vec<Agent>,
    }
    AGENTS.get_or_init(|| {
        serde_json::from_str::<Rules>(include_str!("../../third-party/reap/agents.json"))
            .expect("valid vendored Reap rules")
            .agents
    })
}

fn normalize(path: &str) -> String {
    let path = path.replace('\\', "/");
    if cfg!(windows) {
        path.to_ascii_lowercase()
    } else {
        path
    }
}

fn basename(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or_default();
    if cfg!(windows) {
        name.strip_suffix(".exe").unwrap_or(name)
    } else {
        name
    }
}

fn host(path: &str) -> Option<(usize, bool)> {
    let name = basename(path);
    // Protect desktop app processes even if their executable and CLI share a name.
    agents().iter().enumerate().find_map(|(i, agent)| {
        let desktop = agent
            .host_path_contains
            .iter()
            .any(|part| path.contains(&normalize(part)));
        if desktop || agent.host_names.iter().any(|host_name| host_name == name) {
            Some((i, !desktop))
        } else {
            None
        }
    })
}

fn ignored(path: &str, agent: usize) -> bool {
    let platform = if cfg!(target_os = "macos") {
        "darwin"
    } else {
        std::env::consts::OS
    };
    let rule = &agents()[agent];
    rule.ignore_path_contains
        .iter()
        .any(|part| path.contains(&normalize(part)))
        || rule
            .ignore_exe_prefixes
            .get(platform)
            .into_iter()
            .flatten()
            .any(|prefix| path.starts_with(&normalize(prefix)))
}

fn is_worker(path: &str) -> bool {
    if path
        .to_ascii_lowercase()
        .split('/')
        .any(|part| part.ends_with(".app"))
    {
        return false;
    }
    let name = basename(path);
    matches!(
        name,
        "node" | "nodejs" | "bun" | "deno" | "python" | "python3" | "ruby" | "java" | "dotnet"
    ) || name
        .strip_prefix("python3.")
        .is_some_and(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Identity {
    pid: u32,
    stamp: u64,
}

struct Process {
    parent: Option<u32>,
    start: u64,
    stamp: Option<u64>,
    owns: bool,
    exe: String,
    memory: u64,
}

#[derive(Clone)]
struct Observed {
    agent: usize,
    host: Identity,
    exe: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Leftover {
    id: String,
    pid: u32,
    name: String,
    agent: String,
    memory: u64,
}

#[derive(Default)]
struct Tracker {
    seen: HashMap<Identity, Observed>,
    leftovers: HashMap<Identity, u64>,
}

impl Tracker {
    fn update(&mut self, table: &HashMap<u32, Process>, self_pid: u32) {
        let old = std::mem::take(&mut self.seen);
        self.leftovers.clear();
        for (&pid, p) in table {
            if pid <= 1 || pid == self_pid || !p.owns || !is_worker(&p.exe) {
                continue;
            }
            let Some(stamp) = p.stamp else { continue };
            let id = Identity { pid, stamp };
            let mut child = p;
            let mut parent = p.parent;
            let mut visited = HashSet::from([pid]);
            let mut owner = None;
            let mut protected = false;
            while let Some(ppid) = parent.filter(|&ppid| ppid > 1 && visited.insert(ppid)) {
                let Some(up) = table.get(&ppid) else { break };
                // A younger parent on Windows means the parent PID was reused.
                if up.start > child.start || up.stamp.zip(child.stamp).is_some_and(|(a, b)| a > b) {
                    break;
                }
                if ppid == self_pid {
                    protected = true;
                    break;
                }
                if let Some((agent, cli)) = host(&up.exe) {
                    protected = true;
                    if let Some(stamp) = up
                        .stamp
                        .filter(|_| cli && up.owns && !ignored(&p.exe, agent))
                    {
                        // Keep the outer host so ending a nested agent cannot
                        // make its workers cleanable during the parent session.
                        owner = Some(Observed {
                            agent,
                            host: Identity { pid: ppid, stamp },
                            exe: p.exe.clone(),
                        });
                    } else {
                        owner = None;
                        break;
                    }
                }
                child = up;
                parent = up.parent;
            }
            if let Some(owner) = owner.filter(|_| !visited.contains(&self_pid)) {
                self.seen.insert(id, owner);
            } else if !protected {
                if let Some(owner) = old.get(&id).filter(|o| o.exe == p.exe) {
                    let host_gone = match table.get(&owner.host.pid) {
                        None => true,
                        Some(host) => host.stamp.is_some_and(|s| s != owner.host.stamp),
                    };
                    if host_gone {
                        self.leftovers.insert(id, p.memory);
                    }
                    self.seen.insert(id, owner.clone());
                }
            }
        }
    }

    fn rows(&self) -> Vec<Leftover> {
        let mut rows: Vec<_> = self
            .leftovers
            .iter()
            .map(|(&id, &memory)| {
                let observed = &self.seen[&id];
                Leftover {
                    id: key(id),
                    pid: id.pid,
                    name: basename(&observed.exe).into(),
                    agent: agents()[observed.agent].name.clone(),
                    memory,
                }
            })
            .collect();
        rows.sort_unstable_by(|a, b| b.memory.cmp(&a.memory).then(a.pid.cmp(&b.pid)));
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(exe: &str, parent: Option<u32>, owns: bool, stamp: u64) -> Process {
        Process {
            parent,
            start: stamp,
            stamp: Some(stamp),
            owns,
            exe: exe.into(),
            memory: 1024,
        }
    }

    #[test]
    fn only_an_observed_worker_with_a_closed_host_can_be_ended() {
        let mut tracker = Tracker::default();
        let mut table = HashMap::from([
            (10, process("/cli/codex", None, true, 100)),
            (11, process("/runtime/node", Some(10), true, 101)),
            (12, process("/runtime/node", None, true, 102)),
            (13, process("/runtime/node", Some(10), false, 103)),
            (
                14,
                process(
                    "/Applications/Browser.app/Contents/MacOS/node",
                    Some(10),
                    true,
                    104,
                ),
            ),
        ]);
        tracker.update(&table, 400);
        assert!(tracker.rows().is_empty());

        table.remove(&10);
        tracker.update(&table, 400);
        let rows = tracker.rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].pid, 11);

        // The same PID now belongs to a newly started worker.
        table.insert(11, process("/runtime/node", None, true, 105));
        tracker.update(&table, 400);
        assert!(tracker.rows().is_empty());
    }

    #[test]
    fn detached_worker_stays_protected_while_its_outer_session_is_running() {
        let mut tracker = Tracker::default();
        let mut table = HashMap::from([
            (10, process("/cli/claude", None, true, 100)),
            (11, process("/cli/claude", Some(10), true, 101)),
            (12, process("/runtime/node", Some(11), true, 102)),
        ]);
        tracker.update(&table, 400);
        table.remove(&11);
        tracker.update(&table, 400);
        assert!(tracker.rows().is_empty());
        table.remove(&10);
        tracker.update(&table, 400);
        assert_eq!(tracker.rows()[0].pid, 12);
    }
}

fn key(id: Identity) -> String {
    format!("{}:{}", id.pid, id.stamp)
}

#[derive(Default)]
pub struct Monitor {
    system: System,
    tracker: Tracker,
}

impl Monitor {
    pub fn refresh(&mut self) {
        self.system.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing()
                .with_exe(UpdateKind::Always)
                .with_user(UpdateKind::Always)
                .with_memory(),
        );
        let Ok(self_pid) = sysinfo::get_current_pid() else {
            return;
        };
        let uid = self.system.process(self_pid).and_then(|p| p.user_id());
        let tracked_hosts: HashSet<_> = self.tracker.seen.values().map(|p| p.host.pid).collect();
        let table = self
            .system
            .processes()
            .iter()
            .filter(|(_, process)| process.status() != ProcessStatus::Zombie)
            .map(|(pid, process)| {
                let id = pid.as_u32();
                let owns = uid.is_some() && process.user_id() == uid;
                let exe = process
                    .exe()
                    .map(|p| normalize(&p.to_string_lossy()))
                    .unwrap_or_default();
                let stamp = if owns
                    && (is_worker(&exe) || host(&exe).is_some() || tracked_hosts.contains(&id))
                {
                    native::stamp(id)
                } else {
                    None
                };
                (
                    id,
                    Process {
                        parent: process.parent().map(|p| p.as_u32()),
                        start: process.start_time(),
                        stamp,
                        owns,
                        exe,
                        memory: process.memory(),
                    },
                )
            })
            .collect();
        self.tracker.update(&table, self_pid.as_u32());
    }

    pub fn list(&mut self) -> Vec<Leftover> {
        self.refresh();
        self.tracker.rows()
    }

    pub fn end(&mut self, id: &str) -> Result<(), &'static str> {
        self.refresh();
        let target = self
            .tracker
            .leftovers
            .keys()
            .copied()
            .find(|&identity| key(identity) == id)
            .ok_or("changed")?;
        let host = self.tracker.seen[&target].host;
        if native::stamp(host.pid) == Some(host.stamp)
            || native::stamp(target.pid) != Some(target.stamp)
        {
            return Err("changed");
        }
        if !native::end(target, false) {
            return Err("failed");
        }
        #[cfg(unix)]
        {
            for _ in 0..20 {
                std::thread::sleep(std::time::Duration::from_millis(100));
                if native::stamp(target.pid) != Some(target.stamp) {
                    return Ok(());
                }
            }
            // Check ownership and identity again before escalating the signal.
            self.refresh();
            if self.tracker.leftovers.contains_key(&target)
                && native::stamp(host.pid) != Some(host.stamp)
                && !native::end(target, true)
            {
                return Err("failed");
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
mod native {
    use super::Identity;
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, GetProcessTimes, OpenProcess, TerminateProcess,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
    };

    struct Handle(HANDLE);
    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }

    fn open(pid: u32, access: u32) -> Option<Handle> {
        let handle = unsafe { OpenProcess(access, 0, pid) };
        (!handle.is_null()).then(|| Handle(handle))
    }

    fn birth(handle: &Handle) -> Option<u64> {
        let mut code = 0;
        if unsafe { GetExitCodeProcess(handle.0, &mut code) } == 0 || code != STILL_ACTIVE as u32 {
            return None;
        }
        let [mut creation, mut exit, mut kernel, mut user] = [FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        }; 4];
        let ok =
            unsafe { GetProcessTimes(handle.0, &mut creation, &mut exit, &mut kernel, &mut user) };
        (ok != 0)
            .then(|| (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime))
    }

    pub(super) fn stamp(pid: u32) -> Option<u64> {
        birth(&open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?)
    }

    pub(super) fn end(id: Identity, _force: bool) -> bool {
        open(
            id.pid,
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
        )
        .is_some_and(|handle| {
            birth(&handle) == Some(id.stamp) && unsafe { TerminateProcess(handle.0, 1) } != 0
        })
    }
}

#[cfg(unix)]
mod native {
    use super::Identity;

    #[cfg(target_os = "macos")]
    pub(super) fn stamp(pid: u32) -> Option<u64> {
        let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::uninit();
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as i32;
        let read = unsafe {
            libc::proc_pidinfo(
                pid as i32,
                libc::PROC_PIDTBSDINFO,
                0,
                info.as_mut_ptr().cast(),
                size,
            )
        };
        if read != size {
            return None;
        }
        let info = unsafe { info.assume_init() };
        (info.pbi_status != libc::SZOMB)
            .then_some(info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec)
    }

    #[cfg(target_os = "linux")]
    pub(super) fn stamp(pid: u32) -> Option<u64> {
        let row = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let mut fields = row.rsplit_once(')')?.1.split_whitespace();
        if matches!(fields.next()?, "Z" | "X" | "x") {
            return None;
        }
        fields.nth(18)?.parse().ok()
    }

    pub(super) fn end(id: Identity, force: bool) -> bool {
        let signal = if force { libc::SIGKILL } else { libc::SIGTERM };
        stamp(id.pid) == Some(id.stamp) && unsafe { libc::kill(id.pid as i32, signal) } == 0
    }
}
