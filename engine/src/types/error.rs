use std::fmt;
use std::panic::Location;

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Serialize;

use crate::response::ApiResponse;

/// Nivel de severidad con el que `AppError` se registra en logs estructurados al serializarse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorSeverity {
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone)]
struct AppErrorInner {
    status: StatusCode,
    code: &'static str,
    public_message: String,
    internal_detail: Option<String>,
    origin: String,
    details: Option<serde_json::Value>,
    severity: ErrorSeverity,
}

/// Contenedor unificado de error gobernado por `StatusCode` con origen automático (`#[track_caller]`):
/// - `origin`: archivo y línea exactos donde nació el error.
/// - `details`: datos estructurados opcionales enviados al cliente en `error.details`.
#[derive(Debug, Clone)]
pub struct AppError(Box<AppErrorInner>);

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {} (at {})", self.0.code, self.0.public_message, self.0.origin)?;
        if let Some(ref detail) = self.0.internal_detail {
            write!(f, " | internal: {detail}")?;
        }
        Ok(())
    }
}

impl std::error::Error for AppError {}

fn default_code(status: StatusCode) -> &'static str {
    match status {
        StatusCode::BAD_REQUEST => "INVALID_INPUT",
        StatusCode::UNAUTHORIZED => "UNAUTHORIZED",
        StatusCode::FORBIDDEN => "FORBIDDEN",
        StatusCode::NOT_FOUND => "NOT_FOUND",
        StatusCode::METHOD_NOT_ALLOWED => "METHOD_NOT_ALLOWED",
        StatusCode::CONFLICT => "CONFLICT",
        StatusCode::PAYLOAD_TOO_LARGE => "PAYLOAD_TOO_LARGE",
        StatusCode::UNSUPPORTED_MEDIA_TYPE => "UNSUPPORTED_MEDIA_TYPE",
        StatusCode::UNPROCESSABLE_ENTITY => "BUSINESS_RULE_VIOLATION",
        StatusCode::TOO_MANY_REQUESTS => "TOO_MANY_REQUESTS",
        StatusCode::BAD_GATEWAY => "EXTERNAL_SERVICE_UNAVAILABLE",
        StatusCode::SERVICE_UNAVAILABLE => "SERVICE_UNAVAILABLE",
        StatusCode::GATEWAY_TIMEOUT => "TIMEOUT",
        _ if status.is_server_error() => "INTERNAL_ERROR",
        _ => "REQUEST_ERROR",
    }
}

fn default_severity(status: StatusCode) -> ErrorSeverity {
    if status.is_server_error() {
        ErrorSeverity::Error
    } else if matches!(
        status,
        StatusCode::UNAUTHORIZED
            | StatusCode::FORBIDDEN
            | StatusCode::UNPROCESSABLE_ENTITY
            | StatusCode::TOO_MANY_REQUESTS
    ) {
        ErrorSeverity::Warn
    } else {
        ErrorSeverity::Info
    }
}

impl AppError {
    #[track_caller]
    fn build(
        status: StatusCode,
        code: &'static str,
        public_message: String,
        internal_detail: Option<String>,
        loc: &'static Location<'static>,
    ) -> Self {
        Self(Box::new(AppErrorInner {
            status,
            code,
            public_message,
            internal_detail,
            origin: format!("{}:{}", loc.file(), loc.line()),
            details: None,
            severity: default_severity(status),
        }))
    }

    /// Crea un error desde cualquier `StatusCode` o entero HTTP (`409`, `429`, `503`...), deduciendo
    /// automáticamente el código estándar, severidad y censura de errores `5xx`.
    #[track_caller]
    pub fn status(code: impl TryInto<StatusCode>, message: impl Into<String>) -> Self {
        let status = code.try_into().unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let msg = message.into();
        let (public_message, internal_detail) = if status.is_server_error() {
            ("An internal error occurred. Use the trace_id to report it.".to_string(), Some(msg))
        } else {
            (msg, None)
        };
        Self::build(
            status,
            default_code(status),
            public_message,
            internal_detail,
            Location::caller(),
        )
    }

