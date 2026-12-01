//! Router tests for `POST /webhooks/bookings`.

mod common;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{FIXED_NOW, TestDb, WEBHOOK_SECRET, send, stats, test_state};
use hmac::{Hmac, KeyInit, Mac};
use rally_inbox::{app, db};
use serde_json::{Value, json};
use sha2::Sha256;
use tokio::task::JoinSet;

const BODY: &str = r#"{"eventId":"evt_123","type":"booking.created","city":"Hoboken","occurredAt":"2026-03-08T23:59:30Z"}"#;

/// `sha256=<lower-case hex>` of `body` under `secret`.
fn sign(secret: &str, body: &[u8]) -> String {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(body);
    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}

/// Posts `body` with the given signature headers (none when empty).
async fn post_with(
    router: Router,
    body: impl Into<Vec<u8>>,
    signatures: &[&str],
) -> (StatusCode, Value) {
    let mut req = Request::post("/webhooks/bookings");
    for signature in signatures {
        req = req.header("x-rally-signature", *signature);
    }
    send(router, req.body(Body::from(body.into())).unwrap()).await
}

/// Posts `body` correctly signed with the test secret.
async fn post_webhook(db: &TestDb, body: impl AsRef<[u8]>) -> (StatusCode, Value) {
    let body = body.as_ref().to_vec();
    let signature = sign(WEBHOOK_SECRET, &body);
    post_with(app(test_state(db)), body, &[&signature]).await
}

fn event_count(db: &TestDb) -> i64 {
    db.connect()
        .query_row("SELECT count(*) FROM events", [], |row| row.get(0))
        .unwrap()
}

fn count_rows(db: &TestDb) -> i64 {
    db.connect()
        .query_row("SELECT count(*) FROM daily_city_counts", [], |row| row.get(0))
        .unwrap()
}

fn accepted() -> (StatusCode, Value) {
    (StatusCode::ACCEPTED, json!({"status": "accepted"}))
}

fn duplicate() -> (StatusCode, Value) {
    (StatusCode::OK, json!({"status": "duplicate"}))
}

fn error(status: StatusCode, code: &str) -> (StatusCode, Value) {
    (status, json!({"error": code}))
}

/// The default event with `field` replaced (or removed when `value` is None).
fn with_field(field: &str, value: Option<Value>) -> String {
    let mut event: serde_json::Map<String, Value> = serde_json::from_str(BODY).unwrap();
    match value {
        Some(value) => event.insert(field.to_string(), value),
        None => event.remove(field),
    };
    serde_json::to_string(&event).unwrap()
}

/// The default body padded with spaces before its closing brace to `len` bytes.
fn padded(len: usize) -> Vec<u8> {
    let mut body = BODY.as_bytes()[..BODY.len() - 1].to_vec();
    body.resize(len - 1, b' ');
    body.push(b'}');
    assert_eq!(body.len(), len);
    body
}

struct StoredRow {
    seq: i64,
    event_id: String,
    body: Vec<u8>,
    event_type: String,
    city: String,
    occurred_at: String,
    received_at: String,
    processed_at: Option<String>,
    outcome: Option<String>,
}

/// Reads a row back over a fresh `db::connect`.
fn stored_row(db: &TestDb, event_id: &str) -> StoredRow {
    db::connect(&db.path)
        .unwrap()
        .query_row(
            "SELECT seq, event_id, body, event_type, city, occurred_at, received_at, processed_at, outcome FROM events WHERE event_id = ?1",
            [event_id],
            |row| {
                Ok(StoredRow {
                    seq: row.get(0)?,
                    event_id: row.get(1)?,
                    body: row.get(2)?,
                    event_type: row.get(3)?,
                    city: row.get(4)?,
                    occurred_at: row.get(5)?,
                    received_at: row.get(6)?,
                    processed_at: row.get(7)?,
                    outcome: row.get(8)?,
                })
            },
        )
        .unwrap()
}

// AC-1

#[tokio::test]
async fn correct_signature_is_accepted() {
    let db = TestDb::new();
    assert_eq!(post_webhook(&db, BODY).await, accepted());
    assert_eq!(event_count(&db), 1);
}

#[tokio::test]
async fn upper_case_hex_signature_is_accepted() {
    let db = TestDb::new();
    let signature = sign(WEBHOOK_SECRET, BODY.as_bytes());
    let upper = format!("sha256={}", signature["sha256=".len()..].to_uppercase());
    assert_eq!(post_with(app(test_state(&db)), BODY, &[&upper]).await, accepted());
    assert_eq!(event_count(&db), 1);
}

