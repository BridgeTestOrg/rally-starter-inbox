//! AC-8 (RIN-4): receive, replay, drain and stats over one database file,
//! written against RIN-2's stored-row contract (rows are inserted with
//! `db::INSERT_EVENT_SQL`, as the webhook receiver stores them).

mod common;

use common::{EventRow, TestDb, insert_event_row, run_bin, stats};
use serde_json::{Value, json};

fn event(event_id: &str, event_type: &str, occurred_at: &str, extra: Option<&str>) -> EventRow {
    let mut body = json!({
        "eventId": event_id,
        "type": event_type,
        "city": "Hoboken",
        "occurredAt": occurred_at,
    });
    if let Some(note) = extra {
        body["note"] = json!(note);
    }
    EventRow {
        event_id: event_id.to_string(),
        body: serde_json::to_vec(&body).unwrap(),
        event_type: event_type.to_string(),
        city: "Hoboken".to_string(),
        occurred_at: occurred_at.to_string(),
        received_at: common::FIXED_NOW.to_string(),
    }
}

fn drain(db: &TestDb) -> Value {
    let (code, stdout, stderr) = run_bin(
        &["drain"],
        &[
            ("RALLY_DB_PATH", db.path.to_str().unwrap()),
            ("RALLY_NOW", "2026-03-10T08:00:00Z"),
        ],
    );
    assert_eq!(code, Some(0), "stderr: {stderr}");
    assert_eq!(stdout.lines().count(), 1, "stdout {stdout:?}");
    serde_json::from_str(stdout.trim_end()).unwrap()
}

fn cities(body: &Value) -> Vec<(String, i64, i64)> {
    body["cities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["city"].as_str().unwrap().to_string(),
                c["bookingsCreated"].as_i64().unwrap(),
                c["bookingsCancelled"].as_i64().unwrap(),
            )
        })
        .collect()
}

fn expected(hoboken: (i64, i64)) -> Vec<(String, i64, i64)> {
    vec![
        ("Highlands Ranch".to_string(), 0, 0),
        ("Hoboken".to_string(), hoboken.0, hoboken.1),
        ("Santa Monica".to_string(), 0, 0),
    ]
}

#[tokio::test]
async fn receive_replay_drain_stats() {
    let db = TestDb::new();
    let at = "2026-03-08T23:59:30Z";
    let evt_a = event("evt_a", "booking.created", at, None);

    assert_eq!(insert_event_row(&db, &evt_a), 1);
    assert_eq!(insert_event_row(&db, &evt_a), 0, "replay");
    assert_eq!(
        insert_event_row(&db, &event("evt_a", "booking.created", at, Some("changed"))),
        0,
        "conflict"
    );
    assert_eq!(insert_event_row(&db, &event("evt_b", "booking.cancelled", at, None)), 1);
    assert_eq!(insert_event_row(&db, &event("evt_c", "booking.rescheduled", at, None)), 1);

    assert_eq!(cities(&stats(&db, "2026-03-08").await), expected((0, 0)));

    assert_eq!(drain(&db), json!({ "processed": 3, "ignored": 1, "remaining": 0 }));

    assert_eq!(insert_event_row(&db, &evt_a), 0, "replay after drain");
    assert_eq!(drain(&db)["processed"], 0);

    assert_eq!(cities(&stats(&db, "2026-03-08").await), expected((1, 1)));
}
