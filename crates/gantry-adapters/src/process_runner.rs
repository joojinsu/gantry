use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use gantry_app::{
    AppError, AppResult, ProcessExecutorPort, ProcessOutputCallback, ProcessRunOutcome,
    ProcessRunSpec,
};
use gantry_domain::{ProcessExecutionStatus, UtcTimestamp};

const MAX_STREAM_CAPTURE_BYTES: usize = 256 * 1024;
const PROCESS_POLL_SLICE: Duration = Duration::from_millis(25);

/// Redacts common credential patterns and high-risk secret tokens from process output.
pub fn redact_secrets(input: &str) -> String {
    let mut lines = Vec::new();
    for line in input.lines() {
        let mut out = line.to_string();
        for key in [
            "token=",
            "api_key=",
            "apikey=",
            "password=",
            "passwd=",
            "secret=",
            "authorization:",
            "bearer ",
        ] {
            let lower = out.to_ascii_lowercase();
            if let Some(pos) = lower.find(key) {
                let prefix_end = pos + key.len();
                let prefix = &out[..prefix_end];
                out = format!("{prefix}<redacted>");
            }
        }
        for prefix in ["sk-", "ghp_", "github_pat_", "AKIA", "AIza"] {
            if out.contains(prefix) {
                let mut rebuilt = String::with_capacity(out.len());
                for tok in out.split_whitespace() {
                    if !rebuilt.is_empty() {
                        rebuilt.push(' ');
                    }
                    if tok.starts_with(prefix) && tok.len() >= 10 {
                        rebuilt.push_str("<redacted>");
                    } else {
                        rebuilt.push_str(tok);
                    }
                }
                out = rebuilt;
            }
        }
        // Redact 64-hex session tokens if present as standalone tokens.
        if out
            .split_whitespace()
            .any(|t| t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            let mut rebuilt = String::with_capacity(out.len());
            for tok in out.split_whitespace() {
                if !rebuilt.is_empty() {
                    rebuilt.push(' ');
                }
                if tok.len() == 64 && tok.bytes().all(|b| b.is_ascii_hexdigit()) {
                    rebuilt.push_str("<redacted_hex>");
                } else {
                    rebuilt.push_str(tok);
                }
            }
            out = rebuilt;
        }
        lines.push(out);
    }
    let mut joined = lines.join("\n");
    if input.ends_with('\n') {
        joined.push('\n');
    }
    joined
}

#[cfg(windows)]
mod win_job {
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    pub struct ChildJobGuard {
        handle: HANDLE,
    }

    // Win32 Job HANDLE can be closed/terminated across threads cleanly.
    unsafe impl Send for ChildJobGuard {}
    unsafe impl Sync for ChildJobGuard {}

    impl ChildJobGuard {
        pub fn attach(child: &Child) -> Option<Self> {
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job.is_null() {
                    return None;
                }
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let ok = SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    (&raw const info) as *const c_void,
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if ok == 0 {
                    CloseHandle(job);
                    return None;
                }
                let proc_handle = child.as_raw_handle() as HANDLE;
                if AssignProcessToJobObject(job, proc_handle) == 0 {
                    CloseHandle(job);
                    return None;
                }
                Some(Self { handle: job })
            }
        }

        pub fn terminate_tree(&self) {
            unsafe {
                let _ = TerminateJobObject(self.handle, 1);
            }
        }
    }

    impl Drop for ChildJobGuard {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                unsafe {
                    CloseHandle(self.handle);
                }
                self.handle = std::ptr::null_mut();
            }
        }
    }
}

#[cfg(not(windows))]
mod win_job {
    use std::process::Child;

    pub struct ChildJobGuard;

    impl ChildJobGuard {
        pub fn attach(_child: &Child) -> Option<Self> {
            None
        }

        pub fn terminate_tree(&self) {}
    }
}

/// Supervised local child-process executor for configured Agent CLIs and project Test runners.
#[derive(Debug, Default)]
pub struct LocalProcessExecutor;

impl LocalProcessExecutor {
    pub fn new() -> Self {
        Self
    }

    fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
        if meta.file_type().is_symlink() {
            return true;
        }
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::fs::MetadataExt;
            const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
            if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                return true;
            }
        }
        false
    }

    fn validate_canonical_working_dir(working_dir: &str) -> AppResult<PathBuf> {
        let trimmed = working_dir.trim();
        if trimmed.is_empty() {
            return Err(AppError::ValidationFailed {
                message: "process working_dir must not be empty".to_string(),
                diagnostics: vec![],
            });
        }
        let path = Path::new(trimmed);
        let meta = fs::symlink_metadata(path).map_err(|err| AppError::Filesystem {
            operation: "process_working_dir_metadata".to_string(),
            message: format!("invalid working_dir '{trimmed}': {err}"),
        })?;
        if Self::is_symlink_or_reparse(&meta) {
            return Err(AppError::PolicyViolation {
                rule: "PROCESS_CWD_SYMLINK_FORBIDDEN".to_string(),
                message: format!("working_dir '{trimmed}' must not be a symlink"),
            });
        }
        let canon = fs::canonicalize(path).map_err(|err| AppError::Filesystem {
            operation: "canonicalize_process_working_dir".to_string(),
            message: format!("failed to canonicalize '{trimmed}': {err}"),
        })?;
        if !canon.is_dir() {
            return Err(AppError::ValidationFailed {
                message: format!("working_dir '{}' is not a directory", canon.display()),
                diagnostics: vec![],
            });
        }
        Ok(canon)
    }

    fn spawn_stream_reader<R: Read + Send + 'static>(
        mut reader: R,
        on_output: Option<ProcessOutputCallback>,
    ) -> thread::JoinHandle<(String, bool)> {
        thread::spawn(move || {
            let mut raw_buf = Vec::new();
            let mut truncated = false;
            let mut chunk = [0u8; 4096];
            loop {
                match reader.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        let text = String::from_utf8_lossy(&chunk[..n]);
                        let redacted = redact_secrets(&text);
                        if let Some(ref cb) = on_output {
                            cb(&redacted);
                        }
                        if raw_buf.len() < MAX_STREAM_CAPTURE_BYTES {
                            let remain = MAX_STREAM_CAPTURE_BYTES - raw_buf.len();
                            let take = n.min(remain);
                            raw_buf.extend_from_slice(&chunk[..take]);
                            if take < n {
                                truncated = true;
                            }
                        } else {
                            truncated = true;
                        }
                    }
                    Err(_) => break,
                }
            }
            let captured = redact_secrets(&String::from_utf8_lossy(&raw_buf));
            (captured, truncated)
        })
    }

    fn kill_child_tree(child: &mut Child, job: &Option<win_job::ChildJobGuard>) {
        if let Some(j) = job {
            j.terminate_tree();
        }
        let _ = child.kill();
    }
}

