use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use gantry_adapters::{current_process_started_at_unix_ms, ProfileIdentity};
use gantry_app::{StoragePort, SINGLETON_LOCK_KEY};
use gantry_domain::UtcTimestamp;
use gantry_storage::{DatabaseConfig, SqliteStorage};
use rusqlite::params;
use serde_json::Value;
use tempfile::TempDir;

struct TimedBarrier {
    parties: usize,
    label: &'static str,
    state: Mutex<(usize, usize, bool)>,
    cv: Condvar,
}

impl TimedBarrier {
    fn new(parties: usize, label: &'static str) -> Self {
        Self {
            parties,
            label,
            state: Mutex::new((0, 0, false)),
            cv: Condvar::new(),
        }
    }

    fn wait(&self) {
        let timeout = Duration::from_secs(5);
        let deadline = Instant::now() + timeout;
        let mut g = match self.state.lock() {
            Ok(guard) => guard,
            Err(_) => panic!(
                "TimedBarrier '{}' observed poisoned mutex after prior timeout",
                self.label
            ),
        };
        if g.2 {
            let arrived = g.0;
            drop(g);
            panic!(
                "TimedBarrier '{}' aborted after peer timeout ({}/{} arrived)",
                self.label, arrived, self.parties
            );
        }
        let gen = g.1;
        g.0 += 1;
        if g.0 >= self.parties {
            g.0 = 0;
            g.1 = gen + 1;
            self.cv.notify_all();
            return;
        }
        while g.1 == gen {
            if g.2 {
                let arrived = g.0;
                drop(g);
                panic!(
                    "TimedBarrier '{}' aborted after peer timeout ({}/{} arrived)",
                    self.label, arrived, self.parties
                );
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                let arrived = g.0;
                g.2 = true;
                self.cv.notify_all();
                drop(g);
                panic!(
                    "TimedBarrier '{}' timed out after {:?} ({}/{} arrived)",
                    self.label, timeout, arrived, self.parties
                );
            }
            let (next_guard, res) = match self.cv.wait_timeout(g, remaining) {
                Ok(v) => v,
                Err(_) => panic!(
                    "TimedBarrier '{}' observed poisoned mutex while waiting",
                    self.label
                ),
            };
            g = next_guard;
            if g.2 {
                let arrived = g.0;
                drop(g);
                panic!(
                    "TimedBarrier '{}' aborted after peer timeout ({}/{} arrived)",
                    self.label, arrived, self.parties
                );
            }
            if res.timed_out() && g.1 == gen {
                let arrived = g.0;
                g.2 = true;
                self.cv.notify_all();
                drop(g);
                panic!(
                    "TimedBarrier '{}' timed out after {:?} ({}/{} arrived)",
                    self.label, timeout, arrived, self.parties
                );
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum KillReapOutcome {
    AlreadyTaken,
    AlreadyExited(Option<i32>),
    KilledAndReaped(Option<i32>),
    Failed {
        kill_err: Option<String>,
        wait_err: Option<String>,
        timed_out: bool,
    },
}

impl KillReapOutcome {
    fn is_exited(&self) -> bool {
        matches!(
            self,
            Self::AlreadyTaken | Self::AlreadyExited(_) | Self::KilledAndReaped(_)
        )
    }

    fn diagnostic(&self, label: &str) -> String {
        match self {
            Self::AlreadyTaken => format!("kill_reap[{label}]: child handle already consumed"),
            Self::AlreadyExited(code) => {
                format!("kill_reap[{label}]: already exited (code={code:?})")
            }
            Self::KilledAndReaped(code) => {
                format!("kill_reap[{label}]: killed and reaped (code={code:?})")
            }
            Self::Failed {
                kill_err,
                wait_err,
                timed_out,
            } => format!(
                "kill_reap[{label}] FAILED: kill_err={kill_err:?}, wait_err={wait_err:?}, timed_out={timed_out}"
            ),
        }
    }
}

fn reap_with_hooks<Target: ?Sized, TryWait, Kill>(
    target: &mut Target,
    mut try_wait: TryWait,
    mut kill: Kill,
    timeout: Duration,
) -> KillReapOutcome
where
    TryWait: FnMut(&mut Target) -> std::io::Result<Option<ExitStatus>>,
    Kill: FnMut(&mut Target) -> std::io::Result<()>,
{
    match try_wait(target) {
        Ok(Some(st)) => return KillReapOutcome::AlreadyExited(st.code()),
        Ok(None) => {}
        Err(err) => {
            let kill_err = kill(target).err().map(|e| e.to_string());
            return KillReapOutcome::Failed {
                kill_err,
                wait_err: Some(format!("initial try_wait failed: {err}")),
                timed_out: false,
            };
        }
    }

    let kill_err = kill(target).err().map(|e| e.to_string());
    let start = Instant::now();
    let mut last_wait_err: Option<String> = None;
    loop {
        match try_wait(target) {
            Ok(Some(st)) => return KillReapOutcome::KilledAndReaped(st.code()),
            Ok(None) => {
                if start.elapsed() >= timeout {
                    return KillReapOutcome::Failed {
                        kill_err,
                        wait_err: last_wait_err,
                        timed_out: true,
                    };
                }
                thread::sleep(Duration::from_millis(5));
            }
            Err(err) => {
                last_wait_err = Some(err.to_string());
                return KillReapOutcome::Failed {
                    kill_err,
                    wait_err: last_wait_err,
                    timed_out: false,
                };
            }
        }
    }
}

fn kill_and_reap_child_bounded(child: &mut Child, timeout: Duration) -> KillReapOutcome {
    reap_with_hooks(child, |c| c.try_wait(), |c| c.kill(), timeout)
}

struct ChildCleanupGuard {
    label: String,
    child: Option<Child>,
}

impl ChildCleanupGuard {
    fn new(child: Child, label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            child: Some(child),
        }
    }

    fn child_mut(&mut self) -> Option<&mut Child> {
        self.child.as_mut()
    }

    fn as_mut(&mut self) -> &mut Child {
        self.child
            .as_mut()
            .expect("child handle requested after already consumed")
    }

    fn kill_and_reap_bounded(&mut self, timeout: Duration, label: &str) -> KillReapOutcome {
        let Some(mut child) = self.child.take() else {
            return KillReapOutcome::AlreadyTaken;
        };
        let outcome = kill_and_reap_child_bounded(&mut child, timeout);
        if let KillReapOutcome::Failed { .. } = outcome {
            eprintln!(
                "[daemon_multiprocess_windows] {}",
                outcome.diagnostic(label)
            );
        }
        outcome
    }
}

impl Drop for ChildCleanupGuard {
    fn drop(&mut self) {
        if self.child.is_some() {
            let label = format!("drop:{}", self.label);
            let _ = self.kill_and_reap_bounded(Duration::from_secs(2), &label);
        }
    }
}

#[derive(Debug)]
enum BoundedJoinOutcome<T> {
    Completed(T),
    TimedOut { label: String, timeout: Duration },
    Disconnected { label: String },
}

impl<T: Default> BoundedJoinOutcome<T> {
    fn unwrap_or_default_with_note(self, context: &str) -> T {
        match self {
            Self::Completed(v) => v,
            Self::TimedOut { label, timeout } => {
                eprintln!(
                    "[daemon_multiprocess_windows] {context}: bounded join '{label}' timed out after {timeout:?}; detached worker"
                );
                T::default()
            }
            Self::Disconnected { label } => {
                eprintln!(
                    "[daemon_multiprocess_windows] {context}: bounded join '{label}' disconnected before completion"
                );
                T::default()
            }
        }
    }
}

struct BoundedThread<T> {
    label: String,
    done_rx: mpsc::Receiver<T>,
    handle: Option<thread::JoinHandle<()>>,
}

impl<T: Send + 'static> BoundedThread<T> {
    fn spawn<F>(label: impl Into<String>, f: F) -> Self
    where
        F: FnOnce() -> T + Send + 'static,
    {
        let label_str = label.into();
        let (done_tx, done_rx) = mpsc::channel();
        let handle = thread::spawn(move || {
            let out = f();
            let _ = done_tx.send(out);
        });
        Self {
            label: label_str,
            done_rx,
            handle: Some(handle),
        }
    }

    fn join_bounded(mut self, timeout: Duration) -> BoundedJoinOutcome<T> {
        match self.done_rx.recv_timeout(timeout) {
            Ok(val) => {
                if let Some(h) = self.handle.take() {
                    let _ = h.join();
                }
                BoundedJoinOutcome::Completed(val)
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // Deliberately detach `self.handle` instead of calling unbounded `JoinHandle::join()`.
                let _ = self.handle.take();
                BoundedJoinOutcome::TimedOut {
                    label: self.label,
                    timeout,
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                // Worker exited abnormally or panicked; do not block indefinitely.
                if let Some(h) = self.handle.take() {
                    let _ = h.join();
                }
                BoundedJoinOutcome::Disconnected { label: self.label }
            }
        }
    }
}

fn spawn_daemon_with_args(args: &[&str]) -> ChildCleanupGuard {
    let mut cmd = Command::new(daemon_exe());
    cmd.args(args).stdout(Stdio::piped()).stderr(Stdio::piped());

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }

    ChildCleanupGuard::new(
        cmd.spawn().expect("spawn gantry-daemon"),
        format!("gantry-daemon {:?}", args),
    )
}

fn drain_pipe_bounded(
    pipe: Option<impl Read + Send + 'static>,
    label: impl Into<String>,
) -> BoundedThread<String> {
    BoundedThread::spawn(label, move || {
        let mut s = String::new();
        if let Some(mut r) = pipe {
            let _ = r.read_to_string(&mut s);
        }
        s
    })
}

fn wait_child_with_timeout(
    guard: &mut ChildCleanupGuard,
    timeout: Duration,
    label: &str,
) -> (ExitStatus, String, String) {
    let child_ref = guard
        .child_mut()
        .unwrap_or_else(|| panic!("wait_child_with_timeout[{label}]: child already taken"));
    let stdout_pipe = child_ref.stdout.take();
    let stderr_pipe = child_ref.stderr.take();

    let out_thread = drain_pipe_bounded(stdout_pipe, format!("{label}:stdout"));
    let err_thread = drain_pipe_bounded(stderr_pipe, format!("{label}:stderr"));

    let start = Instant::now();
    let status = loop {
        let wait_res = guard
            .child_mut()
            .unwrap_or_else(|| panic!("wait_child_with_timeout[{label}]: child vanished"))
            .try_wait()
            .unwrap_or_else(|e| panic!("try_wait daemon '{label}' failed: {e}"));
        match wait_res {
            Some(st) => {
                let _ = guard.child.take();
                break st;
            }
            None => {
                if start.elapsed() >= timeout {
                    let reap = guard.kill_and_reap_bounded(Duration::from_secs(2), label);
                    let drain_wait = if reap.is_exited() {
                        Duration::from_secs(2)
                    } else {
                        Duration::from_millis(200)
                    };
                    let out = out_thread
                        .join_bounded(drain_wait)
                        .unwrap_or_default_with_note(label);
                    let err = err_thread
                        .join_bounded(drain_wait)
                        .unwrap_or_default_with_note(label);
                    panic!(
                        "daemon subprocess '{label}' timed out after {timeout:?}; {}; stdout={out:?}, stderr={err:?}",
                        reap.diagnostic(label)
                    );
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
    };

    let stdout = match out_thread.join_bounded(Duration::from_secs(2)) {
        BoundedJoinOutcome::Completed(s) => s,
        other => panic!("stdout drain failed after exit '{label}': {other:?}"),
    };
    let stderr = match err_thread.join_bounded(Duration::from_secs(2)) {
        BoundedJoinOutcome::Completed(s) => s,
        other => panic!("stderr drain failed after exit '{label}': {other:?}"),
    };
    (status, stdout, stderr)
}

#[derive(Debug)]
enum ReadyReadOutcome {
    Ready(Value),
    InvalidJson { line: String, err: String },
    Eof { non_ready_lines: Vec<String> },
}

#[derive(Debug)]
enum ReadyWaitError {
    MissingStdout {
        label: String,
    },
    Timeout {
        label: String,
        timeout: Duration,
        reap: KillReapOutcome,
        stderr: String,
    },
    InvalidJson {
        label: String,
        line: String,
        err: String,
    },
    EofBeforeReady {
        label: String,
        non_ready_lines: Vec<String>,
    },
    ReaderDisconnected {
        label: String,
        reap: KillReapOutcome,
        stderr: String,
    },
}

impl fmt::Display for ReadyWaitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingStdout { label } => {
                write!(f, "missing_stdout:{label}: daemon stdout already taken")
            }
            Self::Timeout {
                label,
                timeout,
                reap,
                stderr,
            } => write!(
                f,
                "ready_timeout:{label}: timed out after {timeout:?}; {}; stderr={stderr:?}",
                reap.diagnostic(label)
            ),
            Self::InvalidJson { label, line, err } => {
                write!(f, "invalid_json:{label}: line={line:?}, err={err}")
            }
            Self::EofBeforeReady {
                label,
                non_ready_lines,
            } => write!(f, "eof_before_ready:{label}: lines={non_ready_lines:?}"),
            Self::ReaderDisconnected {
                label,
                reap,
                stderr,
            } => write!(
                f,
                "reader_disconnected:{label}: {}; stderr={stderr:?}",
                reap.diagnostic(label)
            ),
        }
    }
}

struct ReadyReaderHandle {
    rx: mpsc::Receiver<ReadyReadOutcome>,
    thread: BoundedThread<()>,
}

fn spawn_ready_reader(
    stdout: impl Read + Send + 'static,
    label: impl Into<String>,
) -> ReadyReaderHandle {
    let (tx, rx) = mpsc::channel();
    let label_str = label.into();
    let thread = BoundedThread::spawn(format!("{label_str}:ready_reader"), move || {
        let reader = BufReader::new(stdout);
        let mut non_ready_lines = Vec::new();
        for line_res in reader.lines() {
            match line_res {
                Ok(line) => match serde_json::from_str::<Value>(&line) {
                    Ok(v) if v.get("event").and_then(|e| e.as_str()) == Some("daemon_ready") => {
                        let _ = tx.send(ReadyReadOutcome::Ready(v));
                        return;
                    }
                    Ok(_) => non_ready_lines.push(line),
                    Err(err) => {
                        let _ = tx.send(ReadyReadOutcome::InvalidJson {
                            line,
                            err: err.to_string(),
                        });
                        return;
                    }
                },
                Err(_) => break,
            }
        }
        let _ = tx.send(ReadyReadOutcome::Eof { non_ready_lines });
    });
    ReadyReaderHandle { rx, thread }
}

fn wait_ready_outcome_bounded(
    guard: &mut ChildCleanupGuard,
    reader: ReadyReaderHandle,
    timeout: Duration,
    label: &str,
) -> Result<Value, ReadyWaitError> {
    match reader.rx.recv_timeout(timeout) {
        Ok(ReadyReadOutcome::Ready(v)) => {
            let _ = reader.thread.join_bounded(Duration::from_secs(2));
            Ok(v)
        }
        Ok(ReadyReadOutcome::InvalidJson { line, err }) => {
            let _ = reader.thread.join_bounded(Duration::from_secs(2));
            Err(ReadyWaitError::InvalidJson {
                label: label.to_string(),
                line,
                err,
            })
        }
        Ok(ReadyReadOutcome::Eof { non_ready_lines }) => {
            let _ = reader.thread.join_bounded(Duration::from_secs(2));
            Err(ReadyWaitError::EofBeforeReady {
                label: label.to_string(),
                non_ready_lines,
            })
        }
        Err(mpsc::RecvTimeoutError::Timeout) => {
            let stderr_pipe = guard.child_mut().and_then(|c| c.stderr.take());
            let err_thread = drain_pipe_bounded(stderr_pipe, format!("{label}:timeout_stderr"));
            let reap = guard.kill_and_reap_bounded(Duration::from_secs(2), label);
            let drain_wait = if reap.is_exited() {
                Duration::from_secs(2)
            } else {
                Duration::from_millis(200)
            };
            let _ = reader.thread.join_bounded(drain_wait);
            let stderr = err_thread
                .join_bounded(drain_wait)
                .unwrap_or_default_with_note(label);
            Err(ReadyWaitError::Timeout {
                label: label.to_string(),
                timeout,
                reap,
                stderr,
            })
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            let stderr_pipe = guard.child_mut().and_then(|c| c.stderr.take());
            let err_thread =
                drain_pipe_bounded(stderr_pipe, format!("{label}:disconnected_stderr"));
            let reap = guard.kill_and_reap_bounded(Duration::from_secs(2), label);
            let drain_wait = if reap.is_exited() {
                Duration::from_secs(2)
            } else {
                Duration::from_millis(200)
            };
            let _ = reader.thread.join_bounded(drain_wait);
            let stderr = err_thread
                .join_bounded(drain_wait)
                .unwrap_or_default_with_note(label);
            Err(ReadyWaitError::ReaderDisconnected {
                label: label.to_string(),
                reap,
                stderr,
            })
        }
    }
}

fn try_wait_for_ready_json_bounded(
    guard: &mut ChildCleanupGuard,
    timeout: Duration,
    label: &str,
) -> Result<Value, ReadyWaitError> {
    let Some(stdout) = guard.child_mut().and_then(|c| c.stdout.take()) else {
        return Err(ReadyWaitError::MissingStdout {
            label: label.to_string(),
        });
    };
    let reader = spawn_ready_reader(stdout, label);
    wait_ready_outcome_bounded(guard, reader, timeout, label)
}

fn assert_boot_stderr_allowlist(
    stderr_text: &str,
    expected_event: &str,
    expected_stage: &str,
    expected_state: &str,
    expected_category: &str,
    expected_code: &str,
    forbidden_substrings: &[&str],
) {
    let trimmed = stderr_text.trim();
    assert!(!trimmed.is_empty(), "expected non-empty stderr JSON");
    assert_eq!(
        trimmed.lines().count(),
        1,
        "expected single-line JSON on stderr, got: {trimmed}"
    );
    let val: Value = serde_json::from_str(trimmed).expect("stderr must parse as valid JSON");
    let obj = val.as_object().expect("stderr JSON must be an object");

    let allowed_keys: BTreeSet<&'static str> = [
        "event",
        "stage",
        "state",
        "error_category",
        "error_code",
        "summary",
        "cleanup_error_count",
        "cleanup_error_categories",
    ]
    .into_iter()
    .collect();
    let actual_keys: BTreeSet<&str> = obj.keys().map(|k| k.as_str()).collect();
    assert_eq!(actual_keys, allowed_keys, "unexpected JSON keys: {trimmed}");

    assert_eq!(obj["event"].as_str(), Some(expected_event), "{trimmed}");
    assert_eq!(obj["stage"].as_str(), Some(expected_stage), "{trimmed}");
    assert_eq!(obj["state"].as_str(), Some(expected_state), "{trimmed}");
    assert_eq!(
        obj["error_category"].as_str(),
        Some(expected_category),
        "{trimmed}"
    );
    assert_eq!(obj["error_code"].as_str(), Some(expected_code), "{trimmed}");
    assert!(obj["summary"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(obj["cleanup_error_count"].as_u64().is_some());
    assert!(obj["cleanup_error_categories"].as_array().is_some());

    for forbidden in forbidden_substrings {
        assert!(
            !trimmed.contains(forbidden),
            "forbidden sensitive substring '{forbidden}' leaked in stderr JSON: {trimmed}"
        );
    }
}

fn daemon_exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_gantry-daemon"))
}

fn spawn_daemon(db_path: &std::path::Path) -> ChildCleanupGuard {
    let db_str = db_path.to_string_lossy().to_string();
    spawn_daemon_with_args(&["--db", &db_str])
}

fn format_ready_wait_failure(
    guard: &mut ChildCleanupGuard,
    label: &str,
    err: ReadyWaitError,
) -> String {
    if guard.child_mut().is_none() {
        // Child was already killed/reaped (e.g. ReaderDisconnected or Timeout) — do NOT take again!
        return format!(
            "daemon failed before emitting daemon_ready ({label}): reason={err}, child_already_consumed=true"
        );
    }

    let stderr_pipe = guard.child_mut().and_then(|c| c.stderr.take());
    let err_thread = drain_pipe_bounded(stderr_pipe, format!("{label}:post_err_stderr"));
    let reap = match guard.child_mut().map(|c| c.try_wait()) {
        Some(Ok(Some(st))) => {
            let _ = guard.child.take();
            KillReapOutcome::AlreadyExited(st.code())
        }
        Some(Ok(None)) => guard.kill_and_reap_bounded(Duration::from_secs(2), label),
        Some(Err(wait_err)) => KillReapOutcome::Failed {
            kill_err: None,
            wait_err: Some(wait_err.to_string()),
            timed_out: false,
        },
        None => KillReapOutcome::AlreadyTaken,
    };
    let drain_wait = if reap.is_exited() {
        Duration::from_secs(2)
    } else {
        Duration::from_millis(200)
    };
    let err_buf = err_thread
        .join_bounded(drain_wait)
        .unwrap_or_default_with_note(label);
    format!(
        "daemon failed before emitting daemon_ready ({label}): reason={err}, {}, stderr={err_buf:?}",
        reap.diagnostic(label)
    )
}

fn wait_for_ready_json(guard: &mut ChildCleanupGuard, timeout: Duration, label: &str) -> Value {
    match try_wait_for_ready_json_bounded(guard, timeout, label) {
        Ok(v) => v,
        Err(err) => panic!("{}", format_ready_wait_failure(guard, label, err)),
    }
}

#[cfg(target_os = "windows")]
fn send_ctrl_break(pid: u32) {
    use windows_sys::Win32::System::Console::{GenerateConsoleCtrlEvent, CTRL_BREAK_EVENT};
    let ok = unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid) };
    assert_ne!(
        ok,
        0,
        "GenerateConsoleCtrlEvent failed: {}",
        std::io::Error::last_os_error()
    );
}

