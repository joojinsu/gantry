use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use gantry_adapters::{redact_secrets, LocalGitAdapter, LocalProcessExecutor};
use gantry_app::{AppError, GitPort, ProcessExecutorPort, ProcessRunSpec};
use gantry_domain::{ProcessExecutionStatus, ProjectId};
use tempfile::TempDir;

fn run_git_cmd(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {:?} failed: stdout={} stderr={}",
        args,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn process_executor_captures_output_redacts_secrets_and_enforces_timeout_and_cancel() {
    let tmp = TempDir::new().expect("temp dir");
    let root = tmp.path().to_str().expect("utf8").to_string();
    let exec = LocalProcessExecutor::new();

    // 1. Secret redaction unit check + real process capture
    let masked = redact_secrets(
        "token=supersecret\napi_key=my_key\nkey is sk-proj1234567890\nnormal line\n",
    );
    assert!(!masked.contains("supersecret"));
    assert!(!masked.contains("my_key"));
    assert!(!masked.contains("sk-proj1234567890"));
    assert!(masked.contains("normal line"));

    let (exe_ok, args_ok): (&str, Vec<String>) = if cfg!(windows) {
        (
            "cmd",
            vec![
                "/C".to_string(),
                "echo hello_gantry & echo token=secret_abc_999".to_string(),
            ],
        )
    } else {
        (
            "sh",
            vec![
                "-c".to_string(),
                "echo hello_gantry; echo token=secret_abc_999".to_string(),
            ],
        )
    };
    let streamed = Arc::new(Mutex::new(String::new()));
    let streamed_cb = Arc::clone(&streamed);
    let cancel = Arc::new(AtomicBool::new(false));
    let outcome = exec
        .run_process(
            &ProcessRunSpec {
                executable: exe_ok.to_string(),
                args: args_ok,
                working_dir: root.clone(),
                timeout_secs: 15,
                extra_env: BTreeMap::new(),
            },
            Arc::clone(&cancel),
            Some(Arc::new(move |chunk| {
                if let Ok(mut g) = streamed_cb.lock() {
                    g.push_str(chunk);
                }
            })),
        )
        .expect("run ok process");
    assert_eq!(outcome.status, ProcessExecutionStatus::Succeeded);
    assert_eq!(outcome.exit_code, Some(0));
    assert!(outcome.stdout_redacted.contains("hello_gantry"));
    assert!(!outcome.stdout_redacted.contains("secret_abc_999"));
    assert!(!streamed.lock().unwrap().contains("secret_abc_999"));

    // 2. Non-zero exit -> Failed
    let (exe_fail, args_fail): (&str, Vec<String>) = if cfg!(windows) {
        ("cmd", vec!["/C".to_string(), "exit 7".to_string()])
    } else {
        ("sh", vec!["-c".to_string(), "exit 7".to_string()])
    };
    let fail_out = exec
        .run_process(
            &ProcessRunSpec {
                executable: exe_fail.to_string(),
                args: args_fail,
                working_dir: root.clone(),
                timeout_secs: 15,
                extra_env: BTreeMap::new(),
            },
            Arc::new(AtomicBool::new(false)),
            None,
        )
        .expect("run failing process");
    assert_eq!(fail_out.status, ProcessExecutionStatus::Failed);
    assert_eq!(fail_out.exit_code, Some(7));

    // 3. Timeout kills process tree promptly
    let (exe_sleep, args_sleep): (&str, Vec<String>) = if cfg!(windows) {
        (
            "powershell",
            vec![
                "-NoProfile".to_string(),
                "-Command".to_string(),
                "Start-Sleep -Seconds 20".to_string(),
            ],
        )
    } else {
        ("sleep", vec!["20".to_string()])
    };
    let t0 = Instant::now();
    let timed_out = exec
        .run_process(
            &ProcessRunSpec {
                executable: exe_sleep.to_string(),
                args: args_sleep.clone(),
                working_dir: root.clone(),
                timeout_secs: 1,
                extra_env: BTreeMap::new(),
            },
            Arc::new(AtomicBool::new(false)),
            None,
        )
        .expect("timeout run");
    assert_eq!(timed_out.status, ProcessExecutionStatus::TimedOut);
    assert!(t0.elapsed() < Duration::from_secs(10));

    // 4. Cancellation kills process + spawned child tree promptly (Win32 Job Object)
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let trigger = Arc::clone(&cancel_flag);
    let killer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(350));
        trigger.store(true, Ordering::SeqCst);
    });
    let (exe_tree, args_tree): (&str, Vec<String>) = if cfg!(windows) {
        (
            "cmd",
            vec![
                "/C".to_string(),
                "powershell -NoProfile -Command Start-Sleep 20".to_string(),
            ],
        )
    } else {
        ("sh", vec!["-c".to_string(), "sleep 20".to_string()])
    };
    let t1 = Instant::now();
    let cancelled = exec
        .run_process(
            &ProcessRunSpec {
                executable: exe_tree.to_string(),
                args: args_tree,
                working_dir: root,
                timeout_secs: 30,
                extra_env: BTreeMap::new(),
            },
            cancel_flag,
            None,
        )
        .expect("cancelled run");
    killer.join().expect("join killer");
    assert_eq!(cancelled.status, ProcessExecutionStatus::Cancelled);
    assert!(t1.elapsed() < Duration::from_secs(10));
}

