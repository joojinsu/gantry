use std::fs;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Barrier};
use std::thread;

use gantry_adapters::{current_process_started_at_unix_ms, ProfileIdentity};
use gantry_app::{StoragePort, SINGLETON_LOCK_KEY};
use gantry_domain::UtcTimestamp;
use gantry_storage::{DatabaseConfig, SqliteStorage};
use rusqlite::params;
use serde_json::Value;
use tempfile::TempDir;

fn daemon_exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_gantry-daemon"))
}

fn spawn_daemon(db_path: &std::path::Path) -> Child {
    let mut cmd = Command::new(daemon_exe());
    cmd.arg("--db")
        .arg(db_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }

    cmd.spawn().expect("spawn gantry-daemon")
}

fn wait_for_ready_json(child: &mut Child) -> Value {
    let stdout = child.stdout.take().expect("daemon stdout");
    let reader = BufReader::new(stdout);
    for line in reader.lines().map_while(Result::ok) {
        if let Ok(v) = serde_json::from_str::<Value>(&line) {
            if v.get("event").and_then(|e| e.as_str()) == Some("daemon_ready") {
                return v;
            }
        }
    }
    let _ = child.kill();
    let status = child.wait().expect("wait failed daemon");
    let mut err_buf = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        use std::io::Read;
        let _ = stderr.read_to_string(&mut err_buf);
    }
    panic!("daemon exited before emitting daemon_ready. status={status:?}, stderr={err_buf}");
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
        let barrier = Arc::new(Barrier::new(4));
        let mut handles = Vec::new();
        for _ in 0..4 {
            let db_c = db.clone();
            let bar_c = Arc::clone(&barrier);
            handles.push(thread::spawn(move || {
                bar_c.wait();
                let mut child = spawn_daemon(&db_c);
                let stdout = child.stdout.take().unwrap();
                let mut reader = BufReader::new(stdout);
                let mut line = String::new();
                let _ = reader.read_line(&mut line);
                if let Ok(v) = serde_json::from_str::<Value>(&line) {
                    if v.get("event").and_then(|e| e.as_str()) == Some("daemon_ready") {
                        return (true, Some(child), v);
                    }
                }
                let status = child.wait().expect("wait loser");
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
        winner.kill().expect("kill winner");
        let _ = winner.wait();

        let mut restarted = spawn_daemon(&db);
        let ready2 = wait_for_ready_json(&mut restarted);
        assert_eq!(ready2["fencing_token"], 2);

        // H08: Graceful shutdown via CTRL_BREAK_EVENT -> exit 0 -> clean restart gives token 3
        send_ctrl_break(restarted.id());
        let status = restarted.wait().expect("wait ctrl-break exit");
        assert!(
            status.success(),
            "ctrl-break shutdown exited with {status:?}"
        );

        let st = SqliteStorage::open_and_migrate(DatabaseConfig::for_path(db.clone())).unwrap();
        let row = st
            .get_execution_lock_info(SINGLETON_LOCK_KEY)
            .unwrap()
            .expect("singleton row preserved");
        assert!(row.owner_id.starts_with("released:"));
        assert_eq!(row.fencing_token, 2);

        let mut third = spawn_daemon(&db);
        let ready3 = wait_for_ready_json(&mut third);
        assert_eq!(ready3["fencing_token"], 3);
        send_ctrl_break(third.id());
        assert!(third.wait().unwrap().success());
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
        let child = spawn_daemon(&db);
        let out = child.wait_with_output().unwrap();
        assert!(
            !out.status.success(),
            "takeover against live PID must fail closed"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("SINGLETON_OWNER_ALIVE"), "stderr: {stderr}");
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
        let child = spawn_daemon(&db);
        let out = child.wait_with_output().unwrap();
        assert!(
            !out.status.success(),
            "uncertain PID takeover must fail closed"
        );
    }

    // H06: Two isolated --db profiles coexist simultaneously
    {
        let db1 = tmp.path().join("h06_a").join("runtime.db");
        let db2 = tmp.path().join("h06_b").join("runtime.db");
        let mut d1 = spawn_daemon(&db1);
        let mut d2 = spawn_daemon(&db2);
        let r1 = wait_for_ready_json(&mut d1);
        let r2 = wait_for_ready_json(&mut d2);
        assert_ne!(r1["profile_hash"], r2["profile_hash"]);
        assert_eq!(r1["fencing_token"], 1);
        assert_eq!(r2["fencing_token"], 1);
        send_ctrl_break(d1.id());
        send_ctrl_break(d2.id());
        assert!(d1.wait().unwrap().success());
        assert!(d2.wait().unwrap().success());
    }
}
