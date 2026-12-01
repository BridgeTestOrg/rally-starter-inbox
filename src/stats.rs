//! `GET /stats/daily?date=YYYY-MM-DD`: one UTC day of booking counts per city.
//!
//! Order of checks: admin token first, then the date, then the read. An
//! unauthenticated caller never learns whether its query was valid.

use axum::Json;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, RawQuery, State};
use axum::http::HeaderMap;
use axum::http::header::AUTHORIZATION;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;
use time::Date;
use time::macros::format_description;

use crate::AppState;
use crate::cities::CITIES;
use crate::db;
use crate::error::ApiError;

/// The query string. Unknown keys are ignored; a repeated `date` is rejected.
#[derive(Debug, Deserialize)]
pub struct DailyQuery {
    pub date: String,
}

/// One city's counts for a day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CityCounts {
    pub city: &'static str,
    pub bookings_created: i64,
    pub bookings_cancelled: i64,
}

/// The response body.
#[derive(Debug, Serialize)]
pub struct DailyStats {
    pub date: String,
    pub cities: Vec<CityCounts>,
}

/// The handler for `GET /stats/daily`.
pub async fn daily(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(raw_query): RawQuery,
    query: Result<Query<DailyQuery>, QueryRejection>,
) -> Result<Json<DailyStats>, ApiError> {
    if !authorized(&headers, state.admin_token.as_bytes()) {
        return Err(ApiError::unauthorized());
    }

    let raw_query = raw_query.unwrap_or_default();
    if !strictly_encoded(raw_query.as_bytes()) {
        return Err(ApiError::invalid_date());
    }
    let Ok(Query(query)) = query else {
        return Err(ApiError::invalid_date());
    };
    let date = parse_date(&query.date).ok_or(ApiError::invalid_date())?;

    let db_path = state.db_path.clone();
    let read = tokio::task::spawn_blocking(move || {
        let conn = db::connect(&db_path)?;
        read_daily(&conn, date)
    })
    .await;
    let cities = match read {
        Ok(Ok(cities)) => cities,
        Ok(Err(err)) => {
            eprintln!(
                "stats/daily: database read failed: {}",
                db::describe_error(&err, &state.db_path)
            );
            return Err(ApiError::database());
        }
        Err(err) => {
            eprintln!("stats/daily: read task failed: {err}");
            return Err(ApiError::database());
        }
    };

    Ok(Json(DailyStats {
        date: query.date,
        cities,
    }))
}

/// Reads one UTC date's counts: every city in [`CITIES`] order, zero where no
/// row exists. Database and decoding errors are returned, never zeroed.
pub fn read_daily(conn: &Connection, date: Date) -> rusqlite::Result<Vec<CityCounts>> {
    let mut counts: Vec<CityCounts> = CITIES
        .iter()
        .map(|&city| CityCounts {
            city,
            bookings_created: 0,
            bookings_cancelled: 0,
        })
        .collect();

    let day = format_date(date);
    let mut stmt = conn.prepare(
        "SELECT city, bookings_created, bookings_cancelled FROM daily_city_counts WHERE date = ?1",
    )?;
    let mut rows = stmt.query([&day])?;
    while let Some(row) = rows.next()? {
        let city: String = row.get(0)?;
        if let Some(entry) = counts.iter_mut().find(|entry| entry.city == city) {
            entry.bookings_created = row.get(1)?;
            entry.bookings_cancelled = row.get(2)?;
        }
    }
    Ok(counts)
}

/// Exactly one `Authorization` header of the form `Bearer <token>`: the scheme
/// is ASCII case-insensitive, then one space, then the untrimmed token,
/// compared in constant time.
fn authorized(headers: &HeaderMap, admin_token: &[u8]) -> bool {
    let mut values = headers.get_all(AUTHORIZATION).iter();
    let (Some(value), None) = (values.next(), values.next()) else {
        return false;
    };
    let Some((scheme, rest)) = value.as_bytes().split_at_checked(b"Bearer".len()) else {
        return false;
    };
    let Some((&b' ', credential)) = rest.split_first() else {
        return false;
    };
    scheme.eq_ignore_ascii_case(b"Bearer")
        && !credential.is_empty()
        && bool::from(credential.ct_eq(admin_token))
}

/// Rejects query strings whose percent escapes are malformed or whose
/// decoded bytes are not UTF-8 (the form decoder would accept both).
fn strictly_encoded(raw: &[u8]) -> bool {
    raw.split(|&b| b == b'&').all(|pair| {
        let mut decoded = Vec::with_capacity(pair.len());
        let mut i = 0;
        while i < pair.len() {
            match pair[i] {
                b'%' => {
                    let hex = |b: u8| (b as char).to_digit(16);
                    match (pair.get(i + 1).copied().and_then(hex), pair.get(i + 2).copied().and_then(hex)) {
                        (Some(hi), Some(lo)) => decoded.push((hi * 16 + lo) as u8),
                        _ => return false,
                    }
                    i += 3;
                }
                b => {
                    decoded.push(b);
                    i += 1;
                }
            }
        }
        std::str::from_utf8(&decoded).is_ok()
    })
}

/// `YYYY-MM-DD`: exactly ten ASCII bytes, digits except `-` at positions 5
/// and 8, and a real calendar date.
fn parse_date(value: &str) -> Option<Date> {
    let bytes = value.as_bytes();
    if bytes.len() != 10 {
        return None;
    }
    let shape_ok = bytes.iter().enumerate().all(|(i, b)| match i {
        4 | 7 => *b == b'-',
        _ => b.is_ascii_digit(),
    });
    if !shape_ok {
        return None;
    }
    Date::parse(value, format_description!("[year]-[month]-[day]")).ok()
}

fn format_date(date: Date) -> String {
    date.format(format_description!("[year]-[month]-[day]"))
        .expect("a four-digit year always formats")
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn headers(values: &[&str]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for value in values {
            map.append(AUTHORIZATION, HeaderValue::from_str(value).unwrap());
        }
        map
    }

    #[test]
    fn auth_rules() {
        let token = b"tok";
        assert!(authorized(&headers(&["Bearer tok"]), token));
        assert!(authorized(&headers(&["bEaReR tok"]), token));
        for bad in [
            &[][..],
            &["Bearer tok", "Bearer tok"],
            &["Bearer"],
            &["Bearer "],
            &["Bearer  tok"],
            &["Bearer tok "],
            &["Bearertok"],
            &["Basic tok"],
            &["Bearer to"],
            &["Bearer toke"],
        ] {
            assert!(!authorized(&headers(bad), token), "{bad:?}");
        }
    }

    #[test]
    fn date_rules() {
        assert_eq!(
            parse_date("2026-03-08"),
            Some(time::macros::date!(2026 - 03 - 08))
        );
        for bad in [
            "", "2026-3-8", "20260308", "2026-02-30", "2026-03-08T00:00:00Z", "+2026-03-08",
            " 2026-03-08", "2026/03/08", "２026-03-08",
        ] {
            assert_eq!(parse_date(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn strict_encoding() {
        assert!(strictly_encoded(b""));
        assert!(strictly_encoded(b"date=2026-03-08&x=%41%c3%a9"));
        assert!(!strictly_encoded(b"date=%zz"));
        assert!(!strictly_encoded(b"date=2026-03-0%"));
        assert!(!strictly_encoded(b"date=%ff"));
    }
}
