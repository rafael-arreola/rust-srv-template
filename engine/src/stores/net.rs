use std::future::Future;
use std::ops::Deref;
use std::time::Duration;

use reqwest_middleware::{ClientBuilder, ClientWithMiddleware};
use reqwest_tracing::{DefaultSpanBackend, TracingMiddleware};

use crate::error::{AppError, AppResult};
use crate::runtime::registry::Registry;

pub const APP_USER_AGENT: &str = env!("CARGO_PKG_NAME");

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

static HTTP_REGISTRY: Registry<HttpClient> = Registry::new("Http");

fn build_client(user_agent: &str, timeout: Duration) -> AppResult<ClientWithMiddleware> {
    let ua = if user_agent.trim().is_empty() { APP_USER_AGENT } else { user_agent.trim() };
    let client = reqwest::Client::builder()
        .user_agent(ua)
        .timeout(timeout)
        .connect_timeout(DEFAULT_CONNECT_TIMEOUT)
        .build()
        .map_err(|e| AppError::internal(format!("Failed to build HTTP client: {e}")))?;

    Ok(ClientBuilder::new(client).with(TracingMiddleware::<DefaultSpanBackend>::new()).build())
}

#[derive(Clone)]
pub struct HttpClient(ClientWithMiddleware);

impl HttpClient {
    pub fn try_new() -> AppResult<Self> {
        Ok(Self(build_client(APP_USER_AGENT, DEFAULT_TIMEOUT)?))
    }

    pub fn with_user_agent(user_agent: &str) -> AppResult<Self> {
        Ok(Self(build_client(user_agent, DEFAULT_TIMEOUT)?))
    }

    pub fn with_timeout(user_agent: &str, timeout: Duration) -> AppResult<Self> {
        Ok(Self(build_client(user_agent, timeout)?))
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
