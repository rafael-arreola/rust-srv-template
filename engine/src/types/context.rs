use std::fmt;

use axum::extract::FromRequestParts;
use axum::http::request::Parts;

use crate::error::AppError;

/// Proyección del actor autenticado inyectada en las extensiones HTTP sin exponer token ni permisos.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Actor {
    pub provider: &'static str,
    pub client_id: String,
    pub email: Option<String>,
}

impl<S: Send + Sync> FromRequestParts<S> for Actor {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts.extensions.get::<Self>().cloned().ok_or_else(|| {
            AppError::unauthorized("Missing authentication context. Bearer token required.")
        })
    }
}

/// Credencial Bearer verificada y conservada en las extensiones HTTP en rutas montadas con
/// `with_relay_auth` para llamadas delegadas desde servicios o clientes hacia APIs internas.
#[derive(Clone, PartialEq, Eq)]
pub struct DelegatedCredential(String);

impl DelegatedCredential {
    pub fn new(token: impl Into<String>) -> Self {
        Self(token.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for DelegatedCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DelegatedCredential(<redacted>)")
    }
}

impl<S: Send + Sync> FromRequestParts<S> for DelegatedCredential {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<Self>()
            .cloned()
            .ok_or_else(|| AppError::unauthorized("Missing delegated credential."))
    }
}