#[cfg(target_os = "windows")]
#[test]
fn group_h_multiprocess_windows_singleton_kill_takeover_and_ctrl_break() {
    let tmp = TempDir::new().expect("tempdir");

    // H01 & H02: 4 concurrent spawns on identical --db -> 1 winner, 3 exit before SQLite open
    {
        let db = tmp.path().join("h01").join("runtime.db");
        let barrier = Arc::new(TimedBarrier::new(4, "group_h_h01_h02_concurrent_spawn"));
        let mut handles = Vec::new();
        for idx in 0..4 {
            let db_c = db.clone();
            let bar_c = Arc::clone(&barrier);
            handles.push(thread::spawn(move || {
                bar_c.wait();
                let mut child = spawn_daemon(&db_c);
                let ready_res = try_wait_for_ready_json_bounded(
                    &mut child,
                    Duration::from_secs(10),
                    &format!("h01_contender_{idx}"),
                );
                match ready_res {
                    Ok(v) => return (true, Some(child), v),
                    Err(err) => {
                        if child.child_mut().is_none() {
                            panic!(
                                "h01_contender_{idx} failed unexpectedly: {}",
                                format_ready_wait_failure(
                                    &mut child,
                                    &format!("h01_contender_{idx}"),
                                    err
                                )
                            );
                        }
                    }
                }
                let (status, _, _) =
                    wait_child_with_timeout(&mut child, Duration::from_secs(10), "h01_loser");
                assert!(!status.success(), "loser process must exit non-zero");
                (false, None, Value::Null)
            }));
        }

        let mut winners = Vec::new();
        for h in handles {
            let (won, child_opt, marker) = h.join().unwrap();
            if won {
                winners.push((child_opt.unwrap(), marker));
            }
        }
        assert_eq!(winners.len(), 1, "expected exactly 1 daemon winner");
        let (mut winner, ready) = winners.pop().unwrap();
        assert_eq!(ready["fencing_token"], 1);

        // H07: While winner runs, lockfile delete is blocked by kernel (`FILE_SHARE_DELETE` absent)
        let id = ProfileIdentity::resolve(Some(db.clone()), None).unwrap();
        assert!(fs::remove_file(&id.lock_file_path).is_err());

        // H03: Kill winner & restart immediately BEFORE 30s TTL expiry -> token MUST increment to 2
        winner.as_mut().kill().expect("kill winner");
        let _ = wait_child_with_timeout(&mut winner, Duration::from_secs(10), "h03_killed_winner");

        let mut restarted = spawn_daemon(&db);
        let ready2 = wait_for_ready_json(&mut restarted, Duration::from_secs(10), "h03_restarted");
        assert_eq!(ready2["fencing_token"], 2);

        // H08: Graceful shutdown via CTRL_BREAK_EVENT -> exit 0 -> empty stderr -> clean restart gives token 3
        send_ctrl_break(restarted.as_mut().id());
        let (status, _, restarted_stderr) = wait_child_with_timeout(
            &mut restarted,
            Duration::from_secs(10),
            "h08_ctrl_break_restarted",
        );
        assert!(
            status.success(),
            "ctrl-break shutdown exited with {status:?}, stderr={restarted_stderr}"
        );
        assert!(
            restarted_stderr.trim().is_empty(),
            "clean CTRL_BREAK shutdown must emit empty stderr, got: {restarted_stderr}"
        );

        let st = SqliteStorage::open_and_migrate(DatabaseConfig::for_path(db.clone())).unwrap();
        let row = st
            .get_execution_lock_info(SINGLETON_LOCK_KEY)
            .unwrap()
            .expect("singleton row preserved");
        assert!(row.owner_id.starts_with("released:"));
        assert_eq!(row.fencing_token, 2);

        let mut third = spawn_daemon(&db);
        let ready3 = wait_for_ready_json(&mut third, Duration::from_secs(10), "h08_third");
        assert_eq!(ready3["fencing_token"], 3);
        send_ctrl_break(third.as_mut().id());
        let (third_status, _, third_stderr) =
            wait_child_with_timeout(&mut third, Duration::from_secs(10), "h08_ctrl_break_third");
        assert!(third_status.success());
        assert!(third_stderr.trim().is_empty());
    }

    // H04: Takeover MUST be rejected when DB owner PID is alive (even if DB row is expired)
    {
        let db = tmp.path().join("h04").join("runtime.db");
        let st = SqliteStorage::open_and_migrate(DatabaseConfig::for_path(db.clone())).unwrap();
        let my_pid = std::process::id();
        let my_ts = current_process_started_at_unix_ms().unwrap();
        let expired = "2000-01-01T00:00:00Z";
        {
            let conn = st.open_connection().unwrap();
            conn.execute(
                "INSERT INTO execution_locks (resource_key, project_id, owner_id, fencing_token, heartbeat_at, expires_at, acquired_at)
                 VALUES (?1, NULL, ?2, 5, ?3, ?3, ?3)",
                params![
                    SINGLETON_LOCK_KEY,
                    format!("daemon:live_other:pid:{my_pid}:ts:{my_ts}"),
                    expired
                ],
            )
            .unwrap();
        }
        let mut child_guard = spawn_daemon(&db);
        let (status, stdout, stderr) =
            wait_child_with_timeout(&mut child_guard, Duration::from_secs(10), "h04_owner_alive");
        assert_eq!(
            status.code(),
            Some(4),
            "takeover against live PID must fail closed with Conflict exit code 4"
        );
        assert!(stdout.trim().is_empty(), "unexpected stdout: {stdout}");
        assert!(stderr.contains("SINGLETON_OWNER_ALIVE"), "stderr: {stderr}");
        assert_boot_stderr_allowlist(
            &stderr,
            "daemon_boot_aborted",
            "session_boot",
            "FailedClosed",
            "conflict",
            "SINGLETON_OWNER_ALIVE",
            &[
                "runtime.db",
                "live_other",
                &format!("pid:{my_pid}"),
                &tmp.path().to_string_lossy(),
                "SELECT",
            ],
        );
    }

    // H05: Takeover rejected when DB owner is uncertain / malformed
    {
        let db = tmp.path().join("h05").join("runtime.db");
        let st = SqliteStorage::open_and_migrate(DatabaseConfig::for_path(db.clone())).unwrap();
        let now_s = UtcTimestamp::now().to_rfc3339_utc();
        {
            let conn = st.open_connection().unwrap();
            conn.execute(
                "INSERT INTO execution_locks (resource_key, project_id, owner_id, fencing_token, heartbeat_at, expires_at, acquired_at)
                 VALUES (?1, NULL, 'daemon:sys:pid:4:ts:0', 1, ?2, ?2, ?2)",
                params![SINGLETON_LOCK_KEY, now_s],
            )
            .unwrap();
        }
        let mut child = spawn_daemon(&db);
        let (status, _, _) =
            wait_child_with_timeout(&mut child, Duration::from_secs(10), "h05_uncertain_owner");
        assert!(!status.success(), "uncertain PID takeover must fail closed");
    }

    // H06: Two isolated --db profiles coexist simultaneously
    {
        let db1 = tmp.path().join("h06_a").join("runtime.db");
        let db2 = tmp.path().join("h06_b").join("runtime.db");
        let mut d1 = spawn_daemon(&db1);
        let mut d2 = spawn_daemon(&db2);
        let r1 = wait_for_ready_json(&mut d1, Duration::from_secs(10), "h06_d1_ready");
        let r2 = wait_for_ready_json(&mut d2, Duration::from_secs(10), "h06_d2_ready");
        assert_ne!(r1["profile_hash"], r2["profile_hash"]);
        assert_eq!(r1["fencing_token"], 1);
        assert_eq!(r2["fencing_token"], 1);
        send_ctrl_break(d1.as_mut().id());
        send_ctrl_break(d2.as_mut().id());
        let (s1, _, e1) = wait_child_with_timeout(&mut d1, Duration::from_secs(10), "h06_d1_stop");
        let (s2, _, e2) = wait_child_with_timeout(&mut d2, Duration::from_secs(10), "h06_d2_stop");
        assert!(s1.success(), "h06 d1 failed: {s1:?}, stderr={e1}");
        assert!(s2.success(), "h06 d2 failed: {s2:?}, stderr={e2}");
    }
}

