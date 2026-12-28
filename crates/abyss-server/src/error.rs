//! API errors and their JSON/status mapping.

use abyss_core::api::{ErrorBody, ErrorCode, ErrorDetail};
use abyss_core::ExplorerError;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};

/// Seconds a client should wait before asking again for a pending (202) answer.
const PENDING_RETRY_AFTER_S: &str = "2";

/// An error that renders as `{"error":{"code","message"}}` with a status.
#[derive(Debug, Clone)]
pub struct ApiError {
    status: StatusCode,
    code: ErrorCode,
    message: String,
}

/// HTTP status for an error code.
#[must_use]
pub fn status_of(code: ErrorCode) -> StatusCode {
    match code {
        ErrorCode::NotFound => StatusCode::NOT_FOUND,
        ErrorCode::BadRequest | ErrorCode::TooLarge => StatusCode::BAD_REQUEST,
        ErrorCode::Upstream => StatusCode::BAD_GATEWAY,
        ErrorCode::Timeout => StatusCode::GATEWAY_TIMEOUT,
        ErrorCode::TooBusy => StatusCode::SERVICE_UNAVAILABLE,
        ErrorCode::Pending => StatusCode::ACCEPTED,
    }
}

impl ApiError {
    /// An error with the canonical status of `code`.
    #[must_use]
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            status: status_of(code),
            code,
            message: message.into(),
        }
    }

    /// 400 `bad_request`.
    #[must_use]
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::BadRequest, message)
    }

    /// 404 `not_found`.
    #[must_use]
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::NotFound, message)
    }

    /// 503 `too_busy`.
    #[must_use]
    pub fn too_busy(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::TooBusy, message)
    }

    /// 504 `timeout`.
    #[must_use]
    pub fn timeout(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Timeout, message)
    }

    /// 501 with the `upstream` code (the contract has no dedicated code).
    #[must_use]
    pub fn not_implemented(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_IMPLEMENTED,
            code: ErrorCode::Upstream,
            message: message.into(),
        }
    }

    /// 405 with the `bad_request` code.
    #[must_use]
    pub fn method_not_allowed() -> Self {
        Self {
            status: StatusCode::METHOD_NOT_ALLOWED,
            code: ErrorCode::BadRequest,
            message: "method not allowed".to_owned(),
        }
    }

    /// The HTTP status.
    #[must_use]
    pub fn status(&self) -> StatusCode {
        self.status
    }
}

impl From<ExplorerError> for ApiError {
    fn from(err: ExplorerError) -> Self {
        let message = match &err {
            ExplorerError::NotFound(m)
            | ExplorerError::BadRequest(m)
            | ExplorerError::Upstream(m)
            | ExplorerError::Timeout(m)
            | ExplorerError::TooBusy(m)
            | ExplorerError::TooLarge(m)
            | ExplorerError::Pending(m) => m.clone(),
        };
        Self::new(err.code(), message)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = ErrorBody {
            error: ErrorDetail {
                code: self.code,
                message: self.message,
            },
        };
        let bytes = serde_json::to_vec(&body).unwrap_or_else(|_| {
            br#"{"error":{"code":"upstream","message":"serialization failed"}}"#.to_vec()
        });
        let mut response = Response::new(axum::body::Body::from(bytes));
        *response.status_mut() = self.status;
        let headers = response.headers_mut();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        if self.code == ErrorCode::Pending {
            headers.insert(
                header::RETRY_AFTER,
                HeaderValue::from_static(PENDING_RETRY_AFTER_S),
            );
        }
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explorer_errors_map_to_documented_statuses() {
        let cases = [
            (
                ExplorerError::NotFound(String::new()),
                StatusCode::NOT_FOUND,
            ),
            (
                ExplorerError::BadRequest(String::new()),
                StatusCode::BAD_REQUEST,
            ),
            (
                ExplorerError::Upstream(String::new()),
                StatusCode::BAD_GATEWAY,
            ),
            (
                ExplorerError::Timeout(String::new()),
                StatusCode::GATEWAY_TIMEOUT,
            ),
            (
                ExplorerError::TooBusy(String::new()),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (ExplorerError::Pending(String::new()), StatusCode::ACCEPTED),
            (
                ExplorerError::TooLarge(String::new()),
                StatusCode::BAD_REQUEST,
            ),
        ];
        for (err, status) in cases {
            assert_eq!(ApiError::from(err).status(), status);
        }
    }

    #[test]
    fn pending_answers_ask_the_client_to_retry() {
        let response = ApiError::from(ExplorerError::Pending("resolving".into())).into_response();
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        assert_eq!(
            response.headers()[header::RETRY_AFTER],
            PENDING_RETRY_AFTER_S
        );
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    }
}
