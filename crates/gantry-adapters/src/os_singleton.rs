use std::fs;
use std::io::{self, Write};
use std::marker::PhantomData;
use std::path::{Path, PathBuf};

use gantry_app::{
    AppError, AppResult, OsSingletonGuard, OsSingletonPort, ProcessLiveness, ProfileIdentityRef,
    SingletonAcquireOutcome,
};

use crate::daemon_identity::{current_user_sid, reject_reparse_along_existing_prefixes};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MutexWaitDisposition {
    AcquiredClean,
    AcquiredAbandoned,
    TimedOutOtherOwner,
}

/// Pure interpretation helper mapping Win32 `WaitForSingleObject(handle, 0)` return values.
pub fn interpret_mutex_wait_result(
    wait_code: u32,
    last_os_error: Option<i32>,
) -> AppResult<MutexWaitDisposition> {
    const WAIT_OBJECT_0: u32 = 0x0000_0000;
    const WAIT_ABANDONED: u32 = 0x0000_0080;
    const WAIT_TIMEOUT: u32 = 0x0000_0102;
    const WAIT_FAILED: u32 = 0xFFFF_FFFF;

    match wait_code {
        WAIT_OBJECT_0 => Ok(MutexWaitDisposition::AcquiredClean),
        WAIT_ABANDONED => Ok(MutexWaitDisposition::AcquiredAbandoned),
        WAIT_TIMEOUT => Ok(MutexWaitDisposition::TimedOutOtherOwner),
        WAIT_FAILED => Err(AppError::Conflict {
            kind: "OS_MUTEX_WAIT_FAILED".to_string(),
            message: format!(
                "WaitForSingleObject(0) returned WAIT_FAILED (os_err={last_os_error:?})"
            ),
        }),
        other => Err(AppError::Conflict {
            kind: "OS_MUTEX_UNEXPECTED_WAIT".to_string(),
            message: format!(
                "WaitForSingleObject(0) returned unexpected code 0x{other:08x} (os_err={last_os_error:?})"
            ),
        }),
    }
}

/// Maps `CreateMutexW == NULL` errors conservatively (Fail-Closed).
pub fn map_create_mutex_error(os_err: i32, mutex_name: &str) -> AppError {
    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_INVALID_HANDLE: i32 = 6;
    match os_err {
        ERROR_ACCESS_DENIED => AppError::PolicyViolation {
            rule: "OS_MUTEX_ACCESS_DENIED".to_string(),
            message: format!(
                "CreateMutexW denied access for '{mutex_name}'; refusing to treat mutex as available"
            ),
        },
        ERROR_INVALID_HANDLE => AppError::Conflict {
            kind: "OS_MUTEX_OBJECT_CONFLICT".to_string(),
            message: format!(
                "CreateMutexW failed with ERROR_INVALID_HANDLE (object type collision) for '{mutex_name}'"
            ),
        },
        code => AppError::Conflict {
            kind: "OS_MUTEX_CREATE_FAILED".to_string(),
            message: format!("CreateMutexW failed for '{mutex_name}' (win32 error {code})"),
        },
    }
}

#[derive(Debug, Default, Clone)]
pub struct WindowsOsSingletonAdapter;

impl WindowsOsSingletonAdapter {
    pub fn new() -> Self {
        Self
    }
}