#[tokio::test]
async fn bad_signatures_are_refused_and_store_nothing() {
    let right = sign(WEBHOOK_SECRET, BODY.as_bytes());
    let hex = &right["sha256=".len()..];
    let other = sign("another-secret", BODY.as_bytes());
    let non_hex = format!("sha256={}zz", &hex[..hex.len() - 2]);
    let cases: Vec<(&str, Vec<String>)> = vec![
        ("no header", vec![]),
        ("other secret", vec![other.clone()]),
        ("sha1 prefix", vec![format!("sha1={hex}")]),
        ("upper-case prefix", vec![format!("SHA256={hex}")]),
        ("no prefix", vec![hex.to_string()]),
        ("non-hex characters", vec![non_hex]),
        ("truncated", vec![format!("sha256={}", &hex[..hex.len() - 2])]),
        ("two headers", vec![right.clone(), other.clone()]),
    ];
    for (name, signatures) in cases {
        let db = TestDb::new();
        let signatures: Vec<&str> = signatures.iter().map(String::as_str).collect();
        assert_eq!(
            post_with(app(test_state(&db)), BODY, &signatures).await,
            error(StatusCode::UNAUTHORIZED, "invalid_signature"),
            "{name}"
        );
        assert_eq!(event_count(&db), 0, "{name}");
    }
}

// AC-2

#[tokio::test]
async fn signature_is_checked_on_raw_bytes_before_parsing() {
    let db = TestDb::new();
    let wrong = sign("another-secret", b"not json");
    assert_eq!(
        post_with(app(test_state(&db)), "not json", &[&wrong]).await,
        error(StatusCode::UNAUTHORIZED, "invalid_signature")
    );

    let spaced = BODY.replacen(",", ", ", 1);
    let default_signature = sign(WEBHOOK_SECRET, BODY.as_bytes());
    assert_eq!(
        post_with(app(test_state(&db)), spaced, &[&default_signature]).await,
        error(StatusCode::UNAUTHORIZED, "invalid_signature")
    );

    assert_eq!(
        post_webhook(&db, "not json").await,
        error(StatusCode::BAD_REQUEST, "invalid_payload")
    );
    assert_eq!(event_count(&db), 0);
}

// AC-3

#[tokio::test]
async fn body_of_exactly_16_kib_is_accepted() {
    let db = TestDb::new();
    assert_eq!(post_webhook(&db, padded(16 * 1024)).await, accepted());
    assert_eq!(stored_row(&db, "evt_123").body, padded(16 * 1024));
}

