use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Serialize;

use super::active_trace_id;

/// Sobre uniforme gobernado por `engine`:
/// - Éxito: `{ "trace_id": "...", "data": ... }`
/// - Error simple: `{ "trace_id": "...", "code": "NOT_FOUND", "cause": "User not found..." }`
/// - Error con detalles: `{ "trace_id": "...", "code": "...", "cause": "...", "details": { ... } }`
#[derive(Debug, Serialize)]
pub struct ApiResponse<T> {
    pub trace_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cause: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
    #[serde(skip)]
    pub status: StatusCode,
}

impl<T: Serialize> IntoResponse for ApiResponse<T> {
    fn into_response(self) -> Response {
        let status = self.status;
        if matches!(status, StatusCode::NO_CONTENT | StatusCode::NOT_MODIFIED) {
            return status.into_response();
        }

        (status, Json(self)).into_response()
    }
}

impl<T> ApiResponse<T> {
    fn current_trace_id() -> Option<String> {
        if let Some(id) = active_trace_id() {
            return Some(id);
        }

        tracing::error!(
            "ApiResponse built outside of a request span: trace_id is null (wiring defect)"
        );
        None
    }

    pub fn with_status(status: StatusCode, data: T) -> Self {
        Self {
            trace_id: Self::current_trace_id(),
            data: Some(data),
            code: None,
            cause: None,
            details: None,
            status,
        }
    }

    #[inline]
    pub fn ok(data: T) -> Self {
        Self::with_status(StatusCode::OK, data)
    }

    #[inline]
    pub fn created(data: T) -> Self {
        Self::with_status(StatusCode::CREATED, data)
    }
}

impl ApiResponse<()> {
    pub fn empty(status: StatusCode) -> Self {
        Self {
            trace_id: Self::current_trace_id(),
            data: None,
            code: None,
            cause: None,
            details: None,
            status,
        }
    }

    pub fn error(
        code: &'static str,
        cause: String,
        details: Option<serde_json::Value>,
        status: StatusCode,
    ) -> Self {
        Self {
            trace_id: Self::current_trace_id(),
            data: None,
            code: Some(code),
            cause: Some(cause),
            details,
            status,
        }
    }
}