#[cfg(target_os = "windows")]
#[test]
fn reaud04_e2e_case_a_singleton_owner_alive_and_live_conflict() {
    let tmp = TempDir::new().expect("tempdir");

    // Case A1: Live daemon owns OS + DB singleton -> second daemon aborts with SINGLETON_ALREADY_HELD (exit 4) + safe allowlist JSON.
    {
        let db = tmp.path().join("case_a1").join("runtime.db");
        let db_str = db.to_string_lossy().to_string();
        let mut first = spawn_daemon(&db);
        let ready = wait_for_ready_json(&mut first, Duration::from_secs(10), "case_a1_first");
        assert_eq!(ready["fencing_token"], 1);
        let first_id = ready["instance_id"].as_str().unwrap_or("").to_string();

        let mut second = spawn_daemon_with_args(&["--db", &db_str]);
        let (status, stdout, stderr) =
            wait_child_with_timeout(&mut second, Duration::from_secs(10), "case_a1_second");
        assert_eq!(status.code(), Some(4));
        assert!(stdout.trim().is_empty(), "unexpected stdout: {stdout}");
        assert_boot_stderr_allowlist(
            &stderr,
            "daemon_boot_aborted",
            "session_boot",
            "Stopped",
            "conflict",
            "SINGLETON_ALREADY_HELD",
            &[
                "runtime.db",
                &db_str,
                &first_id,
                "SELECT",
                &tmp.path().to_string_lossy(),
            ],
        );

        send_ctrl_break(first.as_mut().id());
        let (first_status, _, first_stderr) =
            wait_child_with_timeout(&mut first, Duration::from_secs(10), "case_a1_first_stop");
        assert_eq!(first_status.code(), Some(0));
        assert!(first_stderr.trim().is_empty());
    }

    // Case A2: Alive PID owner in SQLite singleton row -> daemon aborts with SINGLETON_OWNER_ALIVE (exit 4) + safe allowlist JSON.
    {
        let db = tmp.path().join("case_a2").join("runtime.db");
        let db_str = db.to_string_lossy().to_string();
        let st = SqliteStorage::open_and_migrate(DatabaseConfig::for_path(db.clone())).unwrap();
        let my_pid = std::process::id();
        let my_ts = current_process_started_at_unix_ms().unwrap();
        let now_s = UtcTimestamp::now().to_rfc3339_utc();
        {
            let conn = st.open_connection().unwrap();
            conn.execute(
                "INSERT INTO execution_locks (resource_key, project_id, owner_id, fencing_token, heartbeat_at, expires_at, acquired_at)
                 VALUES (?1, NULL, ?2, 7, ?3, ?3, ?3)",
                params![
                    SINGLETON_LOCK_KEY,
                    format!("daemon:secret_ins:pid:{my_pid}:ts:{my_ts}"),
                    now_s
                ],
            )
            .unwrap();
        }
        let mut child = spawn_daemon_with_args(&["--db", &db_str]);
        let (status, stdout, stderr) =
            wait_child_with_timeout(&mut child, Duration::from_secs(10), "case_a2_owner_alive");
        assert_eq!(status.code(), Some(4));
        assert!(stdout.trim().is_empty(), "unexpected stdout: {stdout}");
        assert_boot_stderr_allowlist(
            &stderr,
            "daemon_boot_aborted",
            "session_boot",
            "FailedClosed",
            "conflict",
            "SINGLETON_OWNER_ALIVE",
            &[
                "runtime.db",
                &db_str,
                "secret_ins",
                &format!("pid:{my_pid}"),
                "SELECT",
            ],
        );
    }
}