impl ProcessExecutorPort for LocalProcessExecutor {
    fn run_process(
        &self,
        spec: &ProcessRunSpec,
        cancel: Arc<AtomicBool>,
        on_output: Option<ProcessOutputCallback>,
    ) -> AppResult<ProcessRunOutcome> {
        let exe = spec.executable.trim();
        if exe.is_empty() {
            return Err(AppError::Configuration {
                message: "process executable is not configured".to_string(),
            });
        }
        // Reject raw shell control metacharacters in executable name itself.
        if exe.contains(['\0', '\r', '\n']) {
            return Err(AppError::ValidationFailed {
                message: "process executable contains invalid control characters".to_string(),
                diagnostics: vec![],
            });
        }
        let canon_cwd = Self::validate_canonical_working_dir(&spec.working_dir)?;
        let timeout = Duration::from_secs(spec.timeout_secs.max(1));

        // Direct argv execution ONLY (no `cmd /C` or shell interpolation).
        let mut cmd = Command::new(exe);
        cmd.args(&spec.args)
            .current_dir(&canon_cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let reserved_env: BTreeSet<&str> = ["PATH", "PATHEXT", "SYSTEMROOT", "COMSPEC"]
            .into_iter()
            .collect();
        for (k, v) in &spec.extra_env {
            let upper = k.to_ascii_uppercase();
            if !reserved_env.contains(upper.as_str()) {
                cmd.env(k, v);
            }
        }

        let started_at = UtcTimestamp::now().to_rfc3339_utc();
        let start_inst = Instant::now();

        let mut child = cmd.spawn().map_err(|err| AppError::Filesystem {
            operation: "spawn_process".to_string(),
            message: format!("failed to spawn executable '{exe}': {err}"),
        })?;

        let job_guard = win_job::ChildJobGuard::attach(&child);
        let stdout_handle = child
            .stdout
            .take()
            .map(|r| Self::spawn_stream_reader(r, on_output.clone()));
        let stderr_handle = child
            .stderr
            .take()
            .map(|r| Self::spawn_stream_reader(r, on_output));

        let final_status: ProcessExecutionStatus;
        let mut exit_code: Option<i32> = None;
        let mut failure_reason: Option<String> = None;

        let killed_reason: Arc<Mutex<Option<ProcessExecutionStatus>>> = Arc::new(Mutex::new(None));
        loop {
            if cancel.load(Ordering::SeqCst) {
                Self::kill_child_tree(&mut child, &job_guard);
                let _ = child.wait();
                if let Ok(mut g) = killed_reason.lock() {
                    *g = Some(ProcessExecutionStatus::Cancelled);
                }
                final_status = ProcessExecutionStatus::Cancelled;
                failure_reason = Some("process cancelled by operator".to_string());
                break;
            }
            if start_inst.elapsed() >= timeout {
                Self::kill_child_tree(&mut child, &job_guard);
                let _ = child.wait();
                if let Ok(mut g) = killed_reason.lock() {
                    *g = Some(ProcessExecutionStatus::TimedOut);
                }
                final_status = ProcessExecutionStatus::TimedOut;
                failure_reason = Some(format!(
                    "process exceeded timeout of {}s",
                    spec.timeout_secs.max(1)
                ));
                break;
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    exit_code = status.code();
                    if status.success() {
                        final_status = ProcessExecutionStatus::Succeeded;
                    } else {
                        final_status = ProcessExecutionStatus::Failed;
                        failure_reason = Some(format!(
                            "process exited with code {}",
                            exit_code.map_or_else(|| "unknown".to_string(), |c| c.to_string())
                        ));
                    }
                    break;
                }
                Ok(None) => thread::sleep(PROCESS_POLL_SLICE),
                Err(err) => {
                    Self::kill_child_tree(&mut child, &job_guard);
                    final_status = ProcessExecutionStatus::Failed;
                    failure_reason = Some(format!("process wait failed: {err}"));
                    break;
                }
            }
        }

        // Dropping job_guard with JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE closes/reaps any remaining child tree on Windows.
        drop(job_guard);

        let (stdout_redacted, out_trunc) = stdout_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        let (stderr_redacted, err_trunc) = stderr_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();

        let finished_at = UtcTimestamp::now().to_rfc3339_utc();
        let duration_ms = i64::try_from(start_inst.elapsed().as_millis()).unwrap_or(i64::MAX);

        Ok(ProcessRunOutcome {
            status: final_status,
            exit_code,
            stdout_redacted,
            stderr_redacted,
            output_truncated: out_trunc || err_trunc,
            failure_reason,
            started_at,
            finished_at,
            duration_ms,
        })
    }
}
