//! `drain`: turns stored events into daily per-city counts.
//!
//! One run processes up to `limit` unprocessed events, in received (`seq`)
//! order, inside one `BEGIN IMMEDIATE` transaction. Counts and processed
//! marks are committed together or not at all, so a failed run keeps nothing
//! and two overlapping runs never count the same event. Rows are read only
//! through the stored-row contract in [`crate::db`]; this module never
//! receives or inserts events.
//!
//! `drain` is one-shot: no retry, polling, timer, sleep or background thread
//! here. A run whose `BEGIN IMMEDIATE` waits past the connection's busy
//! timeout fails with `database_error` and commits nothing.

use std::process::ExitCode;

use rusqlite::{Connection, TransactionBehavior};
use serde_json::json;
use time::format_description::well_known::Rfc3339;
use time::macros::format_description;
use time::{OffsetDateTime, UtcOffset};

use crate::clock::Clock;
use crate::config::DrainConfig;
use crate::db;

const SELECT_BATCH_SQL: &str = "SELECT seq, event_type, city, occurred_at FROM events WHERE processed_at IS NULL ORDER BY seq LIMIT ?1";
const COUNT_CREATED_SQL: &str = "INSERT INTO daily_city_counts (date, city, bookings_created) VALUES (?1, ?2, 1) ON CONFLICT(date, city) DO UPDATE SET bookings_created = bookings_created + 1";
const COUNT_CANCELLED_SQL: &str = "INSERT INTO daily_city_counts (date, city, bookings_cancelled) VALUES (?1, ?2, 1) ON CONFLICT(date, city) DO UPDATE SET bookings_cancelled = bookings_cancelled + 1";
const MARK_SQL: &str =
    "UPDATE events SET processed_at = ?1, outcome = ?2 WHERE seq = ?3 AND processed_at IS NULL";
const REMAINING_SQL: &str = "SELECT COUNT(*) FROM events WHERE processed_at IS NULL";

/// What one successful run did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DrainReport {
    /// Events this run marked processed, ignored ones included.
    pub processed: u64,
    /// The subset of `processed` whose type is not counted.
    pub ignored: u64,
    /// Unprocessed events left, measured inside this run's transaction.
    pub remaining: u64,
}

/// Why a run failed. A failed run commits nothing.
#[derive(Debug)]
pub enum DrainError {
    /// SQLite failed (including a busy-timeout expiry or a mark that did not
    /// change exactly one row).
    Database(rusqlite::Error),
    /// A stored row breaks the stored-row contract (an `occurred_at` that is
    /// not an RFC 3339 instant with a four-digit UTC year).
    InvalidStoredEvent,
}

impl DrainError {
    /// The `{"error":"<code>"}` code for this failure.
    pub fn code(&self) -> &'static str {
        match self {
            DrainError::Database(_) => "database_error",
            DrainError::InvalidStoredEvent => "invalid_stored_event",
        }
    }
}

impl From<rusqlite::Error> for DrainError {
    fn from(err: rusqlite::Error) -> Self {
        DrainError::Database(err)
    }
}

/// One selected row, owned so the selecting statement can be dropped before
/// any write.
struct Pending {
    seq: i64,
    event_type: String,
    city: String,
    occurred_at: String,
}