    /// Devuelve el código semántico expuesto en `error.code`.
    pub fn code(&self) -> &'static str {
        self.0.code
    }

    /// Devuelve la ubicación (`archivo:línea`) capturada en la creación del error.
    pub fn origin(&self) -> &str {
        &self.0.origin
    }

    /// Devuelve el código de estado HTTP asociado al error.
    pub fn status_code(&self) -> StatusCode {
        self.0.status
    }

    /// Devuelve la severidad con la que se emitirá el registro en logs.
    pub fn severity(&self) -> ErrorSeverity {
        self.0.severity
    }

    /// Devuelve el mensaje público seguro para responder en `error.cause`.
    pub fn public_message(&self) -> String {
        self.0.public_message.clone()
    }

    /// Devuelve los detalles estructurados opcionales expuestos en `error.details`.
    pub fn details(&self) -> Option<&serde_json::Value> {
        self.0.details.as_ref()
    }

    /// Devuelve el detalle técnico interno junto con `origin`, exclusivo para logs y diagnóstico.
    pub fn internal_detail(&self) -> String {
        if let Some(ref detail) = self.0.internal_detail {
            format!("{} ({detail})", self.0.origin)
        } else {
            format!("{}: {}", self.0.origin, self.0.public_message)
        }
    }

    /// Sobrescribe el código semántico devuelto en `error.code` (ej. `"INSUFFICIENT_STOCK"`).
    pub fn with_code(mut self, code: &'static str) -> Self {
        self.0.code = code;
        self
    }

    /// Sobrescribe el mensaje público enviado al cliente en `error.cause`.
    pub fn with_public(mut self, message: impl Into<String>) -> Self {
        self.0.public_message = message.into();
        self
    }

    /// Adjunta un detalle técnico privado exclusivo para consola/logs internos.
    pub fn with_internal(mut self, detail: impl Into<String>) -> Self {
        self.0.internal_detail = Some(detail.into());
        self
    }

    /// Adjunta datos estructurados públicos en `error.details`.
    pub fn with_details<D: Serialize>(mut self, details: D) -> Self {
        match serde_json::to_value(details) {
            Ok(val) => self.0.details = Some(val),
            Err(e) => {
                tracing::warn!(error = %e, "Failed to serialize custom error details");
            }
        }
        self
    }

    fn emit_log(&self) {
        let detail = self.internal_detail();
        match self.0.severity {
            ErrorSeverity::Error => {
                tracing::error!(
                    error.code = %self.0.code,
                    error.message = %self.0.public_message,
                    error.origin = %self.0.origin,
                    error.detail = %detail,
                    http.status_code = self.0.status.as_u16(),
                    "HTTP request error"
                );
            }
            ErrorSeverity::Warn => {
                tracing::warn!(
                    error.code = %self.0.code,
                    error.message = %self.0.public_message,
                    error.origin = %self.0.origin,
                    error.detail = %detail,
                    http.status_code = self.0.status.as_u16(),
                    "HTTP request rejected"
                );
            }
            ErrorSeverity::Info => {
                tracing::info!(
                    error.code = %self.0.code,
                    error.message = %self.0.public_message,
                    error.origin = %self.0.origin,
                    error.detail = %detail,
                    http.status_code = self.0.status.as_u16(),
                    "HTTP request rejected"
                );
            }
        }
    }

    /// Construye un error con mensaje público controlado y detalle técnico censurado para logs internos.
    #[track_caller]
    pub fn censored(
        status: impl TryInto<StatusCode>,
        code: &'static str,
        public_message: impl Into<String>,
        internal_detail: impl Into<String>,
    ) -> Self {
        let status = status.try_into().unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        Self::build(
            status,
            code,
            public_message.into(),
            Some(internal_detail.into()),
            Location::caller(),
        )
    }

    /// Construye un error `404 NOT_FOUND` para un recurso ausente.
    #[track_caller]
    pub fn not_found(entity: &'static str, id: impl Into<String>) -> Self {
        Self::build(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            format!("{entity} not found: {}", id.into()),
            None,
            Location::caller(),
        )
    }

    /// Construye un error `409 ALREADY_EXISTS` ante colisiones de unicidad o idempotencia.
    #[track_caller]
    pub fn already_exists(entity: &'static str, details: impl Into<String>) -> Self {
        Self::build(
            StatusCode::CONFLICT,
            "ALREADY_EXISTS",
            format!("{entity} already exists: {}", details.into()),
            None,
            Location::caller(),
        )
    }

    /// Construye un error `400 INVALID_INPUT` asociado a un campo específico.
    #[track_caller]
    pub fn invalid(field: &'static str, reason: impl Into<String>) -> Self {
        Self::build(
            StatusCode::BAD_REQUEST,
            "INVALID_INPUT",
            format!("Invalid {field}: {}", reason.into()),
            None,
            Location::caller(),
        )
    }

    /// Construye un error `400 INVALID_INPUT` con mensaje directo al cliente.
    #[track_caller]
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::build(
            StatusCode::BAD_REQUEST,
            "INVALID_INPUT",
            message.into(),
            None,
            Location::caller(),
        )
    }

    /// Construye un error `401 UNAUTHORIZED`; usa un mensaje genérico si `message` está vacío.
    #[track_caller]
    pub fn unauthorized(message: impl Into<String>) -> Self {
        let msg = message.into();
        let public = if msg.is_empty() {
            "Authentication is required to access this resource.".to_string()
        } else {
            msg
        };
        Self::build(StatusCode::UNAUTHORIZED, "UNAUTHORIZED", public, None, Location::caller())
    }

    /// Construye un error `403 FORBIDDEN`; usa un mensaje genérico si `message` está vacío.
    #[track_caller]
    pub fn forbidden(message: impl Into<String>) -> Self {
        let msg = message.into();
        let public = if msg.is_empty() {
            "You do not have permission to perform this action.".to_string()
        } else {
            msg
        };
        Self::build(StatusCode::FORBIDDEN, "FORBIDDEN", public, None, Location::caller())
    }

    /// Construye un error `422 BUSINESS_RULE_VIOLATION` para invariantes de dominio.
    #[track_caller]
    pub fn business_rule(message: impl Into<String>) -> Self {
        Self::build(
            StatusCode::UNPROCESSABLE_ENTITY,
            "BUSINESS_RULE_VIOLATION",
            message.into(),
            None,
            Location::caller(),
        )
    }

    /// Construye un error `500 INTERNAL_ERROR` censurando `message` hacia el cliente.
    #[track_caller]
    pub fn internal(message: impl Into<String>) -> Self {
        Self::build(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "An internal error occurred. Use the trace_id to report it.".to_string(),
            Some(message.into()),
            Location::caller(),
        )
    }

    /// Construye un error `500 INTERNAL_ERROR` para fallos de base de datos censurando el detalle técnico.
    #[track_caller]
    pub fn database(message: impl Into<String>) -> Self {
        Self::internal(message)
    }

    /// Construye un error `502 EXTERNAL_SERVICE_UNAVAILABLE` censurando el detalle técnico de `service`.
    #[track_caller]
    pub fn external_service(service: impl Into<String>, message: impl Into<String>) -> Self {
        let service = service.into();
        let detail = message.into();
        Self::build(
            StatusCode::BAD_GATEWAY,
            "EXTERNAL_SERVICE_UNAVAILABLE",
            format!("The '{service}' service is currently unavailable. Please retry later."),
            Some(format!("{service}: {detail}")),
            Location::caller(),
        )
    }

    /// Construye un error `504 TIMEOUT` censurando la operación interna que excedió el límite.
    #[track_caller]
    pub fn timeout(operation: impl Into<String>) -> Self {
        Self::build(
            StatusCode::GATEWAY_TIMEOUT,
            "TIMEOUT",
            "The request took too long to complete. Please retry.".to_string(),
            Some(operation.into()),
            Location::caller(),
        )
    }
}

pub type AppResult<T> = Result<T, AppError>;

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        self.emit_log();
        let inner = *self.0;
        ApiResponse::error(inner.code, inner.public_message, inner.details, inner.status)
            .into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_error() -> AppResult<()> {
        Err(AppError::not_found("Order", "ord_1"))
    }

    #[test]
    fn captures_origin_and_status_code() {
        let err = create_error().expect_err("must fail");
        assert!(err.origin().contains("error.rs:"));
        assert!(err.internal_detail().contains("ord_1"));
        assert_eq!(err.code(), "NOT_FOUND");
        assert_eq!(err.status_code(), StatusCode::NOT_FOUND);
        assert_eq!(AppError::status(429, "slow down").code(), "TOO_MANY_REQUESTS");
    }
}
