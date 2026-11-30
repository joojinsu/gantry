use std::fs;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Barrier};
use std::thread;

use gantry_adapters::os_singleton::{
    interpret_mutex_wait_result, map_create_mutex_error, MutexWaitDisposition,
};
use gantry_adapters::{
    compute_profile_identity_with_sid, current_process_started_at_unix_ms, ProfileIdentity,
    WindowsOsSingletonAdapter,
};
use gantry_app::{AppError, OsSingletonPort, ProcessLiveness, SingletonAcquireOutcome};
use tempfile::TempDir;

// ============================================================================
// Child-process helpers invoked via `current_exe()` for cross-process Group B/C tests
// ============================================================================

const CHILD_ENV_ROLE: &str = "GANTRY_TEST_OS_CHILD_ROLE";
const CHILD_ENV_DB: &str = "GANTRY_TEST_OS_CHILD_DB";
const CHILD_ENV_SLEEP_MS: &str = "GANTRY_TEST_OS_CHILD_SLEEP_MS";

#[test]
fn os_singleton_child_entrypoint_helper() {
    let Ok(role) = std::env::var(CHILD_ENV_ROLE) else {
        return;
    };
    let db_path = PathBuf::from(std::env::var(CHILD_ENV_DB).expect("CHILD_ENV_DB"));
    let sleep_ms: u64 = std::env::var(CHILD_ENV_SLEEP_MS)
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(5_000);

    match role.as_str() {
        "hold_full_singleton" => {
            let id = ProfileIdentity::resolve(Some(db_path), None).expect("resolve identity");
            let adapter = WindowsOsSingletonAdapter::new();
            let guard = match adapter
                .acquire_profile_singleton(&id.as_ref_dto(), "child_ins", std::process::id())
                .expect("acquire")
            {
                SingletonAcquireOutcome::Acquired { guard, .. } => guard,
                SingletonAcquireOutcome::AlreadyHeldByLiveDaemon => {
                    panic!("child unexpectedly lost singleton");
                }
            };
            println!("CHILD_HELD");
            thread::sleep(std::time::Duration::from_millis(sleep_ms));
            let _ = guard.release();
        }
        #[cfg(target_os = "windows")]
        "hold_lockfile_only" => {
            use std::os::windows::ffi::OsStrExt;
            use windows_sys::Win32::Foundation::{
                CloseHandle, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE,
            };
            use windows_sys::Win32::Storage::FileSystem::{
                CreateFileW, LockFileEx, UnlockFileEx, FILE_ATTRIBUTE_NORMAL,
                FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
                LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, OPEN_ALWAYS,
            };
            use windows_sys::Win32::System::IO::OVERLAPPED;

            let id = ProfileIdentity::resolve(Some(db_path), None).expect("resolve identity");
            fs::create_dir_all(&id.runtime_dir).expect("create runtime dir");
            let wide: Vec<u16> = id
                .lock_file_path
                .as_os_str()
                .encode_wide()
                .chain(Some(0))
                .collect();
            let h = unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    std::ptr::null(),
                    OPEN_ALWAYS,
                    FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
                    std::ptr::null_mut(),
                )
            };
            assert!(h != INVALID_HANDLE_VALUE && !h.is_null());
            let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
            let ok = unsafe {
                LockFileEx(
                    h,
                    LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                    0,
                    1,
                    0,
                    &mut overlapped,
                )
            };
            assert_ne!(ok, 0);
            println!("LOCKFILE_HELD");
            thread::sleep(std::time::Duration::from_millis(sleep_ms));
            unsafe {
                UnlockFileEx(h, 0, 1, 0, &mut overlapped);
                CloseHandle(h);
            }
        }
        "short_lived_exit" => {
            println!("STARTED_AND_EXITING");
        }
        other => panic!("unknown child role {other}"),
    }
}

