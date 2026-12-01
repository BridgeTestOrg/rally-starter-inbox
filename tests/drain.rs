//! Process-level tests of the `drain` binary (RIN-4).

mod common;

use std::process::{Command, Stdio};

use common::{EventRow, TestDb, insert_event_row, run_bin, stats};
use serde_json::{Value, json};
use tempfile::TempDir;

const DRAIN_NOW: &str = "2026-03-10T08:00:00Z";

/// The AC-4 rows: (occurred_at, expected UTC date).
const NEAR_MIDNIGHT: [(&str, &str); 5] = [
    ("2026-03-08T23:59:30Z", "2026-03-08"),
    ("2026-03-09T00:00:00Z", "2026-03-09"),
    ("2026-03-08T19:30:00-05:00", "2026-03-09"),
    ("2026-03-09T00:30:00+01:00", "2026-03-08"),
    ("2026-03-09T13:59:30+14:00", "2026-03-08"),
];

/// A contract-shaped fixture row: the body is the compact JSON of the event.
fn event(event_id: &str, event_type: &str, city: &str, occurred_at: &str) -> EventRow {
    let body = json!({
        "eventId": event_id,
        "type": event_type,
        "city": city,
        "occurredAt": occurred_at,
    });
    EventRow {
        event_id: event_id.to_string(),
        body: serde_json::to_vec(&body).unwrap(),
        event_type: event_type.to_string(),
        city: city.to_string(),
        occurred_at: occurred_at.to_string(),
        received_at: common::FIXED_NOW.to_string(),
    }
}

fn insert(db: &TestDb, event_id: &str, event_type: &str, city: &str, occurred_at: &str) {
    assert_eq!(insert_event_row(db, &event(event_id, event_type, city, occurred_at)), 1);
}

/// Runs `drain` over `path` with `RALLY_NOW` fixed plus `extra` settings.
fn drain_at(path: &std::path::Path, args: &[&str], extra: &[(&str, &str)]) -> (Option<i32>, String, String) {
    let mut full_args = vec!["drain"];
    full_args.extend_from_slice(args);
    let mut envs = vec![("RALLY_DB_PATH", path.to_str().unwrap()), ("RALLY_NOW", DRAIN_NOW)];
    envs.extend_from_slice(extra);
    run_bin(&full_args, &envs)
}

fn drain(db: &TestDb, args: &[&str]) -> (Option<i32>, String, String) {
    drain_at(&db.path, args, &[])
}

/// Parses stdout, asserting it is exactly one newline-terminated JSON line.
fn one_json_line(stdout: &str) -> Value {
    assert!(stdout.ends_with('\n'), "stdout {stdout:?}");
    assert_eq!(stdout.lines().count(), 1, "stdout {stdout:?}");
    serde_json::from_str(stdout.trim_end()).expect("stdout is JSON")
}

fn report(processed: u64, ignored: u64, remaining: u64) -> Value {
    json!({ "processed": processed, "ignored": ignored, "remaining": remaining })
}

fn assert_drain_ok(db: &TestDb, args: &[&str], expected: Value) {
    let (code, stdout, stderr) = drain(db, args);
    assert_eq!(code, Some(0), "stderr: {stderr}");
    assert_eq!(one_json_line(&stdout), expected);
}

fn city(body: &Value, name: &str) -> (i64, i64) {
    let entry = body["cities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["city"] == name)
        .unwrap_or_else(|| panic!("no {name} in {body}"));
    (
        entry["bookingsCreated"].as_i64().unwrap(),
        entry["bookingsCancelled"].as_i64().unwrap(),
    )
}

fn all_cities(body: &Value) -> Vec<(i64, i64)> {
    ["Highlands Ranch", "Hoboken", "Santa Monica"]
        .iter()
        .map(|name| city(body, name))
        .collect()
}

fn scalar(db: &TestDb, sql: &str) -> i64 {
    db.connect().query_row(sql, [], |row| row.get(0)).unwrap()
}

fn processed_rows(db: &TestDb) -> i64 {
    scalar(db, "SELECT COUNT(*) FROM events WHERE processed_at IS NOT NULL")
}

/// AC-1.
#[test]
fn drain_creates_the_database() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("new.db");
    assert!(!path.exists());
    let (code, stdout, stderr) = drain_at(&path, &[], &[]);
    assert_eq!(code, Some(0), "stderr: {stderr}");
    assert_eq!(one_json_line(&stdout), report(0, 0, 0));
    let conn = rusqlite::Connection::open(&path).unwrap();
    let version: i64 = conn
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, 1);
}

