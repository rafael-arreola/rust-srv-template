#[cfg(feature = "auth")]
pub mod auth;
#[cfg(feature = "mongo")]
pub mod db;
pub mod env;
mod error;
#[cfg(feature = "mongo")]
mod id;
pub mod net;
mod telemetry;
mod time;
pub mod web;

use serde::{Deserialize, Serialize};

pub use axum::http::StatusCode;
#[cfg(feature = "mongo")]
pub use db::MongoDb;
pub use error::{AppError, AppResult};
#[cfg(feature = "mongo")]
pub use mongodb::bson::oid::ObjectId;
pub use net::HttpClient;
pub use telemetry::{CloudLoggingFormat, Telemetry, TracerGuard};
pub use time::UtcDateTime;
pub use web::ServerLauncher;

#[doc(hidden)]
pub mod __private {
    #[cfg(feature = "mongo")]
    pub use crate::id::{deserialize_object_id, parse_object_id, serialize_object_id};
    #[cfg(feature = "mongo")]
    pub use mongodb::bson::{Bson, oid::ObjectId};
    pub use serde;
}

/// Página de resultados devuelta por consultas paginadas junto al total coincidente.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct QueryResult<T> {
    pub items: Vec<T>,
    pub total: u64,
}

impl<T> QueryResult<T> {
    /// Construye una página de resultados a partir de sus elementos y el conteo total.
    pub fn new(items: Vec<T>, total: u64) -> Self {
        Self { items, total }
    }

    /// Transforma cada elemento preservando el `total` de la consulta.
    pub fn map<U>(self, f: impl FnMut(T) -> U) -> QueryResult<U> {
        QueryResult { items: self.items.into_iter().map(f).collect(), total: self.total }
    }
}

/// Ejecuta la rutina principal de un microservicio gestionando la salida
/// y el volcado estructurado de errores fatales.
pub async fn boot<F>(fut: F) -> std::process::ExitCode
where
    F: std::future::Future<Output = AppResult<()>>,
{
    match fut.await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(err) => {
            if tracing::dispatcher::has_been_set() {
                tracing::error!(
                    error.code = %err.code(),
                    error.origin = %err.origin(),
                    error.detail = %err.internal_detail(),
                    "Service terminated with a fatal error"
                );
            } else {
                eprintln!("Startup error: {}", err.internal_detail());
            }
            std::process::ExitCode::FAILURE
        }
    }
}