/// Processes up to `limit` unprocessed events in one immediate transaction.
pub fn run(conn: &mut Connection, limit: u32, clock: &Clock) -> Result<DrainReport, DrainError> {
    // Take the write lock before reading, so an overlapping run waits and
    // then sees this run's committed marks.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

    let batch: Vec<Pending> = {
        let mut stmt = tx.prepare(SELECT_BATCH_SQL)?;
        stmt.query_map([i64::from(limit)], |row| {
            Ok(Pending {
                seq: row.get(0)?,
                event_type: row.get(1)?,
                city: row.get(2)?,
                occurred_at: row.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?
    };

    let processed_at = clock.now_rfc3339();
    let mut report = DrainReport {
        processed: 0,
        ignored: 0,
        remaining: 0,
    };
    for event in &batch {
        // Every row's date is checked, ignored rows included.
        let date = utc_date_key(&event.occurred_at).ok_or(DrainError::InvalidStoredEvent)?;
        let count_sql = match event.event_type.as_str() {
            "booking.created" => Some(COUNT_CREATED_SQL),
            "booking.cancelled" => Some(COUNT_CANCELLED_SQL),
            _ => None,
        };
        let outcome = match count_sql {
            Some(sql) => {
                tx.execute(sql, (&date, &event.city))?;
                "counted"
            }
            None => "ignored",
        };
        let changed = tx.execute(MARK_SQL, (&processed_at, outcome, event.seq))?;
        if changed != 1 {
            return Err(DrainError::Database(
                rusqlite::Error::StatementChangedRows(changed),
            ));
        }
        report.processed += 1;
        if outcome == "ignored" {
            report.ignored += 1;
        }
    }

    let remaining: i64 = tx.query_row(REMAINING_SQL, [], |row| row.get(0))?;
    report.remaining = u64::try_from(remaining).map_err(|_| {
        DrainError::Database(rusqlite::Error::IntegralValueOutOfRange(0, remaining))
    })?;

    tx.commit()?;
    Ok(report)
}

/// The UTC calendar date (`YYYY-MM-DD`) of an RFC 3339 instant, or `None`
/// if it does not parse or its UTC year is not four digits. The machine's
/// time zone is never consulted.
fn utc_date_key(occurred_at: &str) -> Option<String> {
    let instant = OffsetDateTime::parse(occurred_at, &Rfc3339).ok()?;
    let date = instant.checked_to_offset(UtcOffset::UTC)?.date();
    if !(0..=9999).contains(&date.year()) {
        return None;
    }
    date.format(format_description!("[year]-[month]-[day]")).ok()
}

/// The `drain` command after settings and `db::init` succeed: connects, runs
/// once and prints exactly one JSON line to stdout. Exit 0 on success, 1 on
/// failure. Never prints raw errors or setting values to stdout.
pub fn run_command(config: &DrainConfig, limit: u32) -> ExitCode {
    let result = db::connect(&config.db_path)
        .map_err(DrainError::from)
        .and_then(|mut conn| run(&mut conn, limit, &config.clock));
    match result {
        Ok(report) => {
            println!(
                "{}",
                json!({
                    "processed": report.processed,
                    "ignored": report.ignored,
                    "remaining": report.remaining,
                })
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            println!("{}", json!({ "error": err.code() }));
            if let DrainError::Database(cause) = &err {
                eprintln!(
                    "drain: processing failed: {}",
                    db::describe_error(cause, &config.db_path)
                );
            } else {
                eprintln!("drain: a stored event has an invalid occurred_at");
            }
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;
    use tempfile::TempDir;

    fn setup() -> (TempDir, Connection) {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("rally.db");
        db::init(&path).unwrap();
        let conn = db::connect(&path).unwrap();
        (dir, conn)
    }

    fn clock() -> Clock {
        Clock::from_rally_now(Some("2026-03-10T08:00:00Z")).unwrap()
    }

    fn insert(conn: &Connection, id: &str, event_type: &str, city: &str, occurred_at: &str) {
        let changed = conn
            .execute(
                db::INSERT_EVENT_SQL,
                params![id, b"{}".as_slice(), event_type, city, occurred_at, "2026-03-09T12:00:00Z"],
            )
            .unwrap();
        assert_eq!(changed, 1);
    }

    fn counts(conn: &Connection, date: &str, city: &str) -> (i64, i64) {
        conn.query_row(
            "SELECT bookings_created, bookings_cancelled FROM daily_city_counts WHERE date = ?1 AND city = ?2",
            [date, city],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap_or((0, 0))
    }

    fn unprocessed(conn: &Connection) -> i64 {
        conn.query_row(REMAINING_SQL, [], |row| row.get(0)).unwrap()
    }

    #[test]
    fn empty_database_reports_zeros() {
        let (_dir, mut conn) = setup();
        let report = run(&mut conn, 100, &clock()).unwrap();
        assert_eq!(
            report,
            DrainReport {
                processed: 0,
                ignored: 0,
                remaining: 0
            }
        );
    }

    #[test]
    fn counts_both_types_and_ignores_others() {
        let (_dir, mut conn) = setup();
        let at = "2026-03-08T15:00:00Z";
        insert(&conn, "e1", "booking.created", "Hoboken", at);
        insert(&conn, "e2", "booking.cancelled", "Hoboken", at);
        insert(&conn, "e3", "booking.updated", "Hoboken", at);
        let report = run(&mut conn, 100, &clock()).unwrap();
        assert_eq!((report.processed, report.ignored, report.remaining), (3, 1, 0));
        assert_eq!(counts(&conn, "2026-03-08", "Hoboken"), (1, 1));
        let rows: Vec<(String, String, String)> = conn
            .prepare("SELECT event_id, processed_at, outcome FROM events ORDER BY seq")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            rows,
            [
                ("e1".into(), "2026-03-10T08:00:00Z".into(), "counted".into()),
                ("e2".into(), "2026-03-10T08:00:00Z".into(), "counted".into()),
                ("e3".into(), "2026-03-10T08:00:00Z".into(), "ignored".into()),
            ]
        );
    }

    #[test]
    fn limit_takes_lowest_seq_first_and_reports_remaining() {
        let (_dir, mut conn) = setup();
        for id in ["a", "b", "c"] {
            insert(&conn, id, "booking.created", "Hoboken", "2026-03-08T15:00:00Z");
        }
        let report = run(&mut conn, 2, &clock()).unwrap();
        assert_eq!((report.processed, report.remaining), (2, 1));
        let left: String = conn
            .query_row("SELECT event_id FROM events WHERE processed_at IS NULL", [], |row| row.get(0))
            .unwrap();
        assert_eq!(left, "c");
        let again = run(&mut conn, 2, &clock()).unwrap();
        assert_eq!((again.processed, again.remaining), (1, 0));
        let empty = run(&mut conn, 2, &clock()).unwrap();
        assert_eq!((empty.processed, empty.remaining), (0, 0));
        assert_eq!(counts(&conn, "2026-03-08", "Hoboken"), (3, 0));
    }

    #[test]
    fn utc_date_is_taken_after_conversion() {
        for (at, date) in [
            ("2026-03-08T23:59:30Z", "2026-03-08"),
            ("2026-03-09T00:00:00Z", "2026-03-09"),
            ("2026-03-08T19:30:00-05:00", "2026-03-09"),
            ("2026-03-09T00:30:00+01:00", "2026-03-08"),
            ("2026-03-09T13:59:30+14:00", "2026-03-08"),
        ] {
            assert_eq!(utc_date_key(at).as_deref(), Some(date), "{at}");
        }
    }

    #[test]
    fn invalid_or_unrepresentable_instants_are_rejected() {
        for at in ["garbage", "", "2026-03-08", "0000-01-01T00:00:00+01:00"] {
            assert_eq!(utc_date_key(at), None, "{at:?}");
        }
    }

    #[test]
    fn invalid_stored_event_rolls_back_the_whole_run() {
        let (_dir, mut conn) = setup();
        insert(&conn, "e1", "booking.created", "Hoboken", "2026-03-08T15:00:00Z");
        insert(&conn, "e2", "booking.updated", "Hoboken", "garbage");
        let err = run(&mut conn, 100, &clock()).unwrap_err();
        assert!(matches!(err, DrainError::InvalidStoredEvent));
        assert_eq!(err.code(), "invalid_stored_event");
        assert_eq!(unprocessed(&conn), 2);
        assert_eq!(counts(&conn, "2026-03-08", "Hoboken"), (0, 0));
    }

    #[test]
    fn database_failure_mid_run_rolls_back_the_whole_run() {
        let (_dir, mut conn) = setup();
        for id in ["e1", "e2", "e3"] {
            insert(&conn, id, "booking.created", "Hoboken", "2026-03-08T15:00:00Z");
        }
        conn.execute_batch(
            "CREATE TRIGGER fail_on_e2 BEFORE UPDATE OF processed_at ON events WHEN NEW.event_id = 'e2' BEGIN SELECT RAISE(ABORT, 'injected'); END;",
        )
        .unwrap();
        let err = run(&mut conn, 100, &clock()).unwrap_err();
        assert!(matches!(err, DrainError::Database(_)));
        assert_eq!(err.code(), "database_error");
        assert_eq!(unprocessed(&conn), 3);
        assert_eq!(counts(&conn, "2026-03-08", "Hoboken"), (0, 0));
    }

    #[test]
    fn a_mark_that_changes_no_row_fails_the_run() {
        let (_dir, mut conn) = setup();
        insert(&conn, "e1", "booking.created", "Hoboken", "2026-03-08T15:00:00Z");
        // Make the guarded UPDATE a no-op without raising an error.
        conn.execute_batch(
            "CREATE TRIGGER skip_mark BEFORE UPDATE OF processed_at ON events BEGIN SELECT RAISE(IGNORE); END;",
        )
        .unwrap();
        let err = run(&mut conn, 100, &clock()).unwrap_err();
        assert!(matches!(
            err,
            DrainError::Database(rusqlite::Error::StatementChangedRows(0))
        ));
        assert_eq!(counts(&conn, "2026-03-08", "Hoboken"), (0, 0));
    }
}
