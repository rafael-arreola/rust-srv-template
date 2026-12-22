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

    /// Construye una respuesta exitosa con estado HTTP explícito e inyecta `trace_id` del span activo.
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

    /// Construye una respuesta `200 OK` con carga `data`.
    #[inline]
    pub fn ok(data: T) -> Self {
        Self::with_status(StatusCode::OK, data)
    }

    /// Construye una respuesta `201 CREATED` con carga `data`.
    #[inline]
    pub fn created(data: T) -> Self {
        Self::with_status(StatusCode::CREATED, data)
    }
}

impl ApiResponse<()> {
    /// Construye una respuesta sin campo `data` (ej. `202 ACCEPTED` solo con `trace_id`).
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

    /// Construye una respuesta de error estructurada dentro del sobre JSON uniforme.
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
