//! Process-level start-up tests for `serve` and `drain`.

mod common;

use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use common::{bin, run_bin};
use tempfile::TempDir;

const TIMEOUT: Duration = Duration::from_secs(10);
const ADMIN: &str = "startup-admin-value";
const SECRET: &str = "startup-secret-value";

fn spawn_serve(envs: &[(&str, &str)]) -> Child {
    Command::new(bin())
        .arg("serve")
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .envs(envs.iter().copied())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn serve")
}

/// Kills `child` when dropped, so a failed assertion never leaks a server.
struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn schema_ready(path: &Path) -> bool {
    if !path.exists() {
        return false;
    }
    let Ok(conn) = rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else {
        return false;
    };
    let version: rusqlite::Result<i64> =
        conn.pragma_query_value(None, "user_version", |row| row.get(0));
    if !matches!(version, Ok(1)) {
        return false;
    }
    let tables: rusqlite::Result<i64> = conn.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name IN ('events', 'daily_city_counts')",
        [],
        |row| row.get(0),
    );
    matches!(tables, Ok(2))
}

/// Waits up to [`TIMEOUT`] for `child` to exit; returns its exit code and stderr.
fn wait_exit(mut child: Child) -> (Option<i32>, String) {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(status) = child.try_wait().expect("try_wait") {
            let mut stderr = String::new();
            child
                .stderr
                .take()
                .unwrap()
                .read_to_string(&mut stderr)
                .unwrap();
            return (status.code(), stderr);
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("process did not exit within {TIMEOUT:?}");
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

// AC-1
#[test]
fn serve_creates_the_database_from_empty() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("new.db");
    assert!(!path.exists());
    let child = KillOnDrop(spawn_serve(&[
        ("PORT", "0"),
        ("RALLY_DB_PATH", path.to_str().unwrap()),
        ("RALLY_ADMIN_TOKEN", ADMIN),
        ("RALLY_WEBHOOK_SECRET", SECRET),
    ]));
    let deadline = Instant::now() + TIMEOUT;
    while !schema_ready(&path) {
        assert!(Instant::now() < deadline, "database not created within {TIMEOUT:?}");
        std::thread::sleep(Duration::from_millis(25));
    }
    drop(child);
}

// AC-9
#[test]
fn serve_without_secrets_fails_closed() {
    for missing in ["RALLY_ADMIN_TOKEN", "RALLY_WEBHOOK_SECRET"] {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("never.db");
        let all = [
            ("PORT", "0"),
            ("RALLY_DB_PATH", path.to_str().unwrap()),
            ("RALLY_ADMIN_TOKEN", ADMIN),
            ("RALLY_WEBHOOK_SECRET", SECRET),
        ];
        let envs: Vec<(&str, &str)> = all.into_iter().filter(|(k, _)| *k != missing).collect();
        let (code, stderr) = wait_exit(spawn_serve(&envs));
        assert_ne!(code, Some(0), "missing {missing}");
        assert!(code.is_some(), "missing {missing}: killed by a signal");
        assert!(!path.exists(), "missing {missing}: database file was created");
        assert!(stderr.contains(missing), "stderr names the setting: {stderr}");
        for value in [ADMIN, SECRET, path.to_str().unwrap()] {
            assert!(!stderr.contains(value), "stderr leaked a setting value: {stderr}");
        }
    }
}

#[test]
fn serve_with_invalid_settings_exits_one() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("never.db");
    let db = path.to_str().unwrap();
    for (name, value) in [("PORT", "abc"), ("RALLY_NOW", "not-a-time"), ("RALLY_ADMIN_TOKEN", "has space")] {
        let mut envs = vec![
            ("RALLY_DB_PATH", db),
            ("RALLY_ADMIN_TOKEN", ADMIN),
            ("RALLY_WEBHOOK_SECRET", SECRET),
        ];
        envs.retain(|(k, _)| *k != name);
        envs.push((name, value));
        let (code, stderr) = wait_exit(spawn_serve(&envs));
        assert_eq!(code, Some(1), "{name}={value}");
        assert!(stderr.contains(name));
        assert!(!stderr.contains(value), "stderr leaked {name}'s value: {stderr}");
        assert!(!path.exists());
    }
}

