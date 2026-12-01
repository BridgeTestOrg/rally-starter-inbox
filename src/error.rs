//! Every HTTP error the service returns, as `{"error":"<code>"}`.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;

/// An error response: a status code and a fixed error code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApiError {
    status: StatusCode,
    code: &'static str,
}

impl ApiError {
    const fn new(status: StatusCode, code: &'static str) -> Self {
        ApiError { status, code }
    }

    /// 401 `unauthorized`: missing or wrong admin token.
    pub const fn unauthorized() -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "unauthorized")
    }

    /// 400 `invalid_date`: the stats date is missing or not a real `YYYY-MM-DD`.
    pub const fn invalid_date() -> Self {
        Self::new(StatusCode::BAD_REQUEST, "invalid_date")
    }

    /// 401 `invalid_signature`: the webhook signature does not match.
    pub const fn invalid_signature() -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "invalid_signature")
    }

    /// 413 `payload_too_large`: the webhook body exceeds the limit.
    pub const fn payload_too_large() -> Self {
        Self::new(StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large")
    }

    /// 400 `invalid_payload`: the webhook body is not a valid event.
    pub const fn invalid_payload() -> Self {
        Self::new(StatusCode::BAD_REQUEST, "invalid_payload")
    }

    /// 409 `event_conflict`: an event id was reused with a different body.
    pub const fn event_conflict() -> Self {
        Self::new(StatusCode::CONFLICT, "event_conflict")
    }

    /// 500 `database_error`: storage failed.
    pub const fn database() -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "database_error")
    }

    /// The HTTP status.
    pub const fn status(&self) -> StatusCode {
        self.status
    }

    /// The error code in the body.
    pub const fn code(&self) -> &'static str {
        self.code
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": self.code }))).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_and_statuses() {
        let cases = [
            (ApiError::unauthorized(), 401, "unauthorized"),
            (ApiError::invalid_date(), 400, "invalid_date"),
            (ApiError::invalid_signature(), 401, "invalid_signature"),
            (ApiError::payload_too_large(), 413, "payload_too_large"),
            (ApiError::invalid_payload(), 400, "invalid_payload"),
            (ApiError::event_conflict(), 409, "event_conflict"),
            (ApiError::database(), 500, "database_error"),
        ];
        for (err, status, code) in cases {
            assert_eq!(err.status().as_u16(), status);
            assert_eq!(err.code(), code);
            assert_eq!(err.into_response().status().as_u16(), status);
        }
    }
}