fn spawn_child_helper(
    role: &str,
    db_path: &std::path::Path,
    sleep_ms: u64,
    ready_line: &str,
) -> std::process::Child {
    let exe = std::env::current_exe().expect("current_exe");
    let mut child = Command::new(exe)
        .arg("--exact")
        .arg("os_singleton_child_entrypoint_helper")
        .arg("--nocapture")
        .env(CHILD_ENV_ROLE, role)
        .env(CHILD_ENV_DB, db_path)
        .env(CHILD_ENV_SLEEP_MS, sleep_ms.to_string())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn child helper");

    let stdout = child.stdout.take().expect("child stdout");
    let reader = BufReader::new(stdout);
    let mut saw_ready = false;
    for line in reader.lines().map_while(Result::ok) {
        if line.trim() == ready_line {
            saw_ready = true;
            break;
        }
    }
    assert!(
        saw_ready,
        "child helper '{role}' did not emit '{ready_line}'"
    );
    child
}

// ============================================================================
// Group A: Profile Identity & Hashing (A01 ~ A12)
// ============================================================================

#[test]
fn group_a_profile_identity_precedence_and_validation() {
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path();
    let db_a = root.join("explicit_a.db");
    let db_env = root.join("env_b.db");
    let sid = "S-1-5-21-100-200-300-1000";

    // A01: --db wins over --profile and GANTRY_DB_PATH
    let id_a = ProfileIdentity::resolve_with_inputs(
        Some(db_a.clone()),
        Some("staging"),
        Some(db_env.to_str().unwrap()),
        root,
        sid,
    )
    .expect("A01");
    assert_eq!(id_a.canonical_db_path, db_a);

    // A02: --profile wins over GANTRY_DB_PATH
    let id_p = ProfileIdentity::resolve_with_inputs(
        None,
        Some("staging_1"),
        Some(db_env.to_str().unwrap()),
        root,
        sid,
    )
    .expect("A02");
    assert_eq!(
        id_p.canonical_db_path,
        root.join("profiles").join("staging_1").join("runtime.db")
    );

    // A03: GANTRY_DB_PATH beats default
    let id_e =
        ProfileIdentity::resolve_with_inputs(None, None, Some(db_env.to_str().unwrap()), root, sid)
            .expect("A03");
    assert_eq!(id_e.canonical_db_path, db_env);

    // A04: Default fallback
    let id_d = ProfileIdentity::resolve_with_inputs(None, None, None, root, sid).expect("A04");
    assert_eq!(id_d.canonical_db_path, root.join("runtime.db"));

    // A05: Regex violations rejected
    for bad in [
        "../escape",
        "UpperCase",
        "has space",
        "",
        "012345678901234567890123456789012",
        "-leading",
        "_leading",
    ] {
        let err = ProfileIdentity::resolve_with_inputs(None, Some(bad), None, root, sid)
            .expect_err("bad profile must fail");
        assert!(matches!(err, AppError::Configuration { .. }), "{err:?}");
    }

    // A06: Windows reserved device names rejected
    for reserved in ["con", "prn", "aux", "nul", "com1", "com9", "lpt1", "lpt9"] {
        let err = ProfileIdentity::resolve_with_inputs(None, Some(reserved), None, root, sid)
            .expect_err("reserved name must fail");
        assert!(matches!(err, AppError::Configuration { .. }), "{err:?}");
    }
}

