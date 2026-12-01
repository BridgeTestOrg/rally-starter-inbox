//! SQLite storage: connection settings, the schema-v1 migration and the one
//! statement that stores an event.

use std::path::Path;
use std::time::{Duration, Instant};

use rusqlite::{Connection, ErrorCode, OpenFlags, TransactionBehavior, ffi};

/// The schema version this build creates and understands.
pub const SCHEMA_VERSION: i64 = 1;

/// Schema v1.
///
/// # The stored-row contract
///
/// Webhook receiving (RIN-3) writes rows by this contract and event
/// processing (RIN-4) reads them by it; neither changes it.
///
/// * `seq` — the received order. Assigned by SQLite (`AUTOINCREMENT`), only
///   grows, never reused. Readers order by `seq`, never by `received_at`
///   (under a fixed `RALLY_NOW` every event has the same `received_at`).
/// * `event_id` — the payload's `eventId` as sent; non-empty; unique.
/// * `body` — the request body, byte for byte (a BLOB), including any extra
///   fields and whitespace.
/// * `event_type` — the payload's `type` as sent; any non-empty string. Only
///   `booking.created` and `booking.cancelled` are counted.
/// * `city` — the payload's `city` as sent; always one of
///   [`crate::cities::CITIES`], exact case.
/// * `occurred_at` — the payload's `occurredAt` as sent, unchanged (any
///   offset, for example `2026-03-08T19:30:00-05:00`); always a valid
///   RFC 3339 instant.
/// * `received_at` — [`crate::clock::Clock::now_rfc3339`] when stored.
/// * `processed_at` and `outcome` — both NULL when stored. Only `drain` sets
///   them, together: `processed_at` to `Clock::now_rfc3339()` and `outcome`
///   to `counted` or `ignored`. "Unprocessed" means `processed_at IS NULL`.
/// * `daily_city_counts` — one row per UTC date (`YYYY-MM-DD`) and city. Only
///   `drain` writes it, in the same transaction that sets `processed_at`, so
///   a count and its processed mark are kept or lost together.
///   `GET /stats/daily` only reads it.
pub const SCHEMA_V1: &str = "\
CREATE TABLE IF NOT EXISTS events (
  seq          INTEGER PRIMARY KEY AUTOINCREMENT,
  event_id     TEXT    NOT NULL UNIQUE,
  body         BLOB    NOT NULL,
  event_type   TEXT    NOT NULL,
  city         TEXT    NOT NULL,
  occurred_at  TEXT    NOT NULL,
  received_at  TEXT    NOT NULL,
  processed_at TEXT,
  outcome      TEXT CHECK (outcome IN ('counted', 'ignored'))
);
CREATE INDEX IF NOT EXISTS events_unprocessed ON events (seq) WHERE processed_at IS NULL;
CREATE TABLE IF NOT EXISTS daily_city_counts (
  date               TEXT    NOT NULL,
  city               TEXT    NOT NULL,
  bookings_created   INTEGER NOT NULL DEFAULT 0,
  bookings_cancelled INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (date, city)
);
";

/// The one statement that stores an event. Parameters, in order:
/// `event_id`, `body`, `event_type`, `city`, `occurred_at`, `received_at`.
/// A repeated `event_id` changes nothing and leaves the first row and body.
pub const INSERT_EVENT_SQL: &str = "INSERT INTO events (event_id, body, event_type, city, occurred_at, received_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT(event_id) DO NOTHING";

const BUSY_TIMEOUT: Duration = Duration::from_millis(5000);
const WAL_RETRY_PAUSE: Duration = Duration::from_millis(10);

/// Opens the database read-write, creating the file (but never its parent
/// folders), and applies the settings every connection uses: a 5000 ms busy
/// timeout, WAL journaling (checked), `synchronous = FULL` and foreign keys.
pub fn connect(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(BUSY_TIMEOUT)?;
    let mode = enable_wal(&conn)?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(failure(format!(
            "could not enable WAL journaling (journal_mode is {mode})"
        )));
    }
    conn.pragma_update(None, "synchronous", "FULL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    Ok(conn)
}

