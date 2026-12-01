//! Planted placeholder (AC-2). Event processing (RIN-4) may delete this file
//! when it replaces the `drain` stub.

mod common;

use common::run_bin;
use tempfile::TempDir;

#[test]
fn drain_stub_creates_the_database_and_reports_not_implemented() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("rally.db");
    let (code, stdout, stderr) = run_bin(&["drain"], &[("RALLY_DB_PATH", path.to_str().unwrap())]);

    assert_eq!(code, Some(1));
    assert_eq!(stdout, "{\"error\":\"not_implemented\"}\n");
    assert!(stderr.contains("drain is not implemented yet"));

    let conn = rusqlite::Connection::open(&path).unwrap();
    let version: i64 = conn
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, 1);
}