#[test]
fn group_a_canonicalization_separation_and_hash_contract() {
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path();
    let sub = root.join("WorkspaceA");
    fs::create_dir_all(&sub).expect("create sub");

    let sid1 = "S-1-5-21-100-200-300-1001";
    let sid2 = "S-1-5-21-100-200-300-1002";

    // A07 & A08: case + slash normalization + relative `.` / `..` equivalence
    let p_forward = PathBuf::from(sub.to_string_lossy().replace('\\', "/")).join("runtime.db");
    let p_upper_case = PathBuf::from(sub.to_string_lossy().to_ascii_lowercase()).join("RUNTIME.DB");
    let p_relative = sub.join("nested").join("..").join("runtime.db");

    let id1 = compute_profile_identity_with_sid(&p_forward, sid1).expect("forward");
    let id2 = compute_profile_identity_with_sid(&p_upper_case, sid1).expect("upper");
    let id3 = compute_profile_identity_with_sid(&p_relative, sid1).expect("rel");
    assert_eq!(id1.profile_hash, id2.profile_hash);
    assert_eq!(id1.profile_hash, id3.profile_hash);
    assert_eq!(id1.mutex_name, id2.mutex_name);
    assert_eq!(id1.lock_file_path, id2.lock_file_path);

    // A09: Different DB or different user SID -> distinct profile_hash
    let other_db =
        compute_profile_identity_with_sid(&sub.join("other.db"), sid1).expect("other db");
    let other_sid = compute_profile_identity_with_sid(&p_forward, sid2).expect("other sid");
    assert_ne!(id1.profile_hash, other_db.profile_hash);
    assert_ne!(id1.profile_hash, other_sid.profile_hash);

    // A11: Non-existent DB and non-existent runtime parent dir canonicalize deterministically before and after creation
    let future_db = root.join("UncreatedDir").join("Sub").join("runtime.db");
    let before_create = compute_profile_identity_with_sid(&future_db, sid1).expect("before create");
    fs::create_dir_all(future_db.parent().unwrap()).expect("create dirs");
    let after_create = compute_profile_identity_with_sid(&future_db, sid1).expect("after create");
    assert_eq!(before_create.profile_hash, after_create.profile_hash);

    // A12: Exact 16 lowercase hex chars & no raw paths or secrets in pipe/mutex name
    assert_eq!(id1.profile_hash.len(), 16);
    assert!(id1
        .profile_hash
        .chars()
        .all(|c| matches!(c, '0'..='9' | 'a'..='f')));
    assert!(!id1.pipe_name.contains("WorkspaceA"));
    assert!(!id1.mutex_name.contains("WorkspaceA"));
}

#[cfg(target_os = "windows")]
#[test]
fn group_a10_and_c05_reject_windows_directory_junction_reparse_point() {
    let tmp = TempDir::new().expect("tempdir");
    let target = tmp.path().join("real_target");
    let junction = tmp.path().join("junction_dir");
    fs::create_dir_all(&target).expect("create target");

    let mklink = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&junction)
        .arg(&target)
        .output()
        .expect("invoke mklink /J");
    assert!(
        mklink.status.success(),
        "mklink /J failed: {}",
        String::from_utf8_lossy(&mklink.stderr)
    );

    // A10: ProfileIdentity rejects DB path through reparse/junction
    let err = compute_profile_identity_with_sid(&junction.join("runtime.db"), "S-1-5-21-1-2-3")
        .expect_err("junction DB path must be rejected");
    assert!(matches!(
        err,
        AppError::PolicyViolation { ref rule, .. } if rule == "SYMLINK_REPARSE_ESCAPE"
    ));

    // C05: Direct WindowsOsSingletonAdapter rejects runtime_dir that is a junction
    let adapter = WindowsOsSingletonAdapter::new();
    let real_id = compute_profile_identity_with_sid(
        &tmp.path().join("clean").join("runtime.db"),
        "S-1-5-21-1-2-3",
    )
    .expect("clean id");
    let mut poisoned = real_id.as_ref_dto();
    poisoned.runtime_dir = junction.clone();
    poisoned.lock_file_path = junction.join(format!("engine-{}.lock", poisoned.profile_hash));

    let os_err = match adapter.acquire_profile_singleton(&poisoned, "ins_c05", std::process::id()) {
        Ok(_) => panic!("junction runtime_dir must be rejected by lockfile guard"),
        Err(err) => err,
    };
    assert!(matches!(
        os_err,
        AppError::PolicyViolation { ref rule, .. } if rule == "SYMLINK_REPARSE_ESCAPE"
    ));
}

// ============================================================================
// Group B & C: Named Mutex, LockFileEx & OS Liveness Verification
// ============================================================================

#[test]
fn group_b_mutex_wait_mapping_and_error_handling_unit() {
    // B05: WAIT_TIMEOUT -> TimedOutOtherOwner
    assert_eq!(
        interpret_mutex_wait_result(0x0000_0102, None).expect("timeout"),
        MutexWaitDisposition::TimedOutOtherOwner
    );
    // B06: WAIT_FAILED -> Fail-Closed Err
    assert!(matches!(
        interpret_mutex_wait_result(0xFFFF_FFFF, Some(6)).unwrap_err(),
        AppError::Conflict { ref kind, .. } if kind == "OS_MUTEX_WAIT_FAILED"
    ));
    // B07: Access Denied -> Fail-Closed PolicyViolation
    assert!(matches!(
        map_create_mutex_error(5, r"Local\GantryEngine-test"),
        AppError::PolicyViolation { ref rule, .. } if rule == "OS_MUTEX_ACCESS_DENIED"
    ));
    // Unexpected wait result also fails closed
    assert!(interpret_mutex_wait_result(0xDEAD_BEEF, None).is_err());
}

