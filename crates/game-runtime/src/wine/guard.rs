//! Runtime health monitors for Rosetta Wine sessions:
//! - Runaway process guard: terminates fork-bombing `explorer.exe` or excessive
//!   Wine process trees tied to a single `WINEPREFIX`.
//! - Deadlock thread capture: watches the Wine log for repeated
//!   `wait timed out in thread` lock hangs and captures `winedbg --command "bt all"`.
use crate::wine::{Config, Engine};
use std::{
    collections::VecDeque,
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// Maximum `explorer.exe` instances permitted inside a single Rosetta prefix
/// before the runaway process guard intervenes.
const MAX_EXPLORER_PROCESSES: usize = 4;

/// Maximum total processes tied to a single Rosetta `WINEPREFIX` before the
/// runaway process guard intervenes.
const MAX_PREFIX_PROCESSES: usize = 300;

/// Polling cadence for the runtime monitor thread.
const POLL_INTERVAL: Duration = Duration::from_secs(5);

/// Minimum and maximum window between repeated `wait timed out in thread`
/// lines to treat the game as deadlocked rather than transiently busy.
const DEADLOCK_MIN_WINDOW: Duration = Duration::from_secs(30);
const DEADLOCK_MAX_WINDOW: Duration = Duration::from_secs(180);

/// Minimum spacing between successive `winedbg` thread captures, and maximum
/// captures per session.
const CAPTURE_COOLDOWN: Duration = Duration::from_secs(60);
const MAX_DEADLOCK_CAPTURES: usize = 3;

/// Maximum time to wait for `winedbg --command "bt all"` before aborting it.
const WINEDBG_TIMEOUT: Duration = Duration::from_secs(15);

/// Running background monitor for an active Wine session; stops cleanly on drop.
pub(crate) struct Monitor {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Monitor {
    /// Starts the Rosetta health monitor (runaway process guard + deadlock
    /// capture) for `config`. Returns `None` for non-Rosetta engines.
    pub(crate) fn start(config: &Config) -> Option<Self> {
        if config.settings.engine != Engine::Rosetta {
            return None;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let config = config.clone();
        let handle = thread::Builder::new()
            .name("obelisk-wine-guard".to_owned())
            .spawn(move || monitor_loop(config, thread_stop))
            .ok()?;
        Some(Self {
            stop,
            handle: Some(handle),
        })
    }

    pub(crate) fn stop(mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn monitor_loop(config: Config, stop: Arc<AtomicBool>) {
    let mut log_offset: u64 = 0;
    let mut deadlock = DeadlockDetector::new();

    while !stop.load(Ordering::Acquire) {
        // Sleep in short slices so session teardown never waits 5s.
        for _ in 0..25 {
            if stop.load(Ordering::Acquire) {
                return;
            }
            thread::sleep(POLL_INTERVAL / 25);
        }

        if let Some(report) = check_runaway_processes(&config.prefix) {
            append_log_note(
                &config.log,
                &format!(
                    "obelisk: runaway Wine process guard terminated {} processes ({} explorer.exe) in prefix\n",
                    report.killed_total, report.explorer_count
                ),
            );
            return;
        }

        if deadlock.remaining() > 0 {
            let new_text = read_log_delta(&config.log, &mut log_offset);
            if !new_text.is_empty() && deadlock.observe(&new_text, Instant::now()) {
                capture_winedbg_threads(&config);
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct RunawayReport {
    pub killed_total: usize,
    pub explorer_count: usize,
}

#[derive(Debug, PartialEq, Eq)]
struct PrefixProcessSnapshot {
    pids: Vec<u32>,
    explorer_count: usize,
}

/// Scans current processes for runaway Rosetta Wine activity tied to `prefix`.
/// If thresholds are exceeded, kills all matching processes and returns a report.
pub(crate) fn check_runaway_processes(prefix: &Path) -> Option<RunawayReport> {
    let mut cmd = Command::new("/bin/ps");
    cmd.args(["-eEww", "-o", "pid=,command="]);
    let listing = crate::supervisor::quit::listing(cmd)?;
    let snapshot = parse_prefix_processes(&listing, prefix, std::process::id());
    if snapshot.explorer_count > MAX_EXPLORER_PROCESSES
        || snapshot.pids.len() > MAX_PREFIX_PROCESSES
    {
        crate::supervisor::quit::kill(&snapshot.pids);
        return Some(RunawayReport {
            killed_total: snapshot.pids.len(),
            explorer_count: snapshot.explorer_count,
        });
    }
    None
}

fn parse_prefix_processes(listing: &str, prefix: &Path, own_pid: u32) -> PrefixProcessSnapshot {
    let mut needles = vec![format!("WINEPREFIX={}", prefix.to_string_lossy())];
    if let Ok(real) = prefix.canonicalize() {
        let real_needle = format!("WINEPREFIX={}", real.to_string_lossy());
        if !needles.contains(&real_needle) {
            needles.push(real_needle);
        }
    }

    let mut pids = Vec::new();
    let mut explorer_count = 0usize;

    for line in listing.lines() {
        let trimmed = line.trim_start();
        let Some((pid_str, rest)) = trimmed.split_once(char::is_whitespace) else {
            continue;
        };
        let Ok(pid) = pid_str.parse::<u32>() else {
            continue;
        };
        if pid == own_pid {
            continue;
        }
        let matches_prefix = needles.iter().any(|needle| contains_env_token(rest, needle));
        if !matches_prefix {
            continue;
        }
        pids.push(pid);
        if is_explorer_command(rest) {
            explorer_count += 1;
        }
    }

    PrefixProcessSnapshot {
        pids,
        explorer_count,
    }
}

fn contains_env_token(haystack: &str, needle: &str) -> bool {
    let bytes = haystack.as_bytes();
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(needle) {
        let abs = start + pos;
        let left_ok = abs == 0 || bytes[abs - 1].is_ascii_whitespace();
        let end = abs + needle.len();
        let right_ok = end == bytes.len() || bytes[end].is_ascii_whitespace();
        if left_ok && right_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

fn is_explorer_command(rest: &str) -> bool {
    // Only inspect the command portion before the environment dump begins
    // (heuristically before the first `WINEPREFIX=` token).
    let cmd_part = rest.split("WINEPREFIX=").next().unwrap_or(rest);
    cmd_part.to_ascii_lowercase().contains("explorer.exe")
}

/// Stateful detector for repeated Wine lock timeout warnings (`wait timed out in thread`).
struct DeadlockDetector {
    recent_timeouts: VecDeque<Instant>,
    last_capture: Option<Instant>,
    captures: usize,
}

impl DeadlockDetector {
    fn new() -> Self {
        Self {
            recent_timeouts: VecDeque::new(),
            last_capture: None,
            captures: 0,
        }
    }

    fn remaining(&self) -> usize {
        MAX_DEADLOCK_CAPTURES.saturating_sub(self.captures)
    }

    fn observe(&mut self, text: &str, now: Instant) -> bool {
        if self.captures >= MAX_DEADLOCK_CAPTURES {
            return false;
        }
        if !text.contains("wait timed out in thread") {
            return false;
        }
        // Evict timestamps older than DEADLOCK_MAX_WINDOW.
        while let Some(&oldest) = self.recent_timeouts.front() {
            if now.saturating_duration_since(oldest) > DEADLOCK_MAX_WINDOW {
                self.recent_timeouts.pop_front();
            } else {
                break;
            }
        }
        let sustained = self.recent_timeouts.iter().any(|&ts| {
            let elapsed = now.saturating_duration_since(ts);
            elapsed >= DEADLOCK_MIN_WINDOW && elapsed <= DEADLOCK_MAX_WINDOW
        });
        self.recent_timeouts.push_back(now);

        if !sustained {
            return false;
        }
        if let Some(last) = self.last_capture
            && now.saturating_duration_since(last) < CAPTURE_COOLDOWN
        {
            return false;
        }
        self.last_capture = Some(now);
        self.captures += 1;
        true
    }
}

fn read_log_delta(path: &Path, offset: &mut u64) -> String {
    let Ok(mut file) = File::open(path) else {
        return String::new();
    };
    let Ok(meta) = file.metadata() else {
        return String::new();
    };
    let len = meta.len();
    if len < *offset {
        // Log was truncated or rotated.
        *offset = 0;
    }
    if len == *offset {
        return String::new();
    }
    if file.seek(SeekFrom::Start(*offset)).is_err() {
        return String::new();
    }
    let to_read = (len - *offset).min(512 * 1024) as usize;
    let mut buf = vec![0u8; to_read];
    let Ok(n) = file.read(&mut buf) else {
        return String::new();
    };
    *offset += n as u64;
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

fn capture_winedbg_threads(config: &Config) {
    let wine = config.runtime.join("bin/wine");
    let winedbg = config.runtime.join("lib/wine/x86_64-windows/winedbg.exe");
    if !wine.is_file() || !winedbg.is_file() {
        return;
    }
    let mut cmd = Command::new(&wine);
    cmd.args(["winedbg", "--command", "bt all"])
        .env_clear()
        .env("WINEPREFIX", &config.prefix)
        .env("WINEDEBUG", "-all")
        .env("WINEMSYNC", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let Ok(mut child) = cmd.spawn() else {
        return;
    };
    let stdout = child.stdout.take();
    let reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(out) = stdout {
            let _ = out.take(512 * 1024).read_to_end(&mut bytes);
        }
        bytes
    });
    let _ = crate::wine::wait(child, WINEDBG_TIMEOUT);
    let output = reader.join().unwrap_or_default();
    if output.is_empty() {
        return;
    }
    if let Some(dest) = thread_dump_path(&config.log) {
        let _ = fs::write(&dest, &output);
    }
}

fn thread_dump_path(log: &Path) -> Option<PathBuf> {
    let parent = log.parent()?;
    let stem = log.file_stem()?.to_string_lossy();
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let day = secs % 86_400;
    let hh = day / 3600;
    let mm = (day % 3600) / 60;
    let ss = day % 60;
    Some(parent.join(format!("{stem}-threads-{hh:02}{mm:02}{ss:02}.txt")))
}

fn append_log_note(log: &Path, line: &str) {
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(log) {
        let _ = file.write_all(line.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_prefix_processes_counts_matching_and_explorer_only() {
        let prefix = Path::new("/Users/test/Library/Application Support/Prefixes/My Game");
        let listing = "\
  100 /usr/bin/wine explorer.exe WINEPREFIX=/Users/test/Library/Application Support/Prefixes/My Game WINEDEBUG=-all
  101 /usr/bin/wine explorer.exe WINEPREFIX=/Users/test/Library/Application Support/Prefixes/My Game
  102 /usr/bin/wine game.exe WINEPREFIX=/Users/test/Library/Application Support/Prefixes/My Game2
  103 /usr/bin/wine game.exe WINEPREFIX=/Users/test/Library/Application Support/Prefixes/My Game
  999 /usr/bin/wine explorer.exe WINEPREFIX=/Users/test/Library/Application Support/Prefixes/My Game
";
        let snap = parse_prefix_processes(listing, prefix, 999);
        assert_eq!(snap.pids, vec![100, 101, 103]);
        assert_eq!(snap.explorer_count, 2);
    }

    #[test]
    fn deadlock_detector_requires_sustained_window_and_respects_budget() {
        let mut detector = DeadlockDetector::new();
        let t0 = Instant::now();

        // First timeout records timestamp, does not capture yet.
        assert!(!detector.observe("0124:err:ntdll:RtlpWaitForCriticalSection wait timed out in thread 0124", t0));
        // Too soon (< 30s): still no capture.
        assert!(!detector.observe("wait timed out in thread 0124", t0 + Duration::from_secs(10)));
        // Within 30..=180s: triggers capture #1.
        assert!(detector.observe("wait timed out in thread 0124", t0 + Duration::from_secs(35)));
        // Cooldown (< 60s since last capture): ignored.
        assert!(!detector.observe("wait timed out in thread 0124", t0 + Duration::from_secs(70)));
        // After cooldown: capture #2.
        assert!(detector.observe("wait timed out in thread 0124", t0 + Duration::from_secs(100)));
        // After cooldown: capture #3.
        assert!(detector.observe("wait timed out in thread 0124", t0 + Duration::from_secs(165)));
        // Budget exhausted (max 3): never triggers again.
        assert!(!detector.observe("wait timed out in thread 0124", t0 + Duration::from_secs(240)));
    }
}