#[cfg(target_os = "windows")]
#[test]
fn reaud04_e2e_case_b_non_singleton_lock_unexpired() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("case_b").join("runtime.db");
    let db_str = db.to_string_lossy().to_string();
    let st = SqliteStorage::open_and_migrate(DatabaseConfig::for_path(db.clone())).unwrap();

    let now = UtcTimestamp::now();
    let future_exp = "2099-01-01T00:00:00Z";
    {
        let conn = st.open_connection().unwrap();
        conn.execute(
            "INSERT INTO execution_locks (resource_key, project_id, owner_id, fencing_token, heartbeat_at, expires_at, acquired_at)
             VALUES ('run:e2e_secret_unexpired', NULL, 'worker:secret_alice:corr99', 1, ?1, ?2, ?1)",
            params![now.to_rfc3339_utc(), future_exp],
        )
        .unwrap();
    }

    let mut child = spawn_daemon_with_args(&["--db", &db_str]);
    let (status, stdout, stderr) =
        wait_child_with_timeout(&mut child, Duration::from_secs(10), "case_b_unexpired");
    assert_eq!(status.code(), Some(4));
    assert!(stdout.trim().is_empty(), "unexpected stdout: {stdout}");
    assert_boot_stderr_allowlist(
        &stderr,
        "daemon_boot_aborted",
        "session_boot",
        "FailedClosed",
        "conflict",
        "NON_SINGLETON_LOCK_UNEXPIRED",
        &[
            "runtime.db",
            &db_str,
            "e2e_secret_unexpired",
            "secret_alice",
            "SELECT",
        ],
    );
}