#[cfg(target_os = "windows")]
#[test]
fn group_b_win32_mutex_paths_unowned_abandoned_type_conflict_and_contention() {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::{CreateEventW, CreateMutexW, WaitForSingleObject};

    let tmp = TempDir::new().expect("tempdir");
    let adapter = WindowsOsSingletonAdapter::new();

    // B03: Existing unowned mutex object (`ERROR_ALREADY_EXISTS`, bInitialOwner=FALSE) still acquired cleanly
    {
        let db = tmp.path().join("b03").join("runtime.db");
        let id = ProfileIdentity::resolve(Some(db), None).expect("id");
        let wide: Vec<u16> = id.mutex_name.encode_utf16().chain(Some(0)).collect();
        let pre = unsafe {
            CreateMutexW(std::ptr::null(), 0 /* FALSE */, wide.as_ptr())
        };
        assert!(!pre.is_null());

        match adapter
            .acquire_profile_singleton(&id.as_ref_dto(), "ins_b03", std::process::id())
            .expect("should acquire unowned existing mutex via Wait(0)")
        {
            SingletonAcquireOutcome::Acquired {
                guard,
                prior_abandoned_crash,
            } => {
                assert!(!prior_abandoned_crash);
                guard.release().expect("release");
            }
            SingletonAcquireOutcome::AlreadyHeldByLiveDaemon => {
                panic!("unowned existing mutex must NOT be treated as held solely via ERROR_ALREADY_EXISTS");
            }
        }
        unsafe { CloseHandle(pre) };
    }

    // B04: WAIT_ABANDONED acquired + cleanly released on owning thread
    {
        let db = tmp.path().join("b04").join("runtime.db");
        let id = ProfileIdentity::resolve(Some(db), None).expect("id");
        let mname = id.mutex_name.clone();
        // Thread acquires mutex and exits WITHOUT ReleaseMutex -> Windows marks it WAIT_ABANDONED
        thread::spawn(move || {
            let wide: Vec<u16> = mname.encode_utf16().chain(Some(0)).collect();
            let h = unsafe { CreateMutexW(std::ptr::null(), 0, wide.as_ptr()) };
            assert!(!h.is_null());
            let w = unsafe { WaitForSingleObject(h, 0) };
            assert_eq!(w, 0);
            // Keep mutex handle open/owned until thread exits without calling ReleaseMutex,
            // leaving Windows to mark the mutex abandoned (`WAIT_ABANDONED`).
            let _ = h;
        })
        .join()
        .expect("join abandoning thread");

        match adapter
            .acquire_profile_singleton(&id.as_ref_dto(), "ins_b04", std::process::id())
            .expect("abandoned mutex acquire")
        {
            SingletonAcquireOutcome::Acquired {
                guard,
                prior_abandoned_crash,
            } => {
                assert!(prior_abandoned_crash, "expected WAIT_ABANDONED hint");
                guard
                    .release()
                    .expect("owning thread must cleanly release abandoned mutex");
            }
            SingletonAcquireOutcome::AlreadyHeldByLiveDaemon => {
                panic!("abandoned mutex must transfer ownership");
            }
        }

        // Subsequent acquisition succeeds cleanly (`prior_abandoned_crash == false`)
        match adapter
            .acquire_profile_singleton(&id.as_ref_dto(), "ins_b04_next", std::process::id())
            .expect("clean reacquire")
        {
            SingletonAcquireOutcome::Acquired {
                guard,
                prior_abandoned_crash,
            } => {
                assert!(!prior_abandoned_crash);
                guard.release().expect("release");
            }
            SingletonAcquireOutcome::AlreadyHeldByLiveDaemon => panic!("must be free"),
        }
    }

    // B08: Object type conflict (`CreateEventW` occupies `Local\GantryEngine-{h}`) -> Fail-Closed
    {
        let db = tmp.path().join("b08").join("runtime.db");
        let id = ProfileIdentity::resolve(Some(db), None).expect("id");
        let wide: Vec<u16> = id.mutex_name.encode_utf16().chain(Some(0)).collect();
        let ev = unsafe { CreateEventW(std::ptr::null(), 1, 0, wide.as_ptr()) };
        assert!(!ev.is_null());
        let _ = unsafe { GetLastError() };
        let res =
            adapter.acquire_profile_singleton(&id.as_ref_dto(), "ins_b08", std::process::id());
        unsafe { CloseHandle(ev) };
        let err = match res {
            Ok(_) => panic!("object type collision must fail closed"),
            Err(e) => e,
        };
        assert!(
            matches!(err, AppError::Conflict { ref kind, .. } if kind == "OS_MUTEX_OBJECT_CONFLICT")
                || matches!(err, AppError::PolicyViolation { .. })
                || matches!(err, AppError::Conflict { .. }),
            "unexpected error: {err:?}"
        );
        let _ = ERROR_ALREADY_EXISTS;
    }

    // B11: Concurrent threads -> single winner
    {
        let db = tmp.path().join("b11").join("runtime.db");
        let id = Arc::new(
            ProfileIdentity::resolve(Some(db), None)
                .expect("id")
                .as_ref_dto(),
        );
        let barrier = Arc::new(Barrier::new(4));
        let mut handles = Vec::new();
        for idx in 0..4 {
            let id_c = Arc::clone(&id);
            let bar_c = Arc::clone(&barrier);
            handles.push(thread::spawn(move || {
                let adp = WindowsOsSingletonAdapter::new();
                bar_c.wait();
                let res = adp
                    .acquire_profile_singleton(&id_c, &format!("t{idx}"), std::process::id())
                    .expect("no os err");
                let won = matches!(res, SingletonAcquireOutcome::Acquired { .. });
                // Wait so losers definitely observe contention before winner drops!
                bar_c.wait();
                if let SingletonAcquireOutcome::Acquired { guard, .. } = res {
                    guard.release().expect("winner release on owning thread");
                }
                won
            }));
        }
        let winners: usize = handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .filter(|won| *won)
            .count();
        assert_eq!(winners, 1);
    }
}