/// Runs `PRAGMA journal_mode = WAL` and returns the resulting mode.
///
/// Switching a new database to WAL can fail with an immediate `SQLITE_BUSY`
/// when another connection is doing the same, without SQLite's busy handler
/// waiting. Only this pragma is retried, within one 5000 ms budget that
/// includes SQLite's own waits; the standard busy timeout is restored after.
fn enable_wal(conn: &Connection) -> rusqlite::Result<String> {
    let started = Instant::now();
    loop {
        match conn.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0)) {
            Ok(mode) => {
                conn.busy_timeout(BUSY_TIMEOUT)?;
                return Ok(mode);
            }
            Err(err) if err.sqlite_error_code() == Some(ErrorCode::DatabaseBusy) => {
                let remaining = BUSY_TIMEOUT.saturating_sub(started.elapsed());
                if remaining < WAL_RETRY_PAUSE {
                    return Err(err);
                }
                std::thread::sleep(WAL_RETRY_PAUSE);
                conn.busy_timeout(remaining - WAL_RETRY_PAUSE)?;
            }
            Err(err) => return Err(err),
        }
    }
}

/// Creates or confirms schema v1. Runs inside one `BEGIN IMMEDIATE`
/// transaction, so concurrent callers serialize and all succeed. Rerunning
/// changes nothing. A database from a newer schema (`user_version > 1`) is
/// an error and is left untouched.
pub fn init(path: &Path) -> rusqlite::Result<()> {
    let mut conn = connect(path)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version > SCHEMA_VERSION {
        // Dropping `tx` rolls back.
        return Err(failure(format!(
            "database schema version {version} is newer than supported version {SCHEMA_VERSION}"
        )));
    }
    if version < SCHEMA_VERSION {
        tx.execute_batch(SCHEMA_V1)?;
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    }
    tx.commit()
}

/// Describes a database error for logs without the database path, which
/// SQLite includes when a file cannot be opened. The path is a setting
/// value (`RALLY_DB_PATH`), and settings are never printed.
pub fn describe_error(err: &rusqlite::Error, path: &Path) -> String {
    let message = err.to_string();
    let path = path.to_string_lossy();
    if path.is_empty() {
        message
    } else {
        message.replace(path.as_ref(), "<RALLY_DB_PATH>")
    }
}