#[cfg(target_os = "windows")]
#[test]
fn reaud04_e2e_case_c_invalid_profile() {
    let mut child = spawn_daemon_with_args(&["--profile", "BAD!!"]);
    let (status, stdout, stderr) = wait_child_with_timeout(
        &mut child,
        Duration::from_secs(10),
        "case_c_invalid_profile",
    );
    assert_eq!(status.code(), Some(1));
    assert!(stdout.trim().is_empty(), "unexpected stdout: {stdout}");
    assert_boot_stderr_allowlist(
        &stderr,
        "daemon_failed_closed",
        "profile_resolve",
        "FailedClosed",
        "configuration",
        "CONFIGURATION_ERROR",
        &["BAD!!", ".db", "C:\\", "SELECT"],
    );
}

#[cfg(target_os = "windows")]
#[test]
fn reaud04_e2e_case_d_ctrl_break_clean_shutdown() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("case_d").join("runtime.db");
    let mut child = spawn_daemon(&db);
    let ready = wait_for_ready_json(&mut child, Duration::from_secs(10), "case_d_ready");
    assert_eq!(ready["event"], "daemon_ready");
    assert!(ready["instance_id"].as_str().is_some_and(|s| !s.is_empty()));
    assert_eq!(ready["fencing_token"], 1);
    assert!(ready["profile_hash"]
        .as_str()
        .is_some_and(|s| !s.is_empty()));

    send_ctrl_break(child.as_mut().id());
    let (status, _, stderr) =
        wait_child_with_timeout(&mut child, Duration::from_secs(10), "case_d_ctrl_break");
    assert_eq!(status.code(), Some(0));
    assert!(
        stderr.trim().is_empty(),
        "clean CTRL_BREAK shutdown must produce empty stderr, got: {stderr}"
    );

    let st = SqliteStorage::open_and_migrate(DatabaseConfig::for_path(db)).unwrap();
    let row = st
        .get_execution_lock_info(SINGLETON_LOCK_KEY)
        .unwrap()
        .expect("singleton lock row preserved after clean release");
    assert!(row.owner_id.starts_with("released:"));
    assert_eq!(row.fencing_token, 1);
}