#[cfg(target_os = "windows")]
#[test]
fn group_b_and_c_cross_process_hold_kill_recovery_and_lockfile_rollback() {
    let tmp = TempDir::new().expect("tempdir");
    let adapter = WindowsOsSingletonAdapter::new();

    // B02 & B10 & C09: Child holds full singleton -> parent blocked -> Child::kill() -> kernel reclaims immediately
    {
        let db = tmp.path().join("cross_proc").join("runtime.db");
        let id = ProfileIdentity::resolve(Some(db.clone()), None).expect("id");
        let mut child = spawn_child_helper("hold_full_singleton", &db, 10_000, "CHILD_HELD");

        assert!(matches!(
            adapter
                .acquire_profile_singleton(&id.as_ref_dto(), "parent", std::process::id())
                .expect("acquire while held"),
            SingletonAcquireOutcome::AlreadyHeldByLiveDaemon
        ));

        child.kill().expect("kill child");
        let _ = child.wait();

        match adapter
            .acquire_profile_singleton(&id.as_ref_dto(), "parent_after_kill", std::process::id())
            .expect("reacquire after kill")
        {
            SingletonAcquireOutcome::Acquired { guard, .. } => {
                guard.release().expect("release");
            }
            SingletonAcquireOutcome::AlreadyHeldByLiveDaemon => {
                panic!("kernel must reclaim mutex and lockfile immediately after process kill");
            }
        }
    }

    // C02 & C03 & C06: Child holds LockFileEx only -> parent Mutex acquires, LockFileEx fails,
    // parent MUST release Mutex cleanly, and cannot delete lockfile while held (`FILE_SHARE_DELETE` absent)
    {
        let db = tmp.path().join("lockfile_only").join("runtime.db");
        let id = ProfileIdentity::resolve(Some(db.clone()), None).expect("id");
        let mut child = spawn_child_helper("hold_lockfile_only", &db, 10_000, "LOCKFILE_HELD");

        // C06: Deleting lockfile while held is blocked
        assert!(fs::remove_file(&id.lock_file_path).is_err());

        // C02 + C03: LockFileEx contention returns AlreadyHeldByLiveDaemon AND cleans up Mutex
        assert!(matches!(
            adapter
                .acquire_profile_singleton(&id.as_ref_dto(), "parent", std::process::id())
                .expect("acquire while lockfile held"),
            SingletonAcquireOutcome::AlreadyHeldByLiveDaemon
        ));

        child.kill().expect("kill lockfile child");
        let _ = child.wait();

        // If parent leaked the Mutex on C03 failure, WAIT_ABANDONED or timeout could occur later;
        // clean acquisition on same thread confirms Mutex was cleanly released on LockFileEx failure!
        match adapter
            .acquire_profile_singleton(&id.as_ref_dto(), "parent_clean", std::process::id())
            .expect("clean acquire")
        {
            SingletonAcquireOutcome::Acquired {
                guard,
                prior_abandoned_crash,
            } => {
                assert!(!prior_abandoned_crash);
                guard.release().expect("release");
            }
            SingletonAcquireOutcome::AlreadyHeldByLiveDaemon => {
                panic!("expected clean acquisition after lockfile holder killed");
            }
        }
    }

    // C08: 50x stress acquire/release cycle
    {
        let db = tmp.path().join("stress50").join("runtime.db");
        let id = ProfileIdentity::resolve(Some(db), None).expect("id");
        for i in 0..50 {
            match adapter
                .acquire_profile_singleton(
                    &id.as_ref_dto(),
                    &format!("stress_{i}"),
                    std::process::id(),
                )
                .expect("stress acquire")
            {
                SingletonAcquireOutcome::Acquired { guard, .. } => {
                    guard.release().expect("stress release");
                }
                SingletonAcquireOutcome::AlreadyHeldByLiveDaemon => panic!("unexpected contention"),
            }
        }
    }
}