#[tokio::test]
async fn body_over_16_kib_is_refused_with_content_length() {
    let db = TestDb::new();
    let body = padded(16 * 1024 + 1);
    let signature = sign(WEBHOOK_SECRET, &body);
    let req = Request::post("/webhooks/bookings")
        .header("x-rally-signature", signature)
        .header("content-length", body.len())
        .body(Body::from(body))
        .unwrap();
    assert_eq!(
        send(app(test_state(&db)), req).await,
        error(StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large")
    );
    assert_eq!(event_count(&db), 0);
}

#[tokio::test]
async fn streamed_body_over_16_kib_is_refused() {
    let db = TestDb::new();
    let body = padded(16 * 1024 + 1);
    let signature = sign(WEBHOOK_SECRET, &body);
    let req = Request::post("/webhooks/bookings")
        .header("x-rally-signature", signature)
        .body(streamed(body))
        .unwrap();
    assert!(req.headers().get("content-length").is_none());
    assert_eq!(
        send(app(test_state(&db)), req).await,
        error(StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large")
    );
    assert_eq!(event_count(&db), 0);
}

#[tokio::test]
async fn streamed_body_of_exactly_16_kib_is_accepted() {
    let db = TestDb::new();
    let body = padded(16 * 1024);
    let signature = sign(WEBHOOK_SECRET, &body);
    let req = Request::post("/webhooks/bookings")
        .header("x-rally-signature", signature)
        .body(streamed(body))
        .unwrap();
    assert_eq!(send(app(test_state(&db)), req).await, accepted());
    assert_eq!(event_count(&db), 1);
}

/// A streamed body with no known length (no `Content-Length`), built from
/// axum's own data stream so no extra crate is needed.
fn streamed(body: Vec<u8>) -> Body {
    Body::from_stream(Body::from(body).into_data_stream())
}

// AC-4

#[tokio::test]
async fn invalid_payloads_are_refused_and_store_nothing() {
    let mut cases: Vec<(String, String)> = vec![
        ("array".into(), "[]".into()),
        ("empty object".into(), "{}".into()),
    ];
    for field in ["eventId", "type", "city", "occurredAt"] {
        cases.push((format!("missing {field}"), with_field(field, None)));
    }
    cases.extend([
        ("numeric city".into(), with_field("city", Some(json!(7)))),
        ("lower-case city".into(), with_field("city", Some(json!("hoboken")))),
        ("unknown city".into(), with_field("city", Some(json!("Denver")))),
        ("empty eventId".into(), with_field("eventId", Some(json!("")))),
        (
            "space-separated occurredAt".into(),
            with_field("occurredAt", Some(json!("2026-03-08 23:59:30"))),
        ),
        ("word occurredAt".into(), with_field("occurredAt", Some(json!("yesterday")))),
    ]);
    for (name, body) in cases {
        let db = TestDb::new();
        assert_eq!(
            post_webhook(&db, &body).await,
            error(StatusCode::BAD_REQUEST, "invalid_payload"),
            "{name}: {body}"
        );
        assert_eq!(event_count(&db), 0, "{name}");
    }
}

#[tokio::test]
async fn extra_fields_are_accepted() {
    let db = TestDb::new();
    let body = with_field("source", Some(json!("partner-a")));
    assert_eq!(post_webhook(&db, &body).await, accepted());
}

// AC-5

#[tokio::test]
async fn stored_rows_match_the_contract() {
    let db = TestDb::new();
    assert_eq!(post_webhook(&db, BODY).await, accepted());
    let first = stored_row(&db, "evt_123");
    assert_eq!(first.event_id, "evt_123");
    assert_eq!(first.body, BODY.as_bytes());
    assert_eq!(first.event_type, "booking.created");
    assert_eq!(first.city, "Hoboken");
    assert_eq!(first.occurred_at, "2026-03-08T23:59:30Z");
    assert_eq!(first.received_at, FIXED_NOW);
    assert_eq!(first.processed_at, None);
    assert_eq!(first.outcome, None);

    let second_body = r#"{"eventId":"evt_456","type":"booking.rescheduled","city":"Santa Monica","occurredAt":"2026-03-08T19:30:00-05:00"}"#;
    assert_eq!(post_webhook(&db, second_body).await, accepted());
    let second = stored_row(&db, "evt_456");
    assert!(second.seq > first.seq);
    assert_eq!(second.body, second_body.as_bytes());
    assert_eq!(second.event_type, "booking.rescheduled");
    assert_eq!(second.city, "Santa Monica");
    assert_eq!(second.occurred_at, "2026-03-08T19:30:00-05:00");
    assert_eq!(second.received_at, FIXED_NOW);
    assert_eq!((second.processed_at, second.outcome), (None, None));

    let third_body = r#"{"eventId":"evt_789","type":"booking.created","city":"Highlands Ranch","occurredAt":"2026-03-08T23:59:30Z","source":"partner-a"}"#;
    assert_eq!(post_webhook(&db, third_body).await, accepted());
    let third = stored_row(&db, "evt_789");
    assert!(third.seq > second.seq);
    assert_eq!(third.body, third_body.as_bytes());
    let stored: Value = serde_json::from_slice(&third.body).unwrap();
    assert_eq!(stored["source"], "partner-a");

    assert_eq!(count_rows(&db), 0);
}

#[test]
fn handler_uses_the_published_insert_statement() {
    let source = include_str!("../src/webhooks.rs");
    assert!(!source.contains("INSERT INTO events"));
    assert!(source.contains("db::INSERT_EVENT_SQL"));
}

// AC-6

#[tokio::test]
async fn same_bytes_are_a_duplicate() {
    let db = TestDb::new();
    assert_eq!(post_webhook(&db, BODY).await, accepted());
    let before = stored_row(&db, "evt_123");
    assert_eq!(post_webhook(&db, BODY).await, duplicate());
    let after = stored_row(&db, "evt_123");
    assert_eq!(event_count(&db), 1);
    assert_eq!(after.seq, before.seq);
    assert_eq!(after.received_at, before.received_at);
}

#[tokio::test]
async fn different_bytes_are_a_conflict() {
    let db = TestDb::new();
    assert_eq!(post_webhook(&db, BODY).await, accepted());
    let other_city = with_field("city", Some(json!("Santa Monica")));
    let other_whitespace = BODY.replacen(",", ", ", 1);
    for body in [other_city, other_whitespace] {
        assert_eq!(
            post_webhook(&db, &body).await,
            error(StatusCode::CONFLICT, "event_conflict"),
            "{body}"
        );
        assert_eq!(stored_row(&db, "evt_123").body, BODY.as_bytes());
        assert_eq!(event_count(&db), 1);
    }
}

#[tokio::test]
async fn duplicate_and_conflict_hold_for_a_new_router_over_the_same_file() {
    let db = TestDb::new();
    let first = app(test_state(&db));
    let signature = sign(WEBHOOK_SECRET, BODY.as_bytes());
    assert_eq!(post_with(first, BODY, &[&signature]).await, accepted());

    // A new state and router built over the same database file.
    let second = app(test_state(&db));
    assert_eq!(post_with(second.clone(), BODY, &[&signature]).await, duplicate());
    let changed = with_field("city", Some(json!("Santa Monica")));
    let changed_signature = sign(WEBHOOK_SECRET, changed.as_bytes());
    assert_eq!(
        post_with(second, changed, &[&changed_signature]).await,
        error(StatusCode::CONFLICT, "event_conflict")
    );
    assert_eq!(stored_row(&db, "evt_123").body, BODY.as_bytes());
    assert_eq!(event_count(&db), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ten_simultaneous_deliveries_store_one_row() {
    let db = TestDb::new();
    let router = app(test_state(&db));
    let signature = sign(WEBHOOK_SECRET, BODY.as_bytes());
    let mut set = JoinSet::new();
    for _ in 0..10 {
        let router = router.clone();
        let signature = signature.clone();
        set.spawn(async move { post_with(router, BODY, &[&signature]).await });
    }
    let mut results = Vec::new();
    while let Some(result) = set.join_next().await {
        results.push(result.unwrap());
    }
    let accepted_count = results.iter().filter(|r| **r == accepted()).count();
    let duplicate_count = results.iter().filter(|r| **r == duplicate()).count();
    assert_eq!((accepted_count, duplicate_count), (1, 9), "{results:?}");
    assert_eq!(event_count(&db), 1);
}

// AC-8

#[tokio::test]
async fn unknown_types_are_stored() {
    let db = TestDb::new();
    let body = with_field("type", Some(json!("booking.updated")));
    assert_eq!(post_webhook(&db, &body).await, accepted());
    assert_eq!(stored_row(&db, "evt_123").event_type, "booking.updated");
}

// AC-9

#[tokio::test]
async fn receiving_never_counts() {
    let db = TestDb::new();
    for id in ["evt_a", "evt_b", "evt_c"] {
        let body = with_field("eventId", Some(json!(id)));
        assert_eq!(post_webhook(&db, &body).await, accepted());
    }
    assert_eq!(event_count(&db), 3);
    let body = stats(&db, "2026-03-08").await;
    for city in body["cities"].as_array().unwrap() {
        assert_eq!(city["bookingsCreated"], 0, "{city}");
        assert_eq!(city["bookingsCancelled"], 0, "{city}");
    }
    assert_eq!(count_rows(&db), 0);
}

// AC-10: other routes are unchanged.

#[tokio::test]
async fn health_and_stats_still_work() {
    let db = TestDb::new();
    let req = Request::get("/health").body(Body::empty()).unwrap();
    assert_eq!(send(app(test_state(&db)), req).await, (StatusCode::OK, json!({"status": "ok"})));
    let req = Request::get("/stats/daily?date=2026-03-08")
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        send(app(test_state(&db)), req).await,
        error(StatusCode::UNAUTHORIZED, "unauthorized")
    );
    let body = stats(&db, "2026-03-08").await;
    assert_eq!(body["date"], "2026-03-08");
}

#[tokio::test]
async fn webhook_route_only_accepts_post() {
    let db = TestDb::new();
    let req = Request::get("/webhooks/bookings").body(Body::empty()).unwrap();
    let response = tower::ServiceExt::oneshot(app(test_state(&db)), req).await.unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
}