#[test]
fn reaud22_03_reader_disconnected_preserves_error_without_double_take_panic() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("reaud22_03_disc").join("runtime.db");
    let mut guard = spawn_daemon(&db);

    // Build a ReadyReaderHandle whose sender drops immediately without sending -> RecvTimeoutError::Disconnected.
    let (_tx, rx) = mpsc::channel::<ReadyReadOutcome>();
    drop(_tx);
    let done_thread = BoundedThread::spawn("reaud22_03_disc_reader", || ());
    let err = wait_ready_outcome_bounded(
        &mut guard,
        ReadyReaderHandle {
            rx,
            thread: done_thread,
        },
        Duration::from_secs(2),
        "reaud22_03_disc_case",
    )
    .expect_err("disconnected reader must return ReaderDisconnected");

    assert!(guard.child_mut().is_none(), "child must already be reaped");
    assert!(matches!(
        err,
        ReadyWaitError::ReaderDisconnected { ref reap, .. } if reap.is_exited()
    ));

    // Must NOT panic with "child already taken" and MUST preserve the original reader_disconnected error.
    let msg = format_ready_wait_failure(&mut guard, "reaud22_03_disc_case", err);
    assert!(
        msg.contains("reader_disconnected:reaud22_03_disc_case"),
        "{msg}"
    );
    assert!(msg.contains("child_already_consumed=true"), "{msg}");
}