#[test]
fn serve_with_a_newer_schema_exits_one_before_binding() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("newer.db");
    rusqlite::Connection::open(&path)
        .unwrap()
        .pragma_update(None, "user_version", 2)
        .unwrap();
    let (code, _) = wait_exit(spawn_serve(&[
        ("PORT", "0"),
        ("RALLY_DB_PATH", path.to_str().unwrap()),
        ("RALLY_ADMIN_TOKEN", ADMIN),
        ("RALLY_WEBHOOK_SECRET", SECRET),
    ]));
    assert_eq!(code, Some(1));
}

#[test]
fn serve_never_reads_database_url() {
    // DATABASE_URL alone does not satisfy RALLY_DB_PATH.
    let (code, stderr) = wait_exit(spawn_serve(&[
        ("PORT", "0"),
        ("DATABASE_URL", "sqlite:///tmp/should-not-be-used.db"),
        ("RALLY_ADMIN_TOKEN", ADMIN),
        ("RALLY_WEBHOOK_SECRET", SECRET),
    ]));
    assert_eq!(code, Some(1));
    assert!(stderr.contains("RALLY_DB_PATH"));
}

// AC-9
#[test]
fn drain_without_db_path_is_a_config_error() {
    let (code, stdout, _) = run_bin(&["drain"], &[]);
    assert_eq!(code, Some(1));
    assert_eq!(stdout, "{\"error\":\"config_error\"}\n");

    let (code, stdout, _) = run_bin(&["drain"], &[("RALLY_DB_PATH", "")]);
    assert_eq!(code, Some(1));
    assert_eq!(stdout, "{\"error\":\"config_error\"}\n");
}

#[test]
fn drain_with_an_unopenable_database_is_a_database_error() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("missing-parent").join("rally.db");
    let (code, stdout, stderr) =
        run_bin(&["drain"], &[("RALLY_DB_PATH", path.to_str().unwrap())]);
    assert_eq!(code, Some(1));
    assert_eq!(stdout, "{\"error\":\"database_error\"}\n");
    assert!(!stderr.contains(path.to_str().unwrap()), "stderr leaked the path: {stderr}");
    assert!(!dir.path().join("missing-parent").exists());
}

#[test]
fn serve_with_an_unopenable_database_exits_one_without_the_path() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("missing-parent").join("rally.db");
    let (code, stderr) = wait_exit(spawn_serve(&[
        ("PORT", "0"),
        ("RALLY_DB_PATH", path.to_str().unwrap()),
        ("RALLY_ADMIN_TOKEN", ADMIN),
        ("RALLY_WEBHOOK_SECRET", SECRET),
    ]));
    assert_eq!(code, Some(1));
    assert!(stderr.contains("RALLY_DB_PATH"), "stderr: {stderr}");
    for value in [ADMIN, SECRET, path.to_str().unwrap()] {
        assert!(!stderr.contains(value), "stderr leaked a setting value: {stderr}");
    }
}

#[test]
fn drain_with_a_newer_schema_is_a_database_error() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("newer.db");
    rusqlite::Connection::open(&path)
        .unwrap()
        .pragma_update(None, "user_version", 2)
        .unwrap();
    let (code, stdout, _) = run_bin(&["drain"], &[("RALLY_DB_PATH", path.to_str().unwrap())]);
    assert_eq!(code, Some(1));
    assert_eq!(stdout, "{\"error\":\"database_error\"}\n");
}

#[test]
fn drain_rejects_a_bad_limit_as_a_usage_error() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("rally.db");
    for limit in ["0", "abc", "-1"] {
        let (code, stdout, stderr) =
            run_bin(&["drain", "--limit", limit], &[("RALLY_DB_PATH", path.to_str().unwrap())]);
        assert_eq!(code, Some(2), "--limit {limit}");
        assert_eq!(stdout, "", "--limit {limit}");
        assert!(stderr.starts_with("error:"), "--limit {limit}: {stderr}");
    }
    assert!(!path.exists(), "a usage error must not create the database");
}
