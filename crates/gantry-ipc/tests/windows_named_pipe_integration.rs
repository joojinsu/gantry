#[cfg(windows)]
mod win_integration {
    use std::ffi::OsStr;
    use std::io::{BufRead, BufReader, Write};
    use std::os::windows::ffi::OsStrExt;
    use std::process::{Command, Stdio};
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::thread;
    use std::time::{Duration, Instant};

    use gantry_adapters::{
        current_process_started_at_unix_ms, BuiltinToolExecutor, LocalFilesystemAdapter,
        MockAgentProvider, ProfileIdentity, WindowsOsSingletonAdapter,
    };
    use gantry_app::{
        AppError, DaemonConfig, DaemonControlHandle, DaemonMode, DaemonState, DaemonTransportHook,
        OsSingletonPort, OwnedDaemonSession, PlatformApi, PlatformApp, ProjectRecord,
        SingletonAcquireOutcome, StoragePort, SystemClock,
    };
    use gantry_domain::CorrelationId;
    use gantry_ipc::protocol::handshake::{HandshakeAck, HandshakeRequest, IpcCapability};
    use gantry_ipc::protocol::operations::{EngineShutdownAck, IpcWireRequestEnvelope};
    use gantry_ipc::protocol::version::ProtocolVersion;
    use gantry_ipc::{
        classify_overlapped_completion, classify_submission_return, evaluate_teardown_clean,
        read_verified_discovery, windows_pipe, AcceptAndWorkerRegistry, AckIoAdmissionState,
        AckIoSubmissionCoordinator, ConnectSubmitOutcome, IpcActorContext, IpcClientError,
        IpcClientKind, IpcDispatchPhase, IpcErrorCode, IpcLocalErrorCode, IpcOperation,
        IpcResponseEnvelope, IpcShutdownMode, LocalIpcClient, OverlappedCompletionOutcome,
        PipeOverlappedOp, RuntimeDaemonMode, RuntimeMetadata, SessionToken,
        SubmissionReturnClassification, TeardownReport, WindowsNamedPipeTransportHook,
        CURRENT_PROTOCOL_VERSION, MAX_POST_AUTH_FRAME_BYTES, MAX_PRE_AUTH_FRAME_BYTES,
    };
    use gantry_storage::{DatabaseConfig, SqliteStorage};
    use tempfile::TempDir;
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, LocalFree, ERROR_LOCK_VIOLATION, GENERIC_READ, GENERIC_WRITE,
        INVALID_HANDLE_VALUE, WAIT_ABANDONED, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::Security::Authorization::ConvertSecurityDescriptorToStringSecurityDescriptorW;
    use windows_sys::Win32::Security::{
        GetKernelObjectSecurity, DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, LockFileEx, ReadFile, WriteFile, LOCKFILE_EXCLUSIVE_LOCK,
        LOCKFILE_FAIL_IMMEDIATELY, OPEN_EXISTING, SECURITY_ANONYMOUS, SECURITY_SQOS_PRESENT,
    };
    use windows_sys::Win32::System::Pipes::{GetNamedPipeInfo, PIPE_REJECT_REMOTE_CLIENTS};
    use windows_sys::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};

    const HELPER_ENV_DB: &str = "GANTRY_SLICE2_HELPER_DB";
    const HELPER_ENV_ROLE: &str = "GANTRY_SLICE2_HELPER_ROLE";

    fn to_wide_z(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(Some(0)).collect()
    }

    fn boot_real_daemon_in_dir(
        dir: &std::path::Path,
        mode: DaemonMode,
    ) -> (
        OwnedDaemonSession,
        Arc<WindowsNamedPipeTransportHook>,
        ProfileIdentity,
        Arc<AtomicBool>,
    ) {
        let db_path = dir.join("runtime.db");
        let identity = ProfileIdentity::resolve(Some(db_path), None).expect("identity");
        let rt_mode = match mode {
            DaemonMode::Auto => gantry_ipc::RuntimeDaemonMode::Auto,
            DaemonMode::Explicit => gantry_ipc::RuntimeDaemonMode::Explicit,
        };
        let transport = Arc::new(WindowsNamedPipeTransportHook::new(rt_mode).expect("hook"));
        let os_port = Arc::new(WindowsOsSingletonAdapter::new());
        let clock = Arc::new(SystemClock);
        let opened = Arc::new(AtomicBool::new(false));
        let opened_cb = Arc::clone(&opened);

        let session = OwnedDaemonSession::boot_with_hooks(
            DaemonConfig {
                mode,
                drain_poll_ms: 5,
                ..DaemonConfig::default()
            },
            identity.as_ref_dto(),
            std::process::id(),
            current_process_started_at_unix_ms().expect("start ms"),
            os_port,
            Arc::clone(&transport) as Arc<dyn DaemonTransportHook>,
            clock,
            None,
            None,
            None,
            Box::new(move |id| {
                opened_cb.store(true, Ordering::SeqCst);
                let storage = Arc::new(SqliteStorage::open_verified_and_migrate(
                    DatabaseConfig::for_path(id.canonical_db_path.clone()),
                )?);
                let app = Arc::new(PlatformApp::with_runtime(
                    Arc::clone(&storage) as Arc<dyn StoragePort>,
                    Arc::new(LocalFilesystemAdapter::new()),
                    Arc::new(BuiltinToolExecutor::new()),
                    Arc::new(MockAgentProvider::new()),
                ));
                let st_fence = Arc::clone(&storage);
                let attach = Box::new(move |owner: &str, token: i64| {
                    st_fence.attach_singleton_fence(owner, token);
                });
                Ok((storage, app as Arc<dyn PlatformApi>, attach))
            }),
        )
        .expect("boot real daemon session");
        (session, transport, identity, opened)
    }

    #[test]
    fn real_pipe_sddl_security_anonymous_rejection_and_sqos_roundtrip() {
        let tmp = TempDir::new().expect("temp dir");
        let db = tmp.path().join("sddl").join("runtime.db");
        let id = ProfileIdentity::resolve(Some(db), None).expect("id");
        std::fs::create_dir_all(&id.runtime_dir).expect("mkdir");

        // 1. Create Slot 0 pipe and audit kernel DACL SDDL + PIPE_REJECT_REMOTE_CLIENTS flag
        let pipe_slot0 = windows_pipe::create_pipe_instance(&id.pipe_name, true).expect("slot 0");
        let mut needed = 0u32;
        unsafe {
            let _ = GetKernelObjectSecurity(
                pipe_slot0.raw(),
                DACL_SECURITY_INFORMATION | OWNER_SECURITY_INFORMATION,
                null_mut(),
                0,
                &mut needed,
            );
        }
        assert!(needed > 0);
        let mut sd_buf = vec![0u8; needed as usize];
        let ok = unsafe {
            GetKernelObjectSecurity(
                pipe_slot0.raw(),
                DACL_SECURITY_INFORMATION | OWNER_SECURITY_INFORMATION,
                sd_buf.as_mut_ptr() as PSECURITY_DESCRIPTOR,
                needed,
                &mut needed,
            )
        };
        assert_ne!(ok, 0, "GetKernelObjectSecurity must succeed");
        let mut sddl_ptr: *mut u16 = null_mut();
        let ok_str = unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                sd_buf.as_ptr() as PSECURITY_DESCRIPTOR,
                1,
                DACL_SECURITY_INFORMATION | OWNER_SECURITY_INFORMATION,
                &mut sddl_ptr,
                null_mut(),
            )
        };
        assert_ne!(ok_str, 0);
        let mut len = 0usize;
        unsafe {
            while *sddl_ptr.add(len) != 0 {
                len += 1;
            }
        }
        let sddl = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(sddl_ptr, len) });
        unsafe {
            LocalFree(sddl_ptr as _);
        }
        assert!(
            sddl.to_ascii_lowercase()
                .contains(&id.user_sid.to_ascii_lowercase()),
            "pipe kernel DACL SDDL must scope to current user SID ({}) -> got {sddl}",
            id.user_sid
        );

        let mut flags = 0u32;
        assert_ne!(
            unsafe {
                GetNamedPipeInfo(
                    pipe_slot0.raw(),
                    &mut flags,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            },
            0
        );
        assert_ne!(flags & PIPE_REJECT_REMOTE_CLIENTS, 0);

        // 2. FILE_FLAG_FIRST_PIPE_INSTANCE squatting conflict BEFORE SQLite
        let conflict = windows_pipe::create_pipe_instance(&id.pipe_name, true)
            .expect_err("duplicate FILE_FLAG_FIRST_PIPE_INSTANCE must fail closed");
        assert!(matches!(
            conflict,
            AppError::Conflict { ref kind, .. } if kind == "PIPE_ENDPOINT_CONFLICT"
        ));
        drop(pipe_slot0);

        // 3. Boot full daemon hook -> reject SECURITY_ANONYMOUS & wrong tokens -> allow valid CLI client
        let live_dir = tmp.path().join("live");
        let (tx, rx) = std::sync::mpsc::channel();
        let bg = thread::spawn(move || {
            let (mut session, transport, identity, opened) =
                boot_real_daemon_in_dir(&live_dir, DaemonMode::Explicit);
            let ctl = session.control_handle().unwrap();
            tx.send((ctl, transport, identity, opened)).unwrap();
            session.run_until_stopped(None)
        });
        let (ctl, transport, identity, _opened) = rx.recv().unwrap();

        // Wait briefly for Ready
        let deadline = Instant::now() + Duration::from_secs(5);
        while ctl.state() != DaemonState::Ready && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(ctl.state(), DaemonState::Ready);

        // 3a. SECURITY_ANONYMOUS peer must be rejected fail-closed before handshake acceptance
        {
            let wide_pipe = to_wide_z(OsStr::new(&identity.pipe_name));
            let anon = unsafe {
                CreateFileW(
                    wide_pipe.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    null(),
                    OPEN_EXISTING,
                    SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS,
                    null_mut(),
                )
            };
            if anon != INVALID_HANDLE_VALUE && !anon.is_null() {
                let fake_hs = serde_json::json!({
                    "protocol_version": CURRENT_PROTOCOL_VERSION,
                    "profile_hash": identity.profile_hash,
                    "session_token": "0".repeat(64),
                    "client_kind": "cli",
                    "client_version": "0.1.0",
                    "client_id": "anon-probe",
                    "capabilities": ["unary_v1"]
                });
                let body = serde_json::to_vec(&fake_hs).unwrap();
                let mut frame = (body.len() as u32).to_le_bytes().to_vec();
                frame.extend_from_slice(&body);
                let mut wr = 0u32;
                let _ = unsafe {
                    WriteFile(
                        anon,
                        frame.as_ptr(),
                        frame.len() as u32,
                        &mut wr,
                        null_mut(),
                    )
                };
                let mut rbuf = [0u8; 64];
                let mut rr = 0u32;
                let read_ok = unsafe { ReadFile(anon, rbuf.as_mut_ptr(), 64, &mut rr, null_mut()) };
                assert!(
                    read_ok == 0 || rr == 0,
                    "SECURITY_ANONYMOUS peer must not receive HandshakeAck::Accepted"
                );
                unsafe {
                    CloseHandle(anon);
                }
            }
        }

        // 3b. Wrong token rejected cleanly via HandshakeAck::Rejected
        {
            let (meta, _real_tok) = read_verified_discovery(&identity).expect("discovery");
            let wrong_tok = gantry_ipc::SessionToken::parse_hex(&"f".repeat(64)).unwrap();
            let err = match LocalIpcClient::connect_with_discovery(
                meta,
                wrong_tok,
                IpcClientKind::Cli,
                "0.1.0".into(),
                "bad-token".into(),
            ) {
                Ok(_) => panic!("wrong session_token must fail handshake"),
                Err(e) => e,
            };
            assert!(matches!(
                err,
                IpcClientError::SecurityRejected {
                    code: IpcLocalErrorCode::HandshakeRejected
                }
            ));
        }

        // 3c. Valid LocalIpcClient connects, runs RPCs, then triggers EngineShutdown(Drain) + Receipt
        let mut client =
            LocalIpcClient::connect_for_identity(&identity, IpcClientKind::Cli, "0.1.0", "it-cli")
                .expect("valid client connect");
        let list: Vec<ProjectRecord> = client
            .call(
                IpcOperation::ListProjects,
                IpcActorContext::CliUser,
                CorrelationId::new().to_string(),
                None,
                &serde_json::json!({}),
            )
            .expect("list_projects");
        assert!(list.is_empty());

        let ack = client
            .engine_shutdown(
                IpcActorContext::CliUser,
                IpcShutdownMode::Drain { timeout_secs: 5 },
            )
            .expect("engine_shutdown");
        assert!(ack.accepted);
        drop(client);

        assert_eq!(bg.join().unwrap(), DaemonState::Stopped);
        assert_eq!(
            transport.last_teardown_report(),
            Some(TeardownReport::Clean)
        );
    }

    #[test]
    fn slot0_error_pipe_connected_and_real_pipe_overlapped_cancel_classification() {
        let tmp = TempDir::new().expect("temp dir");
        let pipe_name = format!(r"\\.\pipe\gantry-test-slot0-{}", std::process::id());
        let pipe = windows_pipe::create_pipe_instance(&pipe_name, true).expect("slot0");

        // Connect client BEFORE calling ConnectNamedPipe so kernel returns ERROR_PIPE_CONNECTED (535)!
        let client = windows_pipe::open_client_pipe(&pipe_name, Duration::from_secs(2))
            .expect("pre-connect client");

        let mut unsub = windows_pipe::UnsubmittedOverlappedIo::new(
            Arc::clone(&pipe),
            PipeOverlappedOp::ConnectNamedPipe,
            None,
            Vec::new(),
            false,
        )
        .unwrap();
        let outcome = windows_pipe::connect_named_pipe_submit(&mut unsub);
        assert_eq!(outcome, ConnectSubmitOutcome::ConnectedBeforeCall);
        let _ = unsub.reclaim_and_take_buffer();

        // Pending ReadFile cancelled within <= 150 ms -> CancelledConfirmed -> retired cleanly!
        let mut r_unsub = windows_pipe::UnsubmittedOverlappedIo::new(
            Arc::clone(&pipe),
            PipeOverlappedOp::ReadFile,
            None,
            vec![0u8; 64],
            true,
        )
        .unwrap();
        let (ptr, len) = r_unsub.buffer_mut_ptr_and_len();
        let ov = r_unsub.as_submit_overlapped_mut_ptr();
        let mut got = 0u32;
        let res = unsafe { ReadFile(pipe.raw(), ptr, len, &mut got, ov) };
        let err = if res == 0 {
            unsafe { GetLastError() }
        } else {
            0
        };
        assert_eq!(
            classify_submission_return(PipeOverlappedOp::ReadFile, res, err),
            SubmissionReturnClassification::Pending
        );
        let active = windows_pipe::ActiveOverlappedIo::new_non_ack(r_unsub.into_pending(), None);
        let cancel_out =
            windows_pipe::cancel_and_probe_pending(active, PipeOverlappedOp::ReadFile, 150);
        assert_eq!(cancel_out, OverlappedCompletionOutcome::CancelledConfirmed);

        // Close client pipe -> ReadFile & WriteFile hit real Win32 broken/closing pipe terminal error -> TerminalError
        drop(client);
        let mut w_unsub = windows_pipe::UnsubmittedOverlappedIo::new(
            Arc::clone(&pipe),
            PipeOverlappedOp::WriteFile,
            None,
            b"ping".to_vec(),
            false,
        )
        .unwrap();
        let (w_ptr, w_len) = w_unsub.buffer_const_ptr_and_len();
        let w_ov = w_unsub.as_submit_overlapped_mut_ptr();
        let mut wr = 0u32;
        let w_res = unsafe { WriteFile(pipe.raw(), w_ptr, w_len, &mut wr, w_ov) };
        let w_err = if w_res == 0 {
            unsafe { GetLastError() }
        } else {
            0
        };
        assert!(matches!(
            classify_submission_return(PipeOverlappedOp::WriteFile, w_res, w_err),
            SubmissionReturnClassification::TerminalError(_)
        ));
        let _ = classify_overlapped_completion(PipeOverlappedOp::WriteFile, w_res, wr, w_err);
        drop(pipe);
        drop(tmp);
    }

    #[ignore]
    #[test]
    fn slice2_mutex_abandoned_lockfile_helper() {
        let db = std::env::var(HELPER_ENV_DB).expect("HELPER_ENV_DB");
        let role = std::env::var(HELPER_ENV_ROLE).expect("HELPER_ENV_ROLE");
        let id = ProfileIdentity::resolve(Some(std::path::PathBuf::from(db)), None).expect("id");

        if role == "abandon_mutex_keep_lockfile" {
            // Spawn dedicated OS thread so exiting the thread transitions Named Mutex to WAIT_ABANDONED
            // while process keeps the leaked LockFileEx HANDLE alive until stdin EOF!
            let id_ref = id.as_ref_dto();
            let h = thread::spawn(move || {
                let adapter = WindowsOsSingletonAdapter::new();
                match adapter
                    .acquire_profile_singleton(&id_ref, "helper_inst", std::process::id())
                    .expect("helper acquire")
                {
                    SingletonAcquireOutcome::Acquired { guard, .. } => {
                        std::mem::forget(guard);
                    }
                    SingletonAcquireOutcome::AlreadyHeldByLiveDaemon => {
                        panic!("helper unexpectedly contended");
                    }
                }
            });
            h.join().expect("mutex owner thread exited cleanly");
            println!("HELPER_READY");
            let _ = std::io::stdout().flush();
            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);
        }
    }

    #[test]
    fn deterministic_mutex_abandoned_to_wait_object_0_lockfile_exclusion_fixture() {
        let tmp = TempDir::new().expect("temp dir");
        let exe = std::env::current_exe().expect("current_exe");

        // Sub-test A: Direct Win32 WaitForSingleObject confirms WAIT_ABANDONED when helper owner thread exits
        {
            let db = tmp.path().join("probe_direct").join("runtime.db");
            let id = ProfileIdentity::resolve(Some(db.clone()), None).expect("id");
            let mut child = Command::new(&exe)
                .args([
                    "--exact",
                    "win_integration::slice2_mutex_abandoned_lockfile_helper",
                    "--ignored",
                    "--nocapture",
                ])
                .env(HELPER_ENV_DB, &db)
                .env(HELPER_ENV_ROLE, "abandon_mutex_keep_lockfile")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .expect("spawn helper A");

            let mut stdout = BufReader::new(child.stdout.take().unwrap());
            let mut ready = String::new();
            loop {
                ready.clear();
                let n = stdout.read_line(&mut ready).unwrap();
                assert!(n > 0, "helper exited before HELPER_READY");
                if ready.trim() == "HELPER_READY" {
                    break;
                }
            }

            let wide_m = to_wide_z(OsStr::new(&id.mutex_name));
            let m = unsafe { CreateMutexW(null(), 0, wide_m.as_ptr()) };
            assert!(!m.is_null());
            let w1 = unsafe { WaitForSingleObject(m, 0) };
            assert_eq!(
                w1, WAIT_ABANDONED,
                "first Win32 Mutex probe after owner thread termination must see WAIT_ABANDONED"
            );
            // ReleaseMutex restores normal state; verify LockFileEx fails with ERROR_LOCK_VIOLATION!
            let wide_l = to_wide_z(id.lock_file_path.as_os_str());
            let fh = unsafe {
                CreateFileW(
                    wide_l.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ
                        | windows_sys::Win32::Storage::FileSystem::FILE_SHARE_WRITE,
                    null(),
                    OPEN_EXISTING,
                    0,
                    null_mut(),
                )
            };
            assert_ne!(fh, INVALID_HANDLE_VALUE);
            let mut ov = unsafe { std::mem::zeroed() };
            let lock_ok = unsafe {
                LockFileEx(
                    fh,
                    LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                    0,
                    1,
                    0,
                    &mut ov,
                )
            };
            assert_eq!(lock_ok, 0);
            assert_eq!(
                unsafe { GetLastError() },
                ERROR_LOCK_VIOLATION,
                "LockFileExHeld must remain final exclusion gate while Mutex was WAIT_ABANDONED"
            );
            unsafe {
                CloseHandle(fh);
                ReleaseMutex(m);
                CloseHandle(m);
            }

            // Repeated probe sees WAIT_OBJECT_0!
            let m2 = unsafe { CreateMutexW(null(), 0, wide_m.as_ptr()) };
            let w2 = unsafe { WaitForSingleObject(m2, 0) };
            assert_eq!(w2, WAIT_OBJECT_0);
            unsafe {
                ReleaseMutex(m2);
                CloseHandle(m2);
            }

            drop(child.stdin.take());
            assert!(child.wait().unwrap().success());
        }

        // Sub-test B: Production WindowsOsSingletonAdapter + OwnedDaemonSession::boot_with_hooks
        // consumes WAIT_ABANDONED on Probe 1 -> ERROR_LOCK_VIOLATION -> release_mutex_on_abort ->
        // WAIT_OBJECT_0 on Probe 2 -> LockFileExHeld aborts BEFORE Step 6 SQLite -> WAIT_OBJECT_0 Recovery!
        {
            let db = tmp.path().join("probe_prod").join("runtime.db");
            let id = ProfileIdentity::resolve(Some(db.clone()), None).expect("id");
            let mut child = Command::new(&exe)
                .args([
                    "--exact",
                    "win_integration::slice2_mutex_abandoned_lockfile_helper",
                    "--ignored",
                    "--nocapture",
                ])
                .env(HELPER_ENV_DB, &db)
                .env(HELPER_ENV_ROLE, "abandon_mutex_keep_lockfile")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .expect("spawn helper B");

            let mut stdout = BufReader::new(child.stdout.take().unwrap());
            let mut ready = String::new();
            loop {
                ready.clear();
                assert!(stdout.read_line(&mut ready).unwrap() > 0);
                if ready.trim() == "HELPER_READY" {
                    break;
                }
            }

            // Probe 1: OwnedDaemonSession::boot_with_hooks consumes WAIT_ABANDONED at Gate 1,
            // hits LockFileExHeld at Gate 2, calls release_mutex_on_abort, and aborts BEFORE Step 6!
            let open_called = Arc::new(AtomicBool::new(false));
            let open_cb = Arc::clone(&open_called);
            let boot1 = OwnedDaemonSession::boot_with_hooks(
                DaemonConfig::default(),
                id.as_ref_dto(),
                std::process::id(),
                current_process_started_at_unix_ms().unwrap(),
                Arc::new(WindowsOsSingletonAdapter::new()),
                Arc::new(gantry_app::NoopTransportHook),
                Arc::new(SystemClock),
                None,
                None,
                None,
                Box::new(move |_| {
                    open_cb.store(true, Ordering::SeqCst);
                    unreachable!("SQLite Step 6 must NEVER run while LockFileExHeld is held")
                }),
            );
            let fail1 = boot1.err().expect("Probe 1 must fail closed");
            assert_eq!(fail1.state, DaemonState::Stopped);
            assert!(matches!(
                fail1.error,
                AppError::Conflict { ref kind, .. } if kind == "SINGLETON_ALREADY_HELD"
            ));
            assert!(!open_called.load(Ordering::SeqCst));

            // Probe 2 (repeated while helper keeps LockFileEx): Mutex MUST now be WAIT_OBJECT_0 (0)!
            let wide_m = to_wide_z(OsStr::new(&id.mutex_name));
            let m2 = unsafe { CreateMutexW(null(), 0, wide_m.as_ptr()) };
            assert_eq!(
                unsafe { WaitForSingleObject(m2, 0) },
                WAIT_OBJECT_0,
                "repeated Mutex probe must observe WAIT_OBJECT_0 after Probe 1 restored Mutex"
            );
            unsafe {
                ReleaseMutex(m2);
                CloseHandle(m2);
            }
            let boot2 = OwnedDaemonSession::boot_with_hooks(
                DaemonConfig::default(),
                id.as_ref_dto(),
                std::process::id(),
                current_process_started_at_unix_ms().unwrap(),
                Arc::new(WindowsOsSingletonAdapter::new()),
                Arc::new(gantry_app::NoopTransportHook),
                Arc::new(SystemClock),
                None,
                None,
                None,
                Box::new(|_| unreachable!("SQLite Step 6 must NEVER run on repeated probe")),
            );
            assert!(boot2.is_err());

            // Helper exits -> OS unlocks LockFileEx -> Probe 3 acquires cleanly with prior_abandoned_crash == false!
            drop(child.stdin.take());
            assert!(child.wait().unwrap().success());

            let adapter = WindowsOsSingletonAdapter::new();
            match adapter
                .acquire_profile_singleton(&id.as_ref_dto(), "recovery", std::process::id())
                .expect("post-helper probe")
            {
                SingletonAcquireOutcome::Acquired {
                    guard,
                    prior_abandoned_crash,
                } => {
                    assert!(!prior_abandoned_crash);
                    guard.release().expect("clean release");
                }
                SingletonAcquireOutcome::AlreadyHeldByLiveDaemon => {
                    panic!("expected recovery acquire after helper exit");
                }
            }
        }
    }

    enum MockShutdownServerBehavior {
        DisconnectAfterAck,
        DisconnectBeforeAck,
    }

    fn spawn_mock_shutdown_pipe_server(
        pipe_name: String,
        meta: RuntimeMetadata,
        expected_token: SessionToken,
        behavior: MockShutdownServerBehavior,
    ) -> thread::JoinHandle<()> {
        let pipe = windows_pipe::create_pipe_instance(&pipe_name, true).expect("mock pipe slot0");
        thread::spawn(move || {
            let mut conn_unsub = windows_pipe::UnsubmittedOverlappedIo::new(
                Arc::clone(&pipe),
                PipeOverlappedOp::ConnectNamedPipe,
                None,
                Vec::new(),
                false,
            )
            .unwrap();
            match windows_pipe::connect_named_pipe_submit(&mut conn_unsub) {
                ConnectSubmitOutcome::ConnectedImmediate
                | ConnectSubmitOutcome::ConnectedBeforeCall => {
                    let _ = conn_unsub.reclaim_and_take_buffer();
                }
                ConnectSubmitOutcome::Pending => {
                    let stop_ev = windows_pipe::StopEventHandle::new_manual_reset().unwrap();
                    let active = windows_pipe::ActiveOverlappedIo::new_non_ack(
                        conn_unsub.into_pending(),
                        None,
                    );
                    let accepted = windows_pipe::wait_pending_connect_named_pipe(
                        active,
                        &stop_ev,
                        Some(Instant::now() + Duration::from_secs(5)),
                    )
                    .expect("mock wait_pending_connect_named_pipe");
                    assert!(accepted);
                }
                ConnectSubmitOutcome::SubmitFailed(e) => {
                    panic!("mock ConnectNamedPipe failed: {e}")
                }
            }

            let hs_bytes = windows_pipe::read_frame_overlapped(
                &pipe,
                MAX_PRE_AUTH_FRAME_BYTES,
                Duration::from_secs(5),
                None,
                None,
            )
            .expect("mock read handshake");
            let hs: HandshakeRequest =
                serde_json::from_slice(&hs_bytes).expect("parse mock handshake");
            assert_eq!(hs.profile_hash, meta.profile_hash);
            assert!(hs.session_token.constant_time_eq(&expected_token));

            let ack = HandshakeAck::Accepted {
                negotiated_version: CURRENT_PROTOCOL_VERSION,
                daemon_instance_id: meta.instance_id.clone(),
                profile_hash: meta.profile_hash.clone(),
                daemon_state: gantry_ipc::protocol::handshake::IpcDaemonState::Ready,
                latest_event_seq: 0,
                max_frame_size: MAX_POST_AUTH_FRAME_BYTES as u32,
                supported_capabilities: vec![IpcCapability::UnaryV1],
            };
            let ack_bytes = serde_json::to_vec(&ack).unwrap();
            windows_pipe::write_frame_overlapped(
                &pipe,
                &ack_bytes,
                MAX_PRE_AUTH_FRAME_BYTES,
                Duration::from_secs(5),
                None,
                None,
            )
            .expect("mock write handshake ack");

            let req_bytes = windows_pipe::read_frame_overlapped(
                &pipe,
                MAX_POST_AUTH_FRAME_BYTES,
                Duration::from_secs(5),
                None,
                None,
            )
            .expect("mock read EngineShutdown request");
            let wire: IpcWireRequestEnvelope =
                serde_json::from_slice(&req_bytes).expect("parse wire request");
            assert_eq!(wire.operation, "engine_shutdown");

            if matches!(behavior, MockShutdownServerBehavior::DisconnectAfterAck) {
                let payload = EngineShutdownAck {
                    accepted: true,
                    shutdown_phase: "draining".into(),
                };
                let resp = IpcResponseEnvelope::ok(
                    wire.request_id,
                    wire.correlation_id,
                    serde_json::to_value(payload).unwrap(),
                );
                let resp_bytes = serde_json::to_vec(&resp).unwrap();
                windows_pipe::write_frame_overlapped(
                    &pipe,
                    &resp_bytes,
                    MAX_POST_AUTH_FRAME_BYTES,
                    Duration::from_secs(5),
                    None,
                    None,
                )
                .expect("mock write EngineShutdownAck");
                // Drop pipe handle (`CloseHandle`) without calling `DisconnectNamedPipe`, so
                // kernel preserves the buffered ACK bytes while closing server before reading receipt.
                drop(pipe);
            } else {
                windows_pipe::disconnect_pipe_best_effort(&pipe);
            }
        })
    }

    #[test]
    fn reparse_point_discovery_rejection_and_shutdown_receipt_disconnect_behaviors() {
        let tmp = TempDir::new().expect("temp dir");
        // 1. Reparse-point rejection for ProfileIdentity and read_verified_discovery without deleting stale files
        let real_dir = tmp.path().join("real_rt");
        let junction_dir = tmp.path().join("junc_rt");
        std::fs::create_dir_all(&real_dir).expect("mkdir");
        let mk = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&junction_dir)
            .arg(&real_dir)
            .output()
            .expect("mklink");
        assert!(mk.status.success(), "mklink failed: {:?}", mk);

        let fake_id_err =
            ProfileIdentity::compute_test_override_or_from_db(&junction_dir.join("runtime.db"))
                .expect_err("junction DB path must fail closed");
        assert!(
            matches!(
                fake_id_err,
                AppError::PolicyViolation { ref rule, .. } if rule == "SYMLINK_REPARSE_ESCAPE"
            ),
            "expected SYMLINK_REPARSE_ESCAPE, got: {fake_id_err:?}"
        );

        let base_id = ProfileIdentity::compute_test_override_or_from_db(
            &tmp.path().join("legit_profile").join("runtime.db"),
        )
        .expect("legit identity");

        // AUD-S2-05: absent runtime_dir must fail RuntimeMetadataInvalid WITHOUT creating the dir.
        let missing_rt = tmp.path().join("nonexistent_runtime_dir");
        let mut missing_id = base_id.clone();
        missing_id.runtime_dir = missing_rt.clone();
        let miss_err = read_verified_discovery(&missing_id)
            .expect_err("absent runtime_dir must fail discovery");
        assert!(matches!(
            miss_err,
            IpcClientError::TransportBeforeDispatch {
                code: IpcLocalErrorCode::RuntimeMetadataInvalid,
                retryable: false
            }
        ));
        assert!(
            !missing_rt.exists(),
            "read_verified_discovery must never create an absent runtime_dir"
        );

        // Reparse runtime_dir with stale .runtime.json & .token must fail closed AND keep stale files intact.
        let stale_meta_path =
            real_dir.join(format!("engine-{}.runtime.json", base_id.profile_hash));
        let stale_token_path = real_dir.join(format!("engine-{}.token", base_id.profile_hash));
        std::fs::write(&stale_meta_path, b"{}").expect("write stale meta");
        std::fs::write(&stale_token_path, &"a".repeat(64)).expect("write stale token");

        let mut junc_id = base_id.clone();
        junc_id.runtime_dir = junction_dir.clone();
        let junc_err = read_verified_discovery(&junc_id)
            .expect_err("junction runtime_dir must fail discovery");
        assert!(matches!(
            junc_err,
            IpcClientError::TransportBeforeDispatch {
                code: IpcLocalErrorCode::RuntimeMetadataInvalid,
                retryable: false
            }
        ));
        assert!(
            stale_meta_path.exists() && stale_token_path.exists(),
            "read_verified_discovery must never delete stale discovery artifacts on reparse rejection"
        );

        // 2. Post-ACK disconnect preserves Ok(ack); Pre-ACK disconnect fails with DispatchedOutcomeUnknown
        let started_ms = current_process_started_at_unix_ms().unwrap();
        let post_pipe = format!(r"\\.\pipe\gantry-test-postack-{}", std::process::id());
        let post_meta = RuntimeMetadata {
            schema_version: 1,
            protocol_version: CURRENT_PROTOCOL_VERSION,
            profile_hash: base_id.profile_hash.clone(),
            instance_id: "inst-post".into(),
            pipe_name: post_pipe.clone(),
            token_file_name: format!("engine-{}.token", base_id.profile_hash),
            pid: std::process::id(),
            started_at_unix_ms: started_ms,
            mode: RuntimeDaemonMode::Explicit,
            ready_at_utc: "2026-12-04T00:00:00Z".into(),
        };
        let tok_post = SessionToken::generate().expect("token");
        let tok_post_hex = tok_post
            .with_hex_str(|s| Ok::<_, gantry_ipc::IpcFoundationError>(s.to_string()))
            .unwrap();
        let post_srv = spawn_mock_shutdown_pipe_server(
            post_pipe,
            post_meta.clone(),
            SessionToken::parse_hex(&tok_post_hex).unwrap(),
            MockShutdownServerBehavior::DisconnectAfterAck,
        );
        let mut cli_post = LocalIpcClient::connect_with_discovery(
            post_meta,
            SessionToken::parse_hex(&tok_post_hex).unwrap(),
            IpcClientKind::Cli,
            "0.1.0".into(),
            "post-ack-cli".into(),
        )
        .expect("connect mock post-ack");
        let post_ack = cli_post
            .engine_shutdown(IpcActorContext::CliUser, IpcShutdownMode::RefuseIfBusy)
            .expect("post-ACK receipt disconnect must still return Ok(ack)");
        assert!(post_ack.accepted);
        drop(cli_post);
        post_srv.join().expect("mock post server join");

        let pre_pipe = format!(r"\\.\pipe\gantry-test-preack-{}", std::process::id());
        let pre_meta = RuntimeMetadata {
            schema_version: 1,
            protocol_version: CURRENT_PROTOCOL_VERSION,
            profile_hash: base_id.profile_hash.clone(),
            instance_id: "inst-pre".into(),
            pipe_name: pre_pipe.clone(),
            token_file_name: format!("engine-{}.token", base_id.profile_hash),
            pid: std::process::id(),
            started_at_unix_ms: started_ms,
            mode: RuntimeDaemonMode::Explicit,
            ready_at_utc: "2026-12-04T00:00:00Z".into(),
        };
        let tok_pre = SessionToken::generate().unwrap();
        let tok_pre_hex = tok_pre
            .with_hex_str(|s| Ok::<_, gantry_ipc::IpcFoundationError>(s.to_string()))
            .unwrap();
        let pre_srv = spawn_mock_shutdown_pipe_server(
            pre_pipe,
            pre_meta.clone(),
            SessionToken::parse_hex(&tok_pre_hex).unwrap(),
            MockShutdownServerBehavior::DisconnectBeforeAck,
        );
        let mut cli_pre = LocalIpcClient::connect_with_discovery(
            pre_meta,
            SessionToken::parse_hex(&tok_pre_hex).unwrap(),
            IpcClientKind::Cli,
            "0.1.0".into(),
            "pre-ack-cli".into(),
        )
        .expect("connect mock pre-ack");
        let pre_err = match cli_pre
            .engine_shutdown(IpcActorContext::CliUser, IpcShutdownMode::RefuseIfBusy)
        {
            Ok(unexpected) => panic!("pre-ACK disconnect must fail closed, got {unexpected:?}"),
            Err(e) => e,
        };
        assert_eq!(pre_err.phase(), IpcDispatchPhase::DispatchedOutcomeUnknown);
        assert!(pre_err.outcome_unknown());
        assert!(matches!(
            pre_err,
            IpcClientError::TransportAfterDispatch {
                code: IpcLocalErrorCode::PipeDisconnectedAfterDispatch,
                ..
            }
        ));
        drop(cli_pre);
        pre_srv.join().expect("mock pre server join");

        // 3. Live daemon: AUD-S2-01 header checks on EngineShutdown + Drain -> ResumeReady rollback
        let live_dir = tmp.path().join("live_rollback");
        let (tx, rx) = std::sync::mpsc::channel();
        let bg = thread::spawn(move || {
            let (mut session, transport, identity, _opened) =
                boot_real_daemon_in_dir(&live_dir, DaemonMode::Explicit);
            let ctl = session.control_handle().unwrap();
            tx.send((ctl, transport, identity)).unwrap();
            session.run_until_stopped(None)
        });
        let (ctl, transport, identity) = rx.recv().unwrap();
        let ready_deadline = Instant::now() + Duration::from_secs(5);
        while ctl.state() != DaemonState::Ready && Instant::now() < ready_deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(ctl.state(), DaemonState::Ready);

        // 3a. AUD-S2-01: Invalid protocol_version / CorrelationId on EngineShutdown fail closed without triggering shutdown
        let (meta_live, tok_live) = read_verified_discovery(&identity).expect("live discovery");
        let send_raw_shutdown = |ver: ProtocolVersion, corr: &str| -> IpcResponseEnvelope {
            let raw_pipe =
                windows_pipe::open_client_pipe(&meta_live.pipe_name, Duration::from_secs(2))
                    .expect("raw connect");
            let hs = HandshakeRequest {
                protocol_version: CURRENT_PROTOCOL_VERSION,
                profile_hash: meta_live.profile_hash.clone(),
                session_token: SessionToken::parse_hex(
                    tok_live
                        .with_hex_str(|s| Ok::<_, gantry_ipc::IpcFoundationError>(s.to_string()))
                        .unwrap()
                        .as_str(),
                )
                .unwrap(),
                client_kind: IpcClientKind::Cli,
                client_version: "0.1.0".into(),
                client_id: "raw-aud-s2-01".into(),
                capabilities: vec![IpcCapability::UnaryV1.as_str().to_string()],
            };
            windows_pipe::write_frame_overlapped(
                &raw_pipe,
                &serde_json::to_vec(&hs).unwrap(),
                MAX_PRE_AUTH_FRAME_BYTES,
                Duration::from_secs(2),
                None,
                None,
            )
            .unwrap();
            let _hs_ack = windows_pipe::read_frame_overlapped(
                &raw_pipe,
                MAX_PRE_AUTH_FRAME_BYTES,
                Duration::from_secs(2),
                None,
                None,
            )
            .unwrap();
            let bad_wire = IpcWireRequestEnvelope {
                protocol_version: ver,
                request_id: "req-bad-shutdown".into(),
                correlation_id: corr.into(),
                idempotency_key: None,
                actor: IpcActorContext::CliUser,
                operation: "engine_shutdown".into(),
                payload: serde_json::json!({ "mode": "refuse_if_busy" }),
            };
            windows_pipe::write_frame_overlapped(
                &raw_pipe,
                &serde_json::to_vec(&bad_wire).unwrap(),
                MAX_POST_AUTH_FRAME_BYTES,
                Duration::from_secs(2),
                None,
                None,
            )
            .unwrap();
            let resp_bytes = windows_pipe::read_frame_overlapped(
                &raw_pipe,
                MAX_POST_AUTH_FRAME_BYTES,
                Duration::from_secs(2),
                None,
                None,
            )
            .unwrap();
            serde_json::from_slice(&resp_bytes).unwrap()
        };

        let r_bad_ver = send_raw_shutdown(
            ProtocolVersion {
                major: 99,
                minor: 0,
            },
            &CorrelationId::new().to_string(),
        );
        assert!(!r_bad_ver.ok);
        assert_eq!(
            r_bad_ver.error.as_ref().unwrap().code,
            IpcErrorCode::IpcProtocolVersionMismatch
        );

        let r_bad_corr = send_raw_shutdown(CURRENT_PROTOCOL_VERSION, "bad corr id");
        assert!(!r_bad_corr.ok);
        assert_eq!(
            r_bad_corr.error.as_ref().unwrap().code,
            IpcErrorCode::IpcMalformedFrame
        );
        assert_eq!(ctl.state(), DaemonState::Ready);

        // 3b. Live Drain -> ResumeReady while WorkAdmissionGuard is held
        let held_work = ctl.try_admit_work().expect("admit blocking work");
        let mut cli_drain = LocalIpcClient::connect_for_identity(
            &identity,
            IpcClientKind::Cli,
            "0.1.0",
            "drain-rollback-cli",
        )
        .expect("connect drain client");
        let drain_ack = cli_drain
            .engine_shutdown(
                IpcActorContext::CliUser,
                IpcShutdownMode::Drain { timeout_secs: 1 },
            )
            .expect("Drain ack");
        assert!(drain_ack.accepted);
        drop(cli_drain);

        let mut saw_draining = false;
        let rb_deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < rb_deadline {
            let st = ctl.state();
            if st == DaemonState::Draining {
                saw_draining = true;
            } else if st == DaemonState::Ready && saw_draining {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            ctl.state(),
            DaemonState::Ready,
            "Drain expiration with held work must roll back cleanly to Ready"
        );
        drop(held_work);

        let mut cli_after = LocalIpcClient::connect_for_identity(
            &identity,
            IpcClientKind::Cli,
            "0.1.0",
            "post-rollback-cli",
        )
        .expect("connect after rollback");
        let ping = cli_after
            .engine_ping(IpcActorContext::CliUser)
            .expect("ping after rollback");
        assert_eq!(
            ping.daemon_state,
            gantry_ipc::protocol::handshake::IpcDaemonState::Ready
        );
        let stop_ack = cli_after
            .engine_shutdown(IpcActorContext::CliUser, IpcShutdownMode::RefuseIfBusy)
            .expect("clean RefuseIfBusy");
        assert!(stop_ack.accepted);
        drop(cli_after);

        assert_eq!(bg.join().unwrap(), DaemonState::Stopped);
        assert_eq!(
            transport.last_teardown_report(),
            Some(TeardownReport::Clean)
        );

        let rep = evaluate_teardown_clean(
            AcceptAndWorkerRegistry::new().snapshot(),
            AckIoAdmissionState::new().seal_and_snapshot(),
            &AckIoSubmissionCoordinator::new().seal_submissions_and_snapshot(),
            0,
            true,
            false,
        );
        assert_eq!(rep, TeardownReport::Incomplete);
    }

    trait ProfileIdentityTestExt {
        fn compute_test_override_or_from_db(
            db_path: &std::path::Path,
        ) -> Result<ProfileIdentity, AppError>;
    }

    impl ProfileIdentityTestExt for ProfileIdentity {
        fn compute_test_override_or_from_db(
            db_path: &std::path::Path,
        ) -> Result<ProfileIdentity, AppError> {
            ProfileIdentity::resolve(Some(db_path.to_path_buf()), None)
        }
    }
}