#[cfg(target_os = "windows")]
mod win32_impl {
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{
        CloseHandle, LocalFree, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_INVALID_PARAMETER,
        ERROR_LOCK_VIOLATION, FILETIME, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
    use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, GetFileInformationByHandle, GetFinalPathNameByHandleW, LockFileEx,
        UnlockFileEx, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_NAME_NORMALIZED, FILE_SHARE_READ, FILE_SHARE_WRITE, LOCKFILE_EXCLUSIVE_LOCK,
        LOCKFILE_FAIL_IMMEDIATELY, OPEN_ALWAYS,
    };
    use windows_sys::Win32::System::Threading::{
        CreateMutexW, GetCurrentProcess, GetExitCodeProcess, GetProcessTimes, OpenProcess,
        ReleaseMutex, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows_sys::Win32::System::IO::OVERLAPPED;

    const SDDL_REVISION_1: u32 = 1;
    const STILL_ACTIVE: u32 = 259;
    const CREATION_TIME_TOLERANCE_MS: i64 = 2_000;

    fn to_wide_z(s: &std::ffi::OsStr) -> Vec<u16> {
        s.encode_wide().chain(Some(0)).collect()
    }

    struct UserOnlySecurityDescriptor {
        raw: PSECURITY_DESCRIPTOR,
    }

    impl UserOnlySecurityDescriptor {
        fn for_current_user() -> AppResult<Self> {
            let sid = current_user_sid()?;
            let sddl = format!("D:P(A;;GA;;;{sid})");
            let wide = to_wide_z(std::ffi::OsStr::new(&sddl));
            let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
            let ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    wide.as_ptr(),
                    SDDL_REVISION_1,
                    &mut sd,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 || sd.is_null() {
                return Err(AppError::Configuration {
                    message: format!(
                        "ConvertStringSecurityDescriptorToSecurityDescriptorW failed: {}",
                        io::Error::last_os_error()
                    ),
                });
            }
            Ok(Self { raw: sd })
        }

        fn as_security_attributes(&self) -> SECURITY_ATTRIBUTES {
            SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: self.raw,
                bInheritHandle: 0,
            }
        }
    }

    impl Drop for UserOnlySecurityDescriptor {
        fn drop(&mut self) {
            if !self.raw.is_null() {
                unsafe {
                    LocalFree(self.raw as _);
                }
            }
        }
    }

    /// Minimal `!Send`, `!Sync`, `!Clone`, `!Copy` wrapper around the current-user-only
    /// Windows security descriptor for reuse by `gantry-ipc` Named Pipe & discovery file ACLs.
    pub struct CurrentUserSecurityDescriptor {
        inner: UserOnlySecurityDescriptor,
        _not_send_sync: PhantomData<*mut ()>,
    }

    impl CurrentUserSecurityDescriptor {
        pub fn for_current_user() -> AppResult<Self> {
            Ok(Self {
                inner: UserOnlySecurityDescriptor::for_current_user()?,
                _not_send_sync: PhantomData,
            })
        }

        pub fn as_security_attributes(&self) -> SECURITY_ATTRIBUTES {
            self.inner.as_security_attributes()
        }
    }

    struct HandleBox(HANDLE);

    impl Drop for HandleBox {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    fn strip_verbatim(s: &str) -> String {
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{rest}")
        } else if let Some(rest) = s.strip_prefix(r"\\?\") {
            rest.to_string()
        } else {
            s.to_string()
        }
    }

    fn query_final_path(handle: HANDLE, context: &str) -> AppResult<String> {
        let mut buf = vec![0u16; 512];
        loop {
            let len = unsafe {
                GetFinalPathNameByHandleW(
                    handle,
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                    FILE_NAME_NORMALIZED,
                )
            };
            if len == 0 {
                return Err(AppError::Filesystem {
                    operation: context.to_string(),
                    message: format!(
                        "GetFinalPathNameByHandleW failed: {}",
                        io::Error::last_os_error()
                    ),
                });
            }
            if (len as usize) < buf.len() {
                let raw = String::from_utf16_lossy(&buf[..len as usize]);
                return Ok(strip_verbatim(&raw).to_ascii_lowercase());
            }
            buf.resize(len as usize + 1, 0);
        }
    }

    fn query_handle_file_info(
        handle: HANDLE,
        context: &str,
    ) -> AppResult<BY_HANDLE_FILE_INFORMATION> {
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        let ok = unsafe { GetFileInformationByHandle(handle, &mut info) };
        if ok == 0 {
            return Err(AppError::Filesystem {
                operation: context.to_string(),
                message: format!(
                    "GetFileInformationByHandle failed: {}",
                    io::Error::last_os_error()
                ),
            });
        }
        Ok(info)
    }

