use std::process::Command;

use gantry_app::{PlatformInfo, StorageStatus};
use tempfile::TempDir;

#[test]
fn cli_version_platform_info_and_storage_status_work_with_temp_db() {
    let bin = env!("CARGO_BIN_EXE_gantry");
    let dir = TempDir::new().expect("temp dir");
    let db_path = dir.path().join("cli_smoke.db");

    // 1. gantry --version
    let ver = Command::new(bin)
        .arg("--version")
        .output()
        .expect("run gantry --version");
    assert!(
        ver.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&ver.stderr)
    );
    let ver_out = String::from_utf8_lossy(&ver.stdout);
    assert!(
        ver_out.contains("gantry"),
        "unexpected version output: {ver_out}"
    );

    // 2. gantry --db <path> platform info --json
    let info_out = Command::new(bin)
        .args([
            "--db",
            db_path.to_str().expect("utf8 path"),
            "platform",
            "info",
            "--json",
        ])
        .output()
        .expect("run gantry platform info");
    assert!(
        info_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&info_out.stderr)
    );
    let info: PlatformInfo =
        serde_json::from_slice(&info_out.stdout).expect("parse PlatformInfo JSON");
    assert_eq!(info.product_name, "Gantry Engineering Platform");
    assert_eq!(info.package_prefix, "gantry-");
    assert_eq!(info.canonical_table_count, 20);

    // 3. gantry --db <path> storage status --json
    let status_out = Command::new(bin)
        .args([
            "--db",
            db_path.to_str().expect("utf8 path"),
            "storage",
            "status",
            "--json",
        ])
        .output()
        .expect("run gantry storage status");
    assert!(
        status_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&status_out.stderr)
    );
    let status: StorageStatus =
        serde_json::from_slice(&status_out.stdout).expect("parse StorageStatus JSON");
    assert_eq!(status.journal_mode, "wal");
    assert!(status.foreign_keys_enabled);
    assert!(status.quick_check_ok);
    assert_eq!(status.canonical_tables_present, 20);
    assert!(status.missing_tables.is_empty());
    assert_eq!(status.applied_migrations.len(), 1);
}
