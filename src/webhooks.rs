//! `POST /webhooks/bookings`: receives one signed partner booking event and
//! stores it before answering.
//!
//! Order of checks, each refusal storing nothing:
//!
//! 1. **Size** — the body is read with a 16 KiB limit (this router only);
//!    an oversized body is `413 payload_too_large` whatever its signature.
//! 2. **Signature** — `X-Rally-Signature: sha256=<hex>` is an HMAC-SHA256 of
//!    the exact body bytes with `RALLY_WEBHOOK_SECRET`; anything else is
//!    `401 invalid_signature`, even when the body is not JSON.
//! 3. **Payload** — a JSON object with non-empty `eventId` and `type`, a known
//!    `city` and an RFC 3339 `occurredAt`; anything else is
//!    `400 invalid_payload`.
//! 4. **Store** — [`db::INSERT_EVENT_SQL`] in autocommit, so the row is
//!    durable before `202`. A repeated `eventId` is told apart by comparing
//!    the stored body byte for byte: equal is `200 duplicate`, different is
//!    `409 event_conflict`. The stored row is never changed.

use std::path::Path;

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use hmac::{Hmac, KeyInit, Mac};
use rusqlite::params;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Sha256;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::AppState;
use crate::cities;
use crate::clock::Clock;
use crate::db;
use crate::error::ApiError;

/// The largest accepted body, in bytes.
pub const MAX_BODY_BYTES: usize = 16 * 1024;

/// The signature header.
pub const SIGNATURE_HEADER: &str = "x-rally-signature";

const SIGNATURE_PREFIX: &[u8] = b"sha256=";

/// The webhook routes, with the 16 KiB body limit applied to them only.
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/webhooks/bookings", post(receive_booking))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
}

/// The fields the receiver checks. Unknown fields are allowed; they stay in
/// the stored body.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EventPayload {
    event_id: String,
    r#type: String,
    city: String,
    occurred_at: String,
}

/// What storing an event did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StoreOutcome {
    /// A new row was stored.
    Accepted,
    /// The same `eventId` was already stored with the same bytes.
    Duplicate,
    /// The same `eventId` was already stored with different bytes.
    Conflict,
}

/// The handler for `POST /webhooks/bookings`.
async fn receive_booking(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let body = match body {
        Ok(body) => body,
        Err(rejection) if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE => {
            return Err(ApiError::payload_too_large());
        }
        Err(_) => return Err(ApiError::invalid_payload()),
    };

    if !verify_signature(state.webhook_secret.as_ref(), &headers, &body) {
        return Err(ApiError::invalid_signature());
    }

    let payload = parse_payload(&body).ok_or(ApiError::invalid_payload())?;

    let db_path = state.db_path.clone();
    let clock = state.clock;
    let stored =
        tokio::task::spawn_blocking(move || store_event(&db_path, clock, &payload, &body)).await;
    match stored {
        Ok(Ok(StoreOutcome::Accepted)) => {
            Ok((StatusCode::ACCEPTED, Json(json!({ "status": "accepted" }))))
        }
        Ok(Ok(StoreOutcome::Duplicate)) => {
            Ok((StatusCode::OK, Json(json!({ "status": "duplicate" }))))
        }
        Ok(Ok(StoreOutcome::Conflict)) => Err(ApiError::event_conflict()),
        Ok(Err(err)) => {
            eprintln!(
                "webhooks/bookings: database write failed: {}",
                db::describe_error(&err, &state.db_path)
            );
            Err(ApiError::database())
        }
        Err(err) => {
            // The join error's panic payload is not printed: it could hold
            // request data.
            let kind = if err.is_panic() { "panicked" } else { "was cancelled" };
            eprintln!("webhooks/bookings: store task {kind}");
            Err(ApiError::database())
        }
    }
}

/// Whether `headers` carry exactly one `X-Rally-Signature` of the form
/// `sha256=<64 hex digits>` (either case) that is the HMAC-SHA256 of `body`
/// under `secret`. The MAC is checked with the library's constant-time
/// `verify_slice`. Any other shape gives `false`.
pub fn verify_signature(secret: &[u8], headers: &HeaderMap, body: &[u8]) -> bool {
    let mut values = headers.get_all(SIGNATURE_HEADER).iter();
    let (Some(value), None) = (values.next(), values.next()) else {
        return false;
    };
    let value = value.as_bytes();
    if !value.is_ascii() {
        return false;
    }
    let Some(hex_digits) = value.strip_prefix(SIGNATURE_PREFIX) else {
        return false;
    };
    let mut expected = [0u8; 32];
    if hex::decode_to_slice(hex_digits, &mut expected).is_err() {
        return false;
    }
    let Ok(mut mac) = <Hmac<Sha256> as KeyInit>::new_from_slice(secret) else {
        return false;
    };
    mac.update(body);
    mac.verify_slice(&expected).is_ok()
}

/// Parses and checks a signed body. Only a JSON object is accepted (serde
/// would otherwise accept a positional array for a struct).
fn parse_payload(body: &[u8]) -> Option<EventPayload> {
    let first = body
        .iter()
        .find(|b| !matches!(b, b' ' | b'\t' | b'\n' | b'\r'))?;
    if *first != b'{' {
        return None;
    }
    let payload: EventPayload = serde_json::from_slice(body).ok()?;
    let valid = !payload.event_id.is_empty()
        && !payload.r#type.is_empty()
        && cities::is_known_city(&payload.city)
        && OffsetDateTime::parse(&payload.occurred_at, &Rfc3339).is_ok();
    valid.then_some(payload)
}