    pub fn verify_runtime_directory(runtime_dir: &Path) -> AppResult<()> {
        reject_reparse_along_existing_prefixes(runtime_dir)?;
        if !runtime_dir.exists() {
            fs::create_dir_all(runtime_dir).map_err(|err| AppError::Filesystem {
                operation: "create_runtime_dir".to_string(),
                message: format!("failed creating '{}': {err}", runtime_dir.display()),
            })?;
        }
        reject_reparse_along_existing_prefixes(runtime_dir)?;

        let wide_dir = to_wide_z(runtime_dir.as_os_str());
        let dir_handle = unsafe {
            CreateFileW(
                wide_dir.as_ptr(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                3, // OPEN_EXISTING
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        if dir_handle == INVALID_HANDLE_VALUE || dir_handle.is_null() {
            return Err(AppError::Filesystem {
                operation: "open_runtime_dir_handle".to_string(),
                message: format!(
                    "CreateFileW failed for runtime_dir '{}': {}",
                    runtime_dir.display(),
                    io::Error::last_os_error()
                ),
            });
        }
        let dir_box = HandleBox(dir_handle);

        let info = query_handle_file_info(dir_box.0, "inspect_runtime_dir_handle")?;
        if (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return Err(AppError::PolicyViolation {
                rule: "SYMLINK_REPARSE_ESCAPE".to_string(),
                message: format!(
                    "runtime directory '{}' is a reparse point",
                    runtime_dir.display()
                ),
            });
        }
        if (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) == 0 {
            return Err(AppError::Filesystem {
                operation: "verify_runtime_dir_type".to_string(),
                message: format!("'{}' is not a directory", runtime_dir.display()),
            });
        }

        let final_dir = query_final_path(dir_box.0, "verify_runtime_dir_final_path")?;
        let expected_dir = runtime_dir
            .to_string_lossy()
            .replace('/', "\\")
            .to_ascii_lowercase();
        if final_dir != expected_dir {
            return Err(AppError::PolicyViolation {
                rule: "SYMLINK_REPARSE_ESCAPE".to_string(),
                message: format!(
                    "runtime directory handle path '{final_dir}' did not match expected '{expected_dir}'"
                ),
            });
        }
        Ok(())
    }

    fn filetime_to_unix_ms(ft: FILETIME) -> i64 {
        let ticks = ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64);
        // Windows FILETIME epoch (1601-01-01) -> Unix epoch (1970-01-01) diff in 100ns ticks:
        const EPOCH_DIFF_TICKS: i64 = 116_444_736_000_000_000;
        let ticks_i64 = ticks as i64;
        (ticks_i64 - EPOCH_DIFF_TICKS) / 10_000
    }

    pub fn current_process_started_at_unix_ms_win() -> AppResult<i64> {
        let mut creation: FILETIME = unsafe { std::mem::zeroed() };
        let mut exit: FILETIME = unsafe { std::mem::zeroed() };
        let mut kernel: FILETIME = unsafe { std::mem::zeroed() };
        let mut user: FILETIME = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            GetProcessTimes(
                GetCurrentProcess(),
                &mut creation,
                &mut exit,
                &mut kernel,
                &mut user,
            )
        };
        if ok == 0 {
            return Err(AppError::Configuration {
                message: format!(
                    "GetProcessTimes(current) failed: {}",
                    io::Error::last_os_error()
                ),
            });
        }
        Ok(filetime_to_unix_ms(creation))
    }

    /// Thread-affine OS guard (`!Send`, `!Sync`) holding both Windows Named Mutex and `LockFileEx` HANDLE.
    pub struct WindowsOsSingletonGuard {
        profile_hash: String,
        lock_file_path: PathBuf,
        mutex_handle: HANDLE,
        file_handle: HANDLE,
        released: bool,
        _not_send_sync: PhantomData<*mut ()>,
    }

    impl WindowsOsSingletonGuard {
        fn teardown(&mut self) -> AppResult<()> {
            if self.released {
                return Ok(());
            }
            self.released = true;

            let mut errors = Vec::new();
            if !self.file_handle.is_null() && self.file_handle != INVALID_HANDLE_VALUE {
                let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
                let unlock_ok = unsafe { UnlockFileEx(self.file_handle, 0, 1, 0, &mut overlapped) };
                if unlock_ok == 0 {
                    errors.push(format!(
                        "UnlockFileEx failed: {}",
                        io::Error::last_os_error()
                    ));
                }
                // Always close handle even if UnlockFileEx failed so kernel releases byte-range lock.
                if unsafe { CloseHandle(self.file_handle) } == 0 {
                    errors.push(format!(
                        "CloseHandle(lockfile) failed: {}",
                        io::Error::last_os_error()
                    ));
                }
                self.file_handle = INVALID_HANDLE_VALUE;
            }

            if !self.mutex_handle.is_null() && self.mutex_handle != INVALID_HANDLE_VALUE {
                if unsafe { ReleaseMutex(self.mutex_handle) } == 0 {
                    errors.push(format!(
                        "ReleaseMutex failed: {}",
                        io::Error::last_os_error()
                    ));
                }
                if unsafe { CloseHandle(self.mutex_handle) } == 0 {
                    errors.push(format!(
                        "CloseHandle(mutex) failed: {}",
                        io::Error::last_os_error()
                    ));
                }
                self.mutex_handle = std::ptr::null_mut();
            }

            if errors.is_empty() {
                Ok(())
            } else {
                Err(AppError::Filesystem {
                    operation: "release_os_singleton".to_string(),
                    message: errors.join("; "),
                })
            }
        }
    }

    impl OsSingletonGuard for WindowsOsSingletonGuard {
        fn profile_hash(&self) -> &str {
            &self.profile_hash
        }

        fn lock_file_path(&self) -> &Path {
            &self.lock_file_path
        }

        fn release(mut self: Box<Self>) -> AppResult<()> {
            self.teardown()
        }
    }

    impl Drop for WindowsOsSingletonGuard {
        fn drop(&mut self) {
            let _ = self.teardown();
        }
    }

    pub fn acquire_win32_singleton(
        identity: &ProfileIdentityRef,
        instance_id: &str,
        pid: u32,
    ) -> AppResult<SingletonAcquireOutcome> {
        let sd = UserOnlySecurityDescriptor::for_current_user()?;
        let sa = sd.as_security_attributes();

        // Step 1: Named Mutex with bInitialOwner = FALSE + explicit WaitForSingleObject(0)
        let wide_mutex = to_wide_z(std::ffi::OsStr::new(&identity.mutex_name));
        let mutex_handle = unsafe {
            CreateMutexW(&sa, 0 /* FALSE */, wide_mutex.as_ptr())
        };
        let last_err = io::Error::last_os_error();
        if mutex_handle.is_null() {
            let code = last_err.raw_os_error().unwrap_or(0);
            return Err(map_create_mutex_error(code, &identity.mutex_name));
        }

        // Note: ERROR_ALREADY_EXISTS is diagnostic only; never used to assume a live holder.
        let _already_exists = last_err.raw_os_error() == Some(ERROR_ALREADY_EXISTS as i32);

        let wait_code = unsafe { WaitForSingleObject(mutex_handle, 0) };
        let wait_err = io::Error::last_os_error().raw_os_error();
        let prior_abandoned_crash = match interpret_mutex_wait_result(wait_code, wait_err) {
            Ok(MutexWaitDisposition::AcquiredClean) => false,
            Ok(MutexWaitDisposition::AcquiredAbandoned) => true,
            Ok(MutexWaitDisposition::TimedOutOtherOwner) => {
                unsafe {
                    CloseHandle(mutex_handle);
                }
                return Ok(SingletonAcquireOutcome::AlreadyHeldByLiveDaemon);
            }
            Err(err) => {
                unsafe {
                    CloseHandle(mutex_handle);
                }
                return Err(err);
            }
        };

        // Helper closure to cleanly release owned mutex on ANY LockFileEx or handle-validation failure.
        let release_mutex_on_abort = |h: HANDLE| unsafe {
            let _ = ReleaseMutex(h);
            let _ = CloseHandle(h);
        };

        // Step 2: Runtime directory verification + handle-based LockFileEx without FILE_SHARE_DELETE
        if let Err(err) = verify_runtime_directory(&identity.runtime_dir) {
            release_mutex_on_abort(mutex_handle);
            return Err(err);
        }

        let wide_lock = to_wide_z(identity.lock_file_path.as_os_str());
        let file_handle = unsafe {
            CreateFileW(
                wide_lock.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE, // Excludes FILE_SHARE_DELETE
                &sa,
                OPEN_ALWAYS,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        if file_handle == INVALID_HANDLE_VALUE || file_handle.is_null() {
            let os_err = io::Error::last_os_error();
            release_mutex_on_abort(mutex_handle);
            return Err(AppError::Filesystem {
                operation: "open_lockfile_handle".to_string(),
                message: format!(
                    "CreateFileW failed for '{}': {os_err}",
                    identity.lock_file_path.display()
                ),
            });
        }

        let info = match query_handle_file_info(file_handle, "inspect_lockfile_handle") {
            Ok(i) => i,
            Err(err) => {
                unsafe {
                    CloseHandle(file_handle);
                }
                release_mutex_on_abort(mutex_handle);
                return Err(err);
            }
        };
        if (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0
            || (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0
        {
            unsafe {
                CloseHandle(file_handle);
            }
            release_mutex_on_abort(mutex_handle);
            return Err(AppError::PolicyViolation {
                rule: "SYMLINK_REPARSE_ESCAPE".to_string(),
                message: format!(
                    "lockfile handle '{}' has forbidden attributes 0x{:08x}",
                    identity.lock_file_path.display(),
                    info.dwFileAttributes
                ),
            });
        }

        let final_lock_path = match query_final_path(file_handle, "verify_lockfile_final_path") {
            Ok(p) => p,
            Err(err) => {
                unsafe {
                    CloseHandle(file_handle);
                }
                release_mutex_on_abort(mutex_handle);
                return Err(err);
            }
        };
        let expected_lock_path = identity
            .lock_file_path
            .to_string_lossy()
            .replace('/', "\\")
            .to_ascii_lowercase();
        if final_lock_path != expected_lock_path {
            unsafe {
                CloseHandle(file_handle);
            }
            release_mutex_on_abort(mutex_handle);
            return Err(AppError::PolicyViolation {
                rule: "SYMLINK_REPARSE_ESCAPE".to_string(),
                message: format!(
                    "lockfile handle final path '{final_lock_path}' did not match expected '{expected_lock_path}'"
                ),
            });
        }

        // Synchronous stack OVERLAPPED on the verified handle
        let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
        let locked = unsafe {
            LockFileEx(
                file_handle,
                LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                0,
                1,
                0,
                &mut overlapped,
            )
        };
        if locked == 0 {
            let os_err = io::Error::last_os_error();
            unsafe {
                CloseHandle(file_handle);
            }
            release_mutex_on_abort(mutex_handle);
            if os_err.raw_os_error() == Some(ERROR_LOCK_VIOLATION as i32) {
                return Ok(SingletonAcquireOutcome::AlreadyHeldByLiveDaemon);
            }
            return Err(AppError::Conflict {
                kind: "OS_LOCKFILE_FAILED".to_string(),
                message: format!(
                    "LockFileEx failed for '{}': {os_err}",
                    identity.lock_file_path.display()
                ),
            });
        }

        // Write non-secret diagnostic owner info starting past locked byte 0 (or truncate at offset >= 16?
        // Actually byte-range lock on [0,1) does not block our own handle from writing via std::fs/WriteFile,
        // Wait: WriteFile uses file pointer at 0! Using LockFileEx on the SAME handle allows self writes,
        // OR even simpler: don't hold byte 0 conflicts — on Windows byte-range lock applies to OTHER handles,
        // the owning handle itself CAN WriteFile anywhere!).
        // Keep metadata informational; do not fail acquisition if diagnostic metadata flush fails.
        let mut meta_file = {
            use std::os::windows::io::FromRawHandle;
            unsafe { fs::File::from_raw_handle(file_handle as _) }
        };
        let _ = meta_file.set_len(0);
        let _ = writeln!(
            meta_file,
            "instance_id={instance_id} pid={pid} profile_hash={}",
            identity.profile_hash
        );
        let _ = meta_file.flush();
        let kept_raw = {
            use std::os::windows::io::IntoRawHandle;
            meta_file.into_raw_handle() as HANDLE
        };

        let guard = WindowsOsSingletonGuard {
            profile_hash: identity.profile_hash.clone(),
            lock_file_path: identity.lock_file_path.clone(),
            mutex_handle,
            file_handle: kept_raw,
            released: false,
            _not_send_sync: PhantomData,
        };

        Ok(SingletonAcquireOutcome::Acquired {
            guard: Box::new(guard),
            prior_abandoned_crash,
        })
    }

    pub fn verify_win32_process_liveness(
        pid: u32,
        started_at_unix_ms: Option<i64>,
    ) -> ProcessLiveness {
        if pid == 0 {
            return ProcessLiveness::Uncertain;
        }
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            let code = io::Error::last_os_error().raw_os_error();
            return match code {
                Some(c) if c == ERROR_INVALID_PARAMETER as i32 => ProcessLiveness::Dead,
                Some(c) if c == ERROR_ACCESS_DENIED as i32 => ProcessLiveness::Uncertain,
                _ => ProcessLiveness::Uncertain,
            };
        }
        let _box = HandleBox(handle);

        let mut exit_code: u32 = 0;
        if unsafe { GetExitCodeProcess(handle, &mut exit_code) } == 0 {
            return ProcessLiveness::Uncertain;
        }
        if exit_code != STILL_ACTIVE {
            return ProcessLiveness::Dead;
        }

        let Some(expected_start_ms) = started_at_unix_ms else {
            return ProcessLiveness::Uncertain;
        };

        let mut creation: FILETIME = unsafe { std::mem::zeroed() };
        let mut exit: FILETIME = unsafe { std::mem::zeroed() };
        let mut kernel: FILETIME = unsafe { std::mem::zeroed() };
        let mut user: FILETIME = unsafe { std::mem::zeroed() };
        if unsafe { GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) } == 0
        {
            return ProcessLiveness::Uncertain;
        }

        let actual_start_ms = filetime_to_unix_ms(creation);
        if (actual_start_ms - expected_start_ms).abs() > CREATION_TIME_TOLERANCE_MS {
            // PID has been recycled to a newer process after the previous daemon exited.
            ProcessLiveness::Dead
        } else {
            ProcessLiveness::Alive
        }
    }
}

#[cfg(target_os = "windows")]
pub use win32_impl::{verify_runtime_directory, CurrentUserSecurityDescriptor};

#[cfg(target_os = "windows")]
pub fn current_process_started_at_unix_ms() -> AppResult<i64> {
    win32_impl::current_process_started_at_unix_ms_win()
}

#[cfg(not(target_os = "windows"))]
pub fn current_process_started_at_unix_ms() -> AppResult<i64> {
    Ok(gantry_domain::UtcTimestamp::now()
        .as_datetime()
        .timestamp_millis())
}

impl OsSingletonPort for WindowsOsSingletonAdapter {
    fn acquire_profile_singleton(
        &self,
        identity: &ProfileIdentityRef,
        instance_id: &str,
        pid: u32,
    ) -> AppResult<SingletonAcquireOutcome> {
        #[cfg(target_os = "windows")]
        {
            win32_impl::acquire_win32_singleton(identity, instance_id, pid)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (identity, instance_id, pid);
            Err(AppError::Configuration {
                message: "WindowsOsSingletonAdapter requires Windows host".to_string(),
            })
        }
    }

    fn verify_process_liveness(
        &self,
        pid: u32,
        started_at_unix_ms: Option<i64>,
    ) -> ProcessLiveness {
        #[cfg(target_os = "windows")]
        {
            win32_impl::verify_win32_process_liveness(pid, started_at_unix_ms)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (pid, started_at_unix_ms);
            ProcessLiveness::Uncertain
        }
    }
}