/// AC-2.
#[tokio::test]
async fn counts_and_reports() {
    let db = TestDb::new();
    let at = "2026-03-08T15:00:00Z";
    insert(&db, "evt_1", "booking.created", "Hoboken", at);
    insert(&db, "evt_2", "booking.created", "Hoboken", at);
    insert(&db, "evt_3", "booking.created", "Santa Monica", at);
    insert(&db, "evt_4", "booking.cancelled", "Hoboken", at);
    insert(&db, "evt_5", "booking.updated", "Hoboken", at);

    assert_drain_ok(&db, &[], report(5, 1, 0));

    let body = stats(&db, "2026-03-08").await;
    assert_eq!(all_cities(&body), [(0, 0), (2, 1), (1, 0)]);

    let rows: Vec<(String, String, String)> = db
        .connect()
        .prepare("SELECT event_id, outcome, processed_at FROM events ORDER BY seq")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(rows.len(), 5);
    for (id, outcome, processed_at) in rows {
        let expected = if id == "evt_5" { "ignored" } else { "counted" };
        assert_eq!(outcome, expected, "{id}");
        assert_eq!(processed_at, DRAIN_NOW, "{id}");
    }
}

/// AC-3: order and limit.
#[test]
fn limit_processes_lowest_seq_first() {
    let db = TestDb::new();
    for i in 1..=5 {
        insert(&db, &format!("evt_{i}"), "booking.created", "Hoboken", "2026-03-08T15:00:00Z");
    }
    assert_drain_ok(&db, &["--limit", "2"], report(2, 0, 3));
    let done: Vec<i64> = db
        .connect()
        .prepare("SELECT seq FROM events WHERE processed_at IS NOT NULL ORDER BY seq")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let lowest: Vec<i64> = db
        .connect()
        .prepare("SELECT seq FROM events ORDER BY seq LIMIT 2")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(done, lowest);
}

/// AC-3: default limit is 100.
#[test]
fn default_limit_is_100() {
    let db = TestDb::new();
    for i in 0..101 {
        insert(&db, &format!("evt_{i}"), "booking.created", "Hoboken", "2026-03-08T15:00:00Z");
    }
    assert_drain_ok(&db, &[], report(100, 0, 1));
}

/// AC-3: invalid limits are usage errors.
#[test]
fn invalid_limit_is_a_usage_error() {
    let db = TestDb::new();
    insert(&db, "evt_1", "booking.created", "Hoboken", "2026-03-08T15:00:00Z");
    for bad in ["0", "abc"] {
        let (code, stdout, _) = drain(&db, &["--limit", bad]);
        assert_eq!(code, Some(2), "--limit {bad}");
        assert_eq!(stdout, "", "--limit {bad}");
        assert_eq!(processed_rows(&db), 0, "--limit {bad}");
    }
}

/// AC-4: UTC date near midnight.
#[tokio::test]
async fn utc_date_near_midnight() {
    for (at, date) in NEAR_MIDNIGHT {
        let db = TestDb::new();
        insert(&db, "evt_1", "booking.created", "Hoboken", at);
        assert_drain_ok(&db, &[], report(1, 0, 0));
        for day in ["2026-03-07", "2026-03-08", "2026-03-09", "2026-03-10"] {
            let expected = if day == date { 1 } else { 0 };
            let body = stats(&db, day).await;
            assert_eq!(city(&body, "Hoboken"), (expected, 0), "{at} on {day}");
        }
    }
}

/// AC-5: all or nothing.
#[tokio::test]
async fn failed_run_keeps_nothing() {
    let db = TestDb::new();
    for i in 1..=5 {
        insert(&db, &format!("evt_{i}"), "booking.created", "Hoboken", "2026-03-08T15:00:00Z");
    }
    db.connect()
        .execute_batch(
            "CREATE TRIGGER fail_on_evt_3 BEFORE UPDATE OF processed_at ON events WHEN NEW.event_id = 'evt_3' BEGIN SELECT RAISE(ABORT, 'injected'); END;",
        )
        .unwrap();

    let (code, stdout, _) = drain(&db, &[]);
    assert_eq!(code, Some(1));
    assert_eq!(one_json_line(&stdout), json!({ "error": "database_error" }));
    assert_eq!(scalar(&db, "SELECT COUNT(*) FROM daily_city_counts"), 0);
    assert_eq!(processed_rows(&db), 0);

    db.connect().execute_batch("DROP TRIGGER fail_on_evt_3;").unwrap();
    assert_drain_ok(&db, &[], report(5, 0, 0));
    let body = stats(&db, "2026-03-08").await;
    assert_eq!(city(&body, "Hoboken"), (5, 0));
}

/// AC-6: running again counts nothing.
#[tokio::test]
async fn second_run_counts_nothing() {
    let db = TestDb::new();
    insert(&db, "evt_1", "booking.created", "Hoboken", "2026-03-08T15:00:00Z");
    insert(&db, "evt_2", "booking.cancelled", "Santa Monica", "2026-03-08T15:00:00Z");
    assert_drain_ok(&db, &[], report(2, 0, 0));
    let before = stats(&db, "2026-03-08").await;
    assert_drain_ok(&db, &[], report(0, 0, 0));
    assert_eq!(stats(&db, "2026-03-08").await, before);
}