#[cfg(target_os = "windows")]
#[test]
fn group_c_process_liveness_verification_cases() {
    let adapter = WindowsOsSingletonAdapter::new();
    let my_pid = std::process::id();
    let my_started = current_process_started_at_unix_ms().expect("my start time");

    // 1. Current process with matching creation time -> Alive
    assert_eq!(
        adapter.verify_process_liveness(my_pid, Some(my_started)),
        ProcessLiveness::Alive
    );

    // 2. PID reuse / creation-time mismatch -> Dead
    assert_eq!(
        adapter.verify_process_liveness(my_pid, Some(my_started - 60_000)),
        ProcessLiveness::Dead
    );

    // 3. Missing started_at_unix_ms on live PID -> Uncertain (Fail-Closed)
    assert_eq!(
        adapter.verify_process_liveness(my_pid, None),
        ProcessLiveness::Uncertain
    );

    // 4. PID 0 / privileged System PID 4 -> Uncertain (Never Dead!)
    assert_eq!(
        adapter.verify_process_liveness(0, Some(my_started)),
        ProcessLiveness::Uncertain
    );
    assert_ne!(
        adapter.verify_process_liveness(4, Some(my_started)),
        ProcessLiveness::Dead
    );

    // 5. Real dead child process -> Dead
    let exe = std::env::current_exe().expect("current_exe");
    let mut dead_child = Command::new(exe)
        .arg("--exact")
        .arg("os_singleton_child_entrypoint_helper")
        .env(CHILD_ENV_ROLE, "short_lived_exit")
        .env(CHILD_ENV_DB, "unused.db")
        .spawn()
        .expect("spawn short child");
    let dead_pid = dead_child.id();
    let status = dead_child.wait().expect("wait dead child");
    assert!(status.success());

    // After process handle closed by wait() & exit, OpenProcess(ERROR_INVALID_PARAMETER) -> Dead
    let mut observed_dead = false;
    for _ in 0..10 {
        if adapter.verify_process_liveness(dead_pid, Some(my_started)) == ProcessLiveness::Dead {
            observed_dead = true;
            break;
        }
        thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(
        observed_dead,
        "exited child pid must report ProcessLiveness::Dead"
    );
}
