use std::future::Future;
use std::ops::Deref;
use std::pin::Pin;
use std::time::Duration;

use reqwest_middleware::{ClientBuilder, ClientWithMiddleware, Middleware, Next};
use reqwest_tracing::{DefaultSpanBackend, TracingMiddleware};

use crate::error::{AppError, AppResult};
use crate::runtime::registry::Registry;

pub const APP_USER_AGENT: &str = env!("CARGO_PKG_NAME");

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_TCP_KEEPALIVE: Duration = Duration::from_secs(30);

static HTTP_REGISTRY: Registry<HttpClient> = Registry::new("Http");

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

#[derive(Clone)]
pub struct HttpClient(ClientWithMiddleware);

impl HttpClient {
    pub fn try_new() -> AppResult<Self> {
        Ok(Self(build_client(APP_USER_AGENT, DEFAULT_TIMEOUT, true)?))
    }

    pub fn with_user_agent(user_agent: &str) -> AppResult<Self> {
        Ok(Self(build_client(user_agent, DEFAULT_TIMEOUT, true)?))
    }

    pub fn with_timeout(user_agent: &str, timeout: Duration) -> AppResult<Self> {
        Ok(Self(build_client(user_agent, timeout, true)?))
    }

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

/// Facade global de clientes HTTP salientes (`Http::init("mi-srv")?`, `Http::get()?`).
pub struct Http;

impl Http {
    pub const DEFAULT: &'static str = "default";

    pub fn init(user_agent: &str) -> AppResult<HttpClient> {
        Self::init_named_with_timeout(Self::DEFAULT, user_agent, DEFAULT_TIMEOUT)
    }

    pub fn init_named_with_timeout(
        instance: &str,
        user_agent: &str,
        timeout: Duration,
    ) -> AppResult<HttpClient> {
        let client = HttpClient::with_timeout(user_agent, timeout)?;
        HTTP_REGISTRY.register(instance, client.clone());
        Ok(client)
    }

    pub fn init_named_no_redirect(
        instance: &str,
        user_agent: &str,
        timeout: Duration,
    ) -> AppResult<HttpClient> {
        let client = HttpClient::with_timeout_no_redirect(user_agent, timeout)?;
        HTTP_REGISTRY.register(instance, client.clone());
        Ok(client)
    }

    #[track_caller]
    pub fn get() -> AppResult<HttpClient> {
        Self::get_named(Self::DEFAULT)
    }

    #[track_caller]
    pub fn get_named(instance: &str) -> AppResult<HttpClient> {
        HTTP_REGISTRY.get(instance)
    }

    pub fn try_get() -> Option<HttpClient> {
        HTTP_REGISTRY.try_get(Self::DEFAULT)
    }

    pub async fn scope<F: Future>(client: HttpClient, fut: F) -> F::Output {
        HTTP_REGISTRY.scope(Self::DEFAULT, client, fut).await
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{Http, HttpClient};

    #[test]
    fn builds_and_registers_no_redirect_http_client() {
        let client = HttpClient::with_timeout_no_redirect("test-agent", Duration::from_secs(5));
        assert!(client.is_ok());

        let registered =
            Http::init_named_no_redirect("test-no-redirect", "test-agent", Duration::from_secs(5));
        assert!(registered.is_ok());
        assert!(Http::get_named("test-no-redirect").is_ok());
    }
}