/// Spawns two `drain` processes before waiting on either; returns both
/// `processed` values.
fn two_drains(db: &TestDb, limit: &str) -> [u64; 2] {
    let spawn = || {
        Command::new(common::bin())
            .args(["drain", "--limit", limit])
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("RALLY_DB_PATH", &db.path)
            .env("RALLY_NOW", DRAIN_NOW)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn drain")
    };
    let first = spawn();
    let second = spawn();
    [first, second].map(|child| {
        let output = child.wait_with_output().expect("wait drain");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert_eq!(
            output.status.code(),
            Some(0),
            "stdout {stdout}, stderr {}",
            String::from_utf8_lossy(&output.stderr)
        );
        one_json_line(&stdout)["processed"].as_u64().unwrap()
    })
}

fn insert_200(db: &TestDb) {
    let conn = db.connect();
    for i in 0..200 {
        let row = event(&format!("evt_{i}"), "booking.created", "Hoboken", "2026-03-08T15:00:00Z");
        conn.execute(
            rally_inbox::db::INSERT_EVENT_SQL,
            rusqlite::params![
                row.event_id,
                row.body,
                row.event_type,
                row.city,
                row.occurred_at,
                row.received_at
            ],
        )
        .unwrap();
    }
}

/// AC-7: two drains at once never double-count.
#[tokio::test]
async fn concurrent_drains_count_each_event_once() {
    for _ in 0..5 {
        let db = TestDb::new();
        insert_200(&db);
        let [a, b] = two_drains(&db, "1000");
        assert_eq!(a + b, 200);
        let body = stats(&db, "2026-03-08").await;
        assert_eq!(city(&body, "Hoboken"), (200, 0));
        assert_eq!(processed_rows(&db), 200);
    }

    let db = TestDb::new();
    insert_200(&db);
    let [a, b] = two_drains(&db, "60");
    assert_eq!(a + b, 120);
    assert_eq!(processed_rows(&db), 120);
    let body = stats(&db, "2026-03-08").await;
    assert_eq!(city(&body, "Hoboken"), (120, 0));
}

/// AC-9: the machine time zone does not matter.
#[tokio::test]
async fn machine_time_zone_does_not_matter() {
    let mut lines = Vec::new();
    let mut dbs = Vec::new();
    for tz in ["Pacific/Kiritimati", "Pacific/Pago_Pago"] {
        let db = TestDb::new();
        for (i, (at, _)) in NEAR_MIDNIGHT.iter().enumerate() {
            insert(&db, &format!("evt_{i}"), "booking.created", "Hoboken", at);
        }
        let (code, stdout, stderr) = drain_at(&db.path, &[], &[("TZ", tz)]);
        assert_eq!(code, Some(0), "{tz}: {stderr}");
        lines.push(one_json_line(&stdout));
        dbs.push(db);
    }
    assert_eq!(lines[0], lines[1]);
    assert_eq!(lines[0], report(5, 0, 0));
    for (_, date) in NEAR_MIDNIGHT {
        assert_eq!(stats(&dbs[0], date).await, stats(&dbs[1], date).await, "{date}");
    }
    let processed_at = |db: &TestDb| -> Vec<String> {
        db.connect()
            .prepare("SELECT processed_at FROM events ORDER BY event_id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    assert_eq!(processed_at(&dbs[0]), processed_at(&dbs[1]));
    assert!(processed_at(&dbs[0]).iter().all(|v| v == DRAIN_NOW));
}

/// AC-10: a folder as the database is a database error.
#[test]
fn folder_database_path_is_a_database_error() {
    let dir = TempDir::new().unwrap();
    let (code, stdout, _) = drain_at(dir.path(), &[], &[]);
    assert_eq!(code, Some(1));
    assert_eq!(one_json_line(&stdout), json!({ "error": "database_error" }));
}

/// AC-10: missing or invalid settings are config errors.
#[test]
fn bad_settings_are_config_errors() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("rally.db");
    let cases: [&[(&str, &str)]; 2] = [
        &[("RALLY_NOW", DRAIN_NOW)],
        &[("RALLY_DB_PATH", path.to_str().unwrap()), ("RALLY_NOW", "not-a-time")],
    ];
    for envs in cases {
        let (code, stdout, _) = run_bin(&["drain"], envs);
        assert_eq!(code, Some(1), "{envs:?}");
        assert_eq!(one_json_line(&stdout), json!({ "error": "config_error" }), "{envs:?}");
    }
}

/// AC-10: a hand-written invalid `occurred_at` keeps nothing.
#[test]
fn invalid_stored_event_keeps_nothing() {
    let db = TestDb::new();
    insert(&db, "evt_1", "booking.created", "Hoboken", "2026-03-08T15:00:00Z");
    insert(&db, "evt_2", "booking.created", "Hoboken", "garbage");
    let (code, stdout, _) = drain(&db, &[]);
    assert_eq!(code, Some(1));
    assert_eq!(one_json_line(&stdout), json!({ "error": "invalid_stored_event" }));
    assert_eq!(scalar(&db, "SELECT COUNT(*) FROM daily_city_counts"), 0);
    assert_eq!(processed_rows(&db), 0);
}

/// AC-10: the stub is gone from the sources.
#[test]
fn no_not_implemented_in_src() {
    let src = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
    for entry in std::fs::read_dir(src).unwrap() {
        let path = entry.unwrap().path();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("not_implemented"), "{}", path.display());
    }
}
