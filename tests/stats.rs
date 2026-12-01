mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{ADMIN_TOKEN, TestDb, send, stats, test_state};
use rally_inbox::app;
use serde_json::{Value, json};

async fn get(db: &TestDb, query: &str, auth: &[&str]) -> (StatusCode, Value) {
    let mut req = Request::get(format!("/stats/daily{query}"));
    for value in auth {
        req = req.header("authorization", *value);
    }
    send(app(test_state(db)), req.body(Body::empty()).unwrap()).await
}

fn bearer() -> String {
    format!("Bearer {ADMIN_TOKEN}")
}

fn zeros(date: &str) -> Value {
    json!({
        "date": date,
        "cities": [
            {"city": "Highlands Ranch", "bookingsCreated": 0, "bookingsCancelled": 0},
            {"city": "Hoboken", "bookingsCreated": 0, "bookingsCancelled": 0},
            {"city": "Santa Monica", "bookingsCreated": 0, "bookingsCancelled": 0}
        ]
    })
}

// AC-3
#[tokio::test]
async fn empty_database_returns_zeros_for_every_city() {
    let db = TestDb::new();
    assert_eq!(stats(&db, "2026-03-08").await, zeros("2026-03-08"));
}

// AC-4
#[tokio::test]
async fn bad_credentials_are_unauthorized() {
    let db = TestDb::new();
    let long = format!("Bearer {ADMIN_TOKEN}x");
    let short = format!("Bearer {}", &ADMIN_TOKEN[..ADMIN_TOKEN.len() - 1]);
    let basic = format!("Basic {ADMIN_TOKEN}");
    let double_space = format!("Bearer  {ADMIN_TOKEN}");
    let cases: Vec<Vec<&str>> = vec![
        vec![],
        vec!["Bearer wrong"],
        vec!["Bearer "],
        vec!["Bearer"],
        vec![&basic],
        vec![&long],
        vec![&short],
        vec![&double_space],
    ];
    for auth in cases {
        let (status, body) = get(&db, "?date=2026-03-08", &auth).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "auth {auth:?}");
        assert_eq!(body, json!({"error": "unauthorized"}), "auth {auth:?}");
    }
}

#[tokio::test]
async fn more_than_one_authorization_header_is_unauthorized() {
    let db = TestDb::new();
    let right = bearer();
    for auth in [[right.as_str(), right.as_str()], [right.as_str(), "Bearer wrong"]] {
        let (status, body) = get(&db, "?date=2026-03-08", &auth).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body, json!({"error": "unauthorized"}));
    }
}

#[tokio::test]
async fn scheme_is_case_insensitive() {
    let db = TestDb::new();
    let lower = format!("bearer {ADMIN_TOKEN}");
    let (status, body) = get(&db, "?date=2026-03-08", &[&lower]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, zeros("2026-03-08"));
}

#[tokio::test]
async fn auth_is_checked_before_the_date() {
    let db = TestDb::new();
    for query in ["?date=nope", "", "?date=%zz", "?date=a&date=b"] {
        let (status, body) = get(&db, query, &[]).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "query {query:?}");
        assert_eq!(body, json!({"error": "unauthorized"}));
        let (status, _) = get(&db, query, &["Bearer wrong"]).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "query {query:?}");
    }
}

// AC-5
#[tokio::test]
async fn invalid_dates_are_rejected_after_auth() {
    let db = TestDb::new();
    let auth = bearer();
    for query in [
        "",
        "?",
        "?other=1",
        "?date=",
        "?date=2026-3-8",
        "?date=20260308",
        "?date=2026-02-30",
        "?date=2026-03-08T00:00:00Z",
        "?date=+2026-03-08",
        "?date=%2B2026-03-08",
        "?date=2026-03-08&date=2026-03-09",
        "?date=2026-03-0%",
        "?date=%zz",
        "?date=2026-03-08&x=%ff",
        "?date=%EF%BC%92026-03-08",
    ] {
        let (status, body) = get(&db, query, &[&auth]).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "query {query:?}");
        assert_eq!(body, json!({"error": "invalid_date"}), "query {query:?}");
    }
}

#[tokio::test]
async fn unknown_query_keys_are_ignored_and_encoding_is_decoded() {
    let db = TestDb::new();
    let auth = bearer();
    for query in ["?date=2026-03-08&city=Hoboken", "?x=1&date=2026%2D03%2D08"] {
        let (status, body) = get(&db, query, &[&auth]).await;
        assert_eq!(status, StatusCode::OK, "query {query:?}");
        assert_eq!(body, zeros("2026-03-08"));
    }
}

// AC-6
#[tokio::test]
async fn stats_read_counts_by_utc_date() {
    let db = TestDb::new();
    let conn = db.connect();
    conn.execute_batch(
        "INSERT INTO daily_city_counts (date, city, bookings_created, bookings_cancelled) VALUES
           ('2026-03-08', 'Hoboken', 2, 1),
           ('2026-03-09', 'Santa Monica', 5, 0);",
    )
    .unwrap();

    assert_eq!(
        stats(&db, "2026-03-08").await,
        json!({
            "date": "2026-03-08",
            "cities": [
                {"city": "Highlands Ranch", "bookingsCreated": 0, "bookingsCancelled": 0},
                {"city": "Hoboken", "bookingsCreated": 2, "bookingsCancelled": 1},
                {"city": "Santa Monica", "bookingsCreated": 0, "bookingsCancelled": 0}
            ]
        })
    );
    assert_eq!(
        stats(&db, "2026-03-09").await,
        json!({
            "date": "2026-03-09",
            "cities": [
                {"city": "Highlands Ranch", "bookingsCreated": 0, "bookingsCancelled": 0},
                {"city": "Hoboken", "bookingsCreated": 0, "bookingsCancelled": 0},
                {"city": "Santa Monica", "bookingsCreated": 5, "bookingsCancelled": 0}
            ]
        })
    );
    assert_eq!(stats(&db, "2026-03-10").await, zeros("2026-03-10"));
}

#[tokio::test]
async fn database_failure_is_a_database_error() {
    let db = TestDb::new();
    db.connect()
        .execute_batch("DROP TABLE daily_city_counts;")
        .unwrap();
    let (status, body) = get(&db, "?date=2026-03-08", &[&bearer()]).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body, json!({"error": "database_error"}));
}