#[test]
fn reaud22_03_kill_and_reap_live_and_already_exited_children() {
    // 1. Live child -> KilledAndReaped, followed by AlreadyTaken on second reap.
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("reaud22_03_live").join("runtime.db");
    let mut live_guard = spawn_daemon(&db);
    let _ready = wait_for_ready_json(&mut live_guard, Duration::from_secs(10), "reaud22_03_live");
    let live_reap = live_guard.kill_and_reap_bounded(Duration::from_secs(2), "reaud22_03_live");
    assert!(
        matches!(live_reap, KillReapOutcome::KilledAndReaped(_)),
        "{live_reap:?}"
    );
    let second_reap = live_guard.kill_and_reap_bounded(Duration::from_secs(2), "reaud22_03_live_2");
    assert_eq!(second_reap, KillReapOutcome::AlreadyTaken);

    // 2. Already-exited child (--profile BAD!! exits with 1) -> AlreadyExited(Some(1)).
    let mut exited_guard = spawn_daemon_with_args(&["--profile", "BAD!!"]);
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        if let Some(Ok(Some(_))) = exited_guard.child_mut().map(|c| c.try_wait()) {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let exited_reap =
        exited_guard.kill_and_reap_bounded(Duration::from_secs(2), "reaud22_03_exited");
    assert_eq!(exited_reap, KillReapOutcome::AlreadyExited(Some(1)));
}

#[test]
fn reaud22_03_kill_reap_failure_and_timeout_diagnostics() {
    let io_err = std::io::Error::other;

    // 1. kill() fails AND subsequent reap times out -> Failed with kill_err + timed_out=true.
    let mut dummy = ();
    let out_kill_fail = reap_with_hooks(
        &mut dummy,
        |_| Ok(None),
        |_| Err(io_err("access denied")),
        Duration::from_millis(25),
    );
    match &out_kill_fail {
        KillReapOutcome::Failed {
            kill_err,
            wait_err,
            timed_out,
        } => {
            assert!(kill_err
                .as_deref()
                .is_some_and(|s| s.contains("access denied")));
            assert!(wait_err.is_none());
            assert!(*timed_out);
        }
        other => panic!("expected Failed, got {other:?}"),
    }
    assert!(out_kill_fail
        .diagnostic("case_kill_fail")
        .contains("FAILED"));

    // 2. try_wait() fails -> Failed with wait_err.
    let out_wait_fail = reap_with_hooks(
        &mut dummy,
        |_| Err(io_err("handle invalid")),
        |_| Ok(()),
        Duration::from_millis(50),
    );
    match &out_wait_fail {
        KillReapOutcome::Failed {
            kill_err,
            wait_err,
            timed_out,
        } => {
            assert!(kill_err.is_none());
            assert!(wait_err
                .as_deref()
                .is_some_and(|s| s.contains("handle invalid")));
            assert!(!*timed_out);
        }
        other => panic!("expected Failed, got {other:?}"),
    }
    assert!(out_wait_fail
        .diagnostic("case_wait_fail")
        .contains("handle invalid"));
}

#[test]
fn reaud22_03_bounded_reader_timeout_avoids_unbounded_join() {
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let blocked_thread = BoundedThread::spawn("reaud22_03_blocked_reader", move || {
        let _ = release_rx.recv();
        "unblocked".to_string()
    });

    let start = Instant::now();
    let outcome = blocked_thread.join_bounded(Duration::from_millis(40));
    let elapsed = start.elapsed();

    assert!(
        matches!(outcome, BoundedJoinOutcome::TimedOut { ref label, .. } if label == "reaud22_03_blocked_reader"),
        "expected TimedOut, got {outcome:?}"
    );
    assert!(
        elapsed < Duration::from_secs(1),
        "join_bounded must return promptly without blocking; elapsed={elapsed:?}"
    );

    // Cleanly release the detached background worker so no thread remains parked.
    let _ = release_tx.send(());
}