/// Stores the event by the RIN-2 stored-row contract: insert first (the
/// UNIQUE `event_id` decides "new or not", never a read before the write),
/// then, only if nothing was inserted, compare the stored body.
fn store_event(
    path: &Path,
    clock: Clock,
    payload: &EventPayload,
    body: &[u8],
) -> rusqlite::Result<StoreOutcome> {
    let conn = db::connect(path)?;
    let changed = conn.execute(
        db::INSERT_EVENT_SQL,
        params![
            payload.event_id,
            body,
            payload.r#type,
            payload.city,
            payload.occurred_at,
            clock.now_rfc3339()
        ],
    )?;
    match changed {
        1 => Ok(StoreOutcome::Accepted),
        0 => {
            let stored: Vec<u8> = conn.query_row(
                "SELECT body FROM events WHERE event_id = ?1",
                [&payload.event_id],
                |row| row.get(0),
            )?;
            if stored == body {
                Ok(StoreOutcome::Duplicate)
            } else {
                Ok(StoreOutcome::Conflict)
            }
        }
        n => Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_ERROR),
            Some(format!("event insert changed {n} rows")),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    const SECRET: &[u8] = b"test-webhook-secret";
    const BODY: &[u8] = br#"{"eventId":"evt_123","type":"booking.created","city":"Hoboken","occurredAt":"2026-03-08T23:59:30Z"}"#;

    fn hex_mac(secret: &[u8], body: &[u8]) -> String {
        let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(secret).unwrap();
        mac.update(body);
        hex::encode(mac.finalize().into_bytes())
    }

    fn headers(values: &[&[u8]]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for value in values {
            map.append(SIGNATURE_HEADER, HeaderValue::from_bytes(value).unwrap());
        }
        map
    }

    fn check(values: &[&[u8]]) -> bool {
        verify_signature(SECRET, &headers(values), BODY)
    }

    #[test]
    fn accepts_the_right_signature_in_either_case() {
        let hex = hex_mac(SECRET, BODY);
        assert!(check(&[format!("sha256={hex}").as_bytes()]));
        assert!(check(&[format!("sha256={}", hex.to_uppercase()).as_bytes()]));
    }

    #[test]
    fn rejects_wrong_or_malformed_signatures() {
        let hex = hex_mac(SECRET, BODY);
        let other = hex_mac(b"another-secret", BODY);
        let cases: Vec<Vec<u8>> = vec![
            format!("sha256={other}").into(),
            format!("sha1={hex}").into(),
            format!("SHA256={hex}").into(),
            hex.clone().into(),
            format!("sha256= {hex}").into(),
            format!("sha256={hex} ").into(),
            format!("sha256={}", &hex[..hex.len() - 2]).into(),
            format!("sha256={hex}00").into(),
            format!("sha256={}zz", &hex[..hex.len() - 2]).into(),
            b"sha256=".to_vec(),
            Vec::new(),
        ];
        for case in &cases {
            assert!(!check(&[case]), "{:?}", String::from_utf8_lossy(case));
        }
    }

    #[test]
    fn rejects_non_ascii_values() {
        let hex = hex_mac(SECRET, BODY);
        let mut value = format!("sha256={hex}").into_bytes();
        value.push(0xE9);
        assert!(!check(&[&value]));
    }

    #[test]
    fn requires_exactly_one_header() {
        let right = format!("sha256={}", hex_mac(SECRET, BODY));
        let wrong = format!("sha256={}", hex_mac(b"x", BODY));
        assert!(!check(&[]));
        assert!(!check(&[right.as_bytes(), wrong.as_bytes()]));
        assert!(!check(&[right.as_bytes(), right.as_bytes()]));
    }

    #[test]
    fn signs_the_exact_bytes() {
        let header = format!("sha256={}", hex_mac(SECRET, BODY));
        let mut spaced = BODY.to_vec();
        spaced.insert(BODY.iter().position(|&b| b == b',').unwrap() + 1, b' ');
        assert!(!verify_signature(SECRET, &headers(&[header.as_bytes()]), &spaced));
    }

    #[test]
    fn payload_rules() {
        assert!(parse_payload(BODY).is_some());
        assert!(parse_payload(b" \n{\"eventId\":\"e\",\"type\":\"x\",\"city\":\"Hoboken\",\"occurredAt\":\"2026-03-08T19:30:00-05:00\",\"extra\":1}").is_some());
        for bad in [
            &b"[]"[..],
            b"{}",
            b"not json",
            br#"["e","booking.created","Hoboken","2026-03-08T23:59:30Z"]"#,
            br#"{"eventId":"","type":"booking.created","city":"Hoboken","occurredAt":"2026-03-08T23:59:30Z"}"#,
            br#"{"eventId":"e","type":"","city":"Hoboken","occurredAt":"2026-03-08T23:59:30Z"}"#,
            br#"{"eventId":"e","type":"t","city":"hoboken","occurredAt":"2026-03-08T23:59:30Z"}"#,
            br#"{"eventId":"e","type":"t","city":"Hoboken","occurredAt":"2026-03-08 23:59:30"}"#,
        ] {
            assert!(parse_payload(bad).is_none(), "{:?}", String::from_utf8_lossy(bad));
        }
    }
}