fn failure(message: String) -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(ffi::Error::new(ffi::SQLITE_ERROR), Some(message))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;
    use tempfile::TempDir;

    fn fresh() -> (TempDir, std::path::PathBuf) {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("rally.db");
        (dir, path)
    }

    fn user_version(conn: &Connection) -> i64 {
        conn.pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap()
    }

    fn insert(conn: &Connection, event_id: &str, body: &[u8]) -> usize {
        conn.execute(
            INSERT_EVENT_SQL,
            params![
                event_id,
                body,
                "booking.created",
                "Hoboken",
                "2026-03-08T19:30:00-05:00",
                "2026-03-09T12:00:00Z"
            ],
        )
        .unwrap()
    }

    #[test]
    fn init_creates_schema_v1() {
        let (_dir, path) = fresh();
        init(&path).unwrap();
        let conn = connect(&path).unwrap();
        assert_eq!(user_version(&conn), 1);
        let tables: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_master WHERE type IN ('table', 'index') AND name NOT LIKE 'sqlite_%' ORDER BY name")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(tables, ["daily_city_counts", "events", "events_unprocessed"]);
    }

    #[test]
    fn connect_settings() {
        let (_dir, path) = fresh();
        let conn = connect(&path).unwrap();
        let mode: String = conn
            .pragma_query_value(None, "journal_mode", |row| row.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        let sync: i64 = conn
            .pragma_query_value(None, "synchronous", |row| row.get(0))
            .unwrap();
        assert_eq!(sync, 2, "synchronous = FULL");
        let fks: i64 = conn
            .pragma_query_value(None, "foreign_keys", |row| row.get(0))
            .unwrap();
        assert_eq!(fks, 1);
        let timeout: i64 = conn
            .pragma_query_value(None, "busy_timeout", |row| row.get(0))
            .unwrap();
        assert_eq!(timeout, 5000);
    }

    #[test]
    fn connect_does_not_create_parent_folders() {
        let (dir, _) = fresh();
        let path = dir.path().join("missing").join("rally.db");
        assert!(connect(&path).is_err());
        assert!(!dir.path().join("missing").exists());
    }

    #[test]
    fn rerunning_init_keeps_data() {
        let (_dir, path) = fresh();
        init(&path).unwrap();
        connect(&path)
            .unwrap()
            .execute(
                "INSERT INTO daily_city_counts (date, city, bookings_created) VALUES ('2026-03-08', 'Hoboken', 2)",
                [],
            )
            .unwrap();
        init(&path).unwrap();
        let conn = connect(&path).unwrap();
        let created: i64 = conn
            .query_row(
                "SELECT bookings_created FROM daily_city_counts WHERE date = '2026-03-08' AND city = 'Hoboken'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(created, 2);
        assert_eq!(user_version(&conn), 1);
    }

    #[test]
    fn concurrent_init_on_a_new_path_succeeds_in_both() {
        for _ in 0..50 {
            let (_dir, path) = fresh();
            let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
            let handles: Vec<_> = (0..2)
                .map(|_| {
                    let path = path.clone();
                    let barrier = barrier.clone();
                    std::thread::spawn(move || {
                        barrier.wait();
                        init(&path)
                    })
                })
                .collect();
            for handle in handles {
                handle.join().unwrap().unwrap();
            }
            assert_eq!(user_version(&connect(&path).unwrap()), 1);
        }
    }

    #[test]
    fn newer_schema_version_is_an_error_and_untouched() {
        let (_dir, path) = fresh();
        let conn = connect(&path).unwrap();
        conn.pragma_update(None, "user_version", 2).unwrap();
        drop(conn);
        assert!(init(&path).is_err());
        let conn = connect(&path).unwrap();
        assert_eq!(user_version(&conn), 2);
        let tables: i64 = conn
            .query_row("SELECT count(*) FROM sqlite_master WHERE type = 'table'", [], |row| row.get(0))
            .unwrap();
        assert_eq!(tables, 0);
    }

    #[test]
    fn insert_event_is_idempotent_and_keeps_first_body() {
        let (_dir, path) = fresh();
        init(&path).unwrap();
        let conn = connect(&path).unwrap();
        assert_eq!(insert(&conn, "evt-1", b"{\"a\": 1}"), 1);
        assert_eq!(insert(&conn, "evt-1", b"{\"a\": 1}"), 0);
        assert_eq!(insert(&conn, "evt-1", b"{\"a\": 2}"), 0);
        let body: Vec<u8> = conn
            .query_row("SELECT body FROM events WHERE event_id = 'evt-1'", [], |row| row.get(0))
            .unwrap();
        assert_eq!(body, b"{\"a\": 1}");
    }

    #[test]
    fn seq_strictly_increases_and_processing_fields_start_null() {
        let (_dir, path) = fresh();
        init(&path).unwrap();
        let conn = connect(&path).unwrap();
        for id in ["a", "b", "c"] {
            assert_eq!(insert(&conn, id, b"{}"), 1);
        }
        let rows: Vec<(i64, Option<String>, Option<String>)> = conn
            .prepare("SELECT seq, processed_at, outcome FROM events ORDER BY event_id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(rows[0].0 < rows[1].0 && rows[1].0 < rows[2].0);
        for (_, processed_at, outcome) in &rows {
            assert!(processed_at.is_none() && outcome.is_none());
        }
    }

    #[test]
    fn outcome_check_rejects_other_values() {
        let (_dir, path) = fresh();
        init(&path).unwrap();
        let conn = connect(&path).unwrap();
        insert(&conn, "evt-1", b"{}");
        assert!(
            conn.execute("UPDATE events SET outcome = 'other' WHERE event_id = 'evt-1'", [])
                .is_err()
        );
        for ok in ["counted", "ignored"] {
            conn.execute("UPDATE events SET outcome = ?1 WHERE event_id = 'evt-1'", [ok])
                .unwrap();
        }
    }
}