#[test]
fn git_adapter_handles_non_git_explicit_staging_validation_diff_and_local_commit() {
    let git = LocalGitAdapter::new();
    let pid = ProjectId::new();

    // 1. Non-Git directory detection
    let non_git = TempDir::new().expect("non git");
    let non_git_root = non_git.path().to_str().expect("utf8");
    let info = git.inspect_repo(non_git_root).expect("inspect non git");
    assert!(!info.is_git_repo);
    assert_eq!(info.head_sha, "");

    // 2. Real Git repository
    let repo_dir = TempDir::new().expect("repo dir");
    let repo_root = repo_dir.path().to_str().expect("utf8");
    run_git_cmd(repo_dir.path(), &["init"]);
    run_git_cmd(
        repo_dir.path(),
        &["config", "user.email", "dev@example.com"],
    );
    run_git_cmd(repo_dir.path(), &["config", "user.name", "Dev"]);
    fs::create_dir_all(repo_dir.path().join("src")).expect("mkdir src");
    fs::write(
        repo_dir.path().join("src/lib.rs"),
        "pub fn v1() -> i32 { 1 }\n",
    )
    .expect("write");
    run_git_cmd(repo_dir.path(), &["add", "src/lib.rs"]);
    run_git_cmd(repo_dir.path(), &["commit", "-m", "initial"]);

    let repo_info = git.inspect_repo(repo_root).expect("inspect git repo");
    assert!(repo_info.is_git_repo);
    assert!(!repo_info.head_sha.is_empty());

    // Modify file & add extra file
    fs::write(
        repo_dir.path().join("src/lib.rs"),
        "pub fn v1() -> i32 { 2 }\n",
    )
    .expect("modify");
    fs::write(repo_dir.path().join("src/other.rs"), "pub fn extra() {}\n").expect("write other");

    let status = git.status(&pid, repo_root).expect("status");
    assert_eq!(status.entries.len(), 2);

    // 3. Reject wildcards, dots, flags, parent traversal, internal .git paths, and sensitive files
    for forbidden in [
        ".",
        "*",
        "-A",
        "--all",
        "../outside.txt",
        ".git/config",
        ".\\src\\lib.rs",
    ] {
        let err = git
            .stage_files(&pid, repo_root, &[forbidden.to_string()])
            .expect_err(&format!("must reject forbidden path '{forbidden}'"));
        assert!(
            matches!(err, AppError::PolicyViolation { .. }),
            "expected PolicyViolation for '{forbidden}', got {err:?}"
        );
    }
    for sensitive in [
        ".env",
        ".env.local",
        "secrets/.env.prod",
        "certs/private.pem",
        "dev.key",
        ".gantry/.gantry-staging/tmp.txt",
    ] {
        let err = git
            .stage_files(&pid, repo_root, &[sensitive.to_string()])
            .expect_err(&format!("must reject sensitive path '{sensitive}'"));
        assert!(
            matches!(
                err,
                AppError::PolicyViolation { ref rule, .. } if rule == "GIT_STAGE_FORBIDDEN_PATH"
            ),
            "expected GIT_STAGE_FORBIDDEN_PATH for '{sensitive}', got {err:?}"
        );
    }

    // 4. Explicit-path staging stages ONLY selected file
    let (after_stage, staged_diff) = git
        .stage_files(&pid, repo_root, &["src/lib.rs".to_string()])
        .expect("stage explicit file");
    let staged_paths: Vec<&str> = after_stage
        .entries
        .iter()
        .filter(|e| e.staged)
        .map(|e| e.path.as_str())
        .collect();
    assert_eq!(staged_paths, vec!["src/lib.rs"]);
    assert!(staged_diff.staged);
    assert!(staged_diff.diff_text.contains("pub fn v1() -> i32 { 2 }"));
    assert!(staged_diff.diff_digest.starts_with("sha256:"));

    // 5. Commit staged changes locally and verify HEAD advances
    let (_branch, new_head) = git
        .commit_staged(repo_root, "feat: update lib return value")
        .expect("commit staged");
    assert_ne!(new_head, repo_info.head_sha);

    let after_commit = git.status(&pid, repo_root).expect("status after commit");
    assert!(!after_commit.entries.iter().any(|e| e.staged));
    assert!(after_commit
        .entries
        .iter()
        .any(|e| e.path == "src/other.rs"));
}
