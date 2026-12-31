use std::future::Future;
use std::ops::Deref;
use std::pin::Pin;
use std::time::Duration;

use reqwest_middleware::{ClientBuilder, ClientWithMiddleware, Middleware, Next};

use crate::error::{AppError, AppResult};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_TCP_KEEPALIVE: Duration = Duration::from_secs(30);

struct SanitizeUrlMiddleware;

impl Middleware for SanitizeUrlMiddleware {
    fn handle<'life0, 'life1, 'life2, 'fut>(
        &'life0 self,
        req: reqwest::Request,
        extensions: &'life1 mut axum::http::Extensions,
        next: Next<'life2>,
    ) -> Pin<Box<dyn Future<Output = reqwest_middleware::Result<reqwest::Response>> + Send + 'fut>>
    where
        'life0: 'fut,
        'life1: 'fut,
        'life2: 'fut,
        Self: 'fut,
    {
        Box::pin(async move {
            next.run(req, extensions).await.map_err(reqwest_middleware::Error::without_url)
        })
    }
}

fn build_client(
    user_agent: &str,
    timeout: Duration,
    follow_redirects: bool,
) -> AppResult<ClientWithMiddleware> {
    let ua = user_agent.trim();
    if ua.is_empty() {
        return Err(AppError::internal("HttpClient requires a non-empty user_agent"));
    }

    let mut builder = reqwest::Client::builder()
        .user_agent(ua)
        .timeout(timeout)
        .connect_timeout(timeout.min(DEFAULT_CONNECT_TIMEOUT))
        .pool_idle_timeout(DEFAULT_POOL_IDLE_TIMEOUT)
        .tcp_keepalive(DEFAULT_TCP_KEEPALIVE);

    if !follow_redirects {
        builder = builder.redirect(reqwest::redirect::Policy::none());
    }

    let client = builder
        .build()
        .map_err(|e| AppError::internal(format!("Failed to build HTTP client: {e}")))?;

    #[cfg(feature = "gcp-trace")]
    let middleware_builder = ClientBuilder::new(client)
        .with(reqwest_tracing::TracingMiddleware::<reqwest_tracing::DefaultSpanBackend>::new());
    #[cfg(not(feature = "gcp-trace"))]
    let middleware_builder = ClientBuilder::new(client);

    Ok(middleware_builder.with(SanitizeUrlMiddleware).build())
}

/// Cliente HTTP saliente con sanitización de URL en errores (`without_url`), propagación
/// OpenTelemetry cuando la feature `gcp-trace` está activa y defaults conservadores (`10s` de
/// timeout y conexión, `30s` de pool idle y keepalive TCP).
#[derive(Clone)]
pub struct HttpClient(ClientWithMiddleware);

impl HttpClient {
    /// Construye un cliente fijando `User-Agent` explícito y los timeouts por defecto (`10s`).
    pub fn new(user_agent: &str) -> AppResult<Self> {
        Ok(Self(build_client(user_agent, DEFAULT_TIMEOUT, true)?))
    }

    /// Construye un cliente con `User-Agent` y timeout explícitos siguiendo redirecciones.
    pub fn with_timeout(user_agent: &str, timeout: Duration) -> AppResult<Self> {
        Ok(Self(build_client(user_agent, timeout, true)?))
    }

    /// Construye un cliente con `User-Agent` y timeout explícitos sin seguir redirecciones
    /// (recomendado para mitigar SSRF cuando el destino proviene de entrada dinámica).
    pub fn with_timeout_no_redirect(user_agent: &str, timeout: Duration) -> AppResult<Self> {
        Ok(Self(build_client(user_agent, timeout, false)?))
    }
}

impl Deref for HttpClient {
    type Target = ClientWithMiddleware;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// Clasifica errores de transporte o middleware en `504 TIMEOUT` o `502 EXTERNAL_SERVICE_UNAVAILABLE`.
#[track_caller]
pub fn map_client_error(service: impl Into<String>, err: reqwest_middleware::Error) -> AppError {
    let service = service.into();
    if matches!(&err, reqwest_middleware::Error::Reqwest(inner) if inner.is_timeout()) {
        AppError::timeout(format!("{service}: {err}"))
    } else {
        AppError::external_service(service, err.to_string())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::HttpClient;

    #[test]
    fn builds_clients_with_explicit_user_agent_and_rejects_blank() {
        assert!(HttpClient::new("orders-srv").is_ok());
        assert!(HttpClient::with_timeout_no_redirect("test-agent", Duration::from_secs(5)).is_ok());
        assert!(HttpClient::new("   ").is_err());
    }
}
