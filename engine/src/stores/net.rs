use std::future::Future;
use std::ops::Deref;
use std::pin::Pin;
use std::time::Duration;

use reqwest_middleware::{ClientBuilder, ClientWithMiddleware, Middleware, Next};
use reqwest_tracing::{DefaultSpanBackend, TracingMiddleware};

use crate::error::{AppError, AppResult};

/// `User-Agent` de respaldo cuando no se especifica uno propio al construir `HttpClient`.
pub const APP_USER_AGENT: &str = env!("CARGO_PKG_NAME");

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_TCP_KEEPALIVE: Duration = Duration::from_secs(30);

struct SanitizeUrlMiddleware;

impl Middleware for SanitizeUrlMiddleware {
    fn handle<'life0, 'life1, 'life2, 'async_trait>(
        &'life0 self,
        req: reqwest::Request,
        extensions: &'life1 mut axum::http::Extensions,
        next: Next<'life2>,
    ) -> Pin<
        Box<
            dyn Future<Output = reqwest_middleware::Result<reqwest::Response>>
                + Send
                + 'async_trait,
        >,
    >
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        'life2: 'async_trait,
        Self: 'async_trait,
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
    let ua = if user_agent.trim().is_empty() { APP_USER_AGENT } else { user_agent.trim() };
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

    Ok(ClientBuilder::new(client)
        .with(TracingMiddleware::<DefaultSpanBackend>::new())
        .with(SanitizeUrlMiddleware)
        .build())
}

/// Cliente HTTP saliente con tracing OpenTelemetry, sanitización de URL en errores (`without_url`)
/// y defaults conservadores (`10s` de timeout y conexión, `30s` de pool idle y keepalive TCP).
#[derive(Clone)]
pub struct HttpClient(ClientWithMiddleware);

impl HttpClient {
    /// Construye un cliente usando `APP_USER_AGENT` y los timeouts por defecto (`10s`).
    pub fn try_new() -> AppResult<Self> {
        Ok(Self(build_client(APP_USER_AGENT, DEFAULT_TIMEOUT, true)?))
    }

    /// Construye un cliente fijando `User-Agent` y los timeouts por defecto (`10s`).
    pub fn with_user_agent(user_agent: &str) -> AppResult<Self> {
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
    fn builds_no_redirect_http_client() {
        let client = HttpClient::with_timeout_no_redirect("test-agent", Duration::from_secs(5));
        assert!(client.is_ok());
    }
}
