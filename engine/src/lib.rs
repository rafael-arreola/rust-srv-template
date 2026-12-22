pub mod runtime;
pub mod stores;
pub mod types;
#[macro_use]
pub mod web;

pub use axum;
#[cfg(feature = "multipart")]
pub use axum_typed_multipart;

// Familias accesibles también como submódulos cortos (`engine::db`, `engine::env`, `engine::cast`...).
pub use runtime::{env, telemetry};
pub use stores::{db, net};
pub use types::{cast, context, error, time};
#[cfg(feature = "auth")]
pub use web::auth;
pub use web::{extractors, response};

// Re-exports directos de uso cotidiano en `use engine::{...}`.
pub use axum::http::StatusCode;
pub use runtime::{ConfigError, Telemetry, TracerGuard, run_concurrent, try_run_concurrent};
pub use stores::{Http, HttpClient, QueryResult};
#[cfg(feature = "mongo")]
pub use stores::{Mongo, MongoCollection, MongoDb};
#[cfg(feature = "redis")]
pub use stores::{Redis, RedisProvider};
#[cfg(feature = "uuid")]
pub use types::Uuid;
pub use types::{AppError, AppResult, Cast, DelegatedCredential, TraceExt, UtcDateTime};
#[cfg(feature = "mongo")]
pub use types::{FlexibleId, ObjectId};
pub use web::ServerLauncher;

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
                let breadcrumbs = serde_json::to_string(&err.full_trace()).unwrap_or_default();
                tracing::error!(
                    error.code = %err.code(),
                    error.breadcrumbs = %breadcrumbs,
                    "Service terminated with a fatal error"
                );
            } else {
                eprintln!("Startup error: {}", err.internal_detail());
            }
            std::process::ExitCode::FAILURE
        }
    }
}
