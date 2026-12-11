use std::fmt;
use std::future::Future;
use std::time::Duration;

use redis::{AsyncCommands, AsyncConnectionConfig, aio::MultiplexedConnection};
use serde::{Serialize, de::DeserializeOwned};

use crate::error::{AppError, AppResult};
use crate::runtime::registry::Registry;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CONNECT_ATTEMPTS: u32 = 3;
const RETRY_BASE_DELAY: Duration = Duration::from_millis(500);

static REDIS_REGISTRY: Registry<RedisProvider> = Registry::new("Redis");

/// Facade global de instancias Redis (`Redis::connect(url, prefix).await?`, `Redis::remember(...)`).
pub struct Redis;

impl Redis {
    pub const DEFAULT: &'static str = "default";

    pub async fn connect(url: &str, prefix: &str) -> AppResult<RedisProvider> {
        Self::connect_named(Self::DEFAULT, url, prefix).await
    }

    pub async fn connect_named(
        instance: &str,
        url: &str,
        prefix: &str,
    ) -> AppResult<RedisProvider> {
        let provider = RedisProvider::new(url, prefix).await.map_err(|e| {
            AppError::database(format!("Failed to connect Redis '{instance}': {e}"))
        })?;
        REDIS_REGISTRY.register(instance, provider.clone());
        Ok(provider)
    }

    #[track_caller]
    pub fn get() -> AppResult<RedisProvider> {
        Self::get_named(Self::DEFAULT)
    }

    #[track_caller]
    pub fn get_named(instance: &str) -> AppResult<RedisProvider> {
        REDIS_REGISTRY.get(instance)
    }

    pub fn try_get() -> Option<RedisProvider> {
        Self::try_get_named(Self::DEFAULT)
    }

    pub fn try_get_named(instance: &str) -> Option<RedisProvider> {
        REDIS_REGISTRY.try_get(instance)
    }

    /// Cache-aside tolerante sobre la instancia por defecto: si no fue registrada (ej. local sin Redis), ejecuta `loader` directo.
    pub async fn remember<T, F, Fut>(parts: &[&str], ttl_seconds: u64, loader: F) -> AppResult<T>
    where
        T: Serialize + DeserializeOwned,
        F: FnOnce() -> Fut,
        Fut: Future<Output = AppResult<T>>,
    {
        match Self::try_get() {
            Some(provider) => provider.remember(parts, ttl_seconds, loader).await,
            None => loader().await,
        }
    }

    /// Invalida una llave de caché en la instancia por defecto si está registrada (no-op seguro en local sin Redis).
    pub async fn invalidate(parts: &[&str]) -> AppResult<()> {
        match Self::try_get() {
            Some(provider) => provider.del_parts(parts).await,
            None => Ok(()),
        }
    }

    pub async fn scope<F: Future>(provider: RedisProvider, fut: F) -> F::Output {
        REDIS_REGISTRY.scope(Self::DEFAULT, provider, fut).await
    }
}

/// Conexión Redis multiplexada con prefijo de servicio; expone `.conn()` para comandos nativos
/// de `redis::AsyncCommands` y helpers tipados `get_json` / `set_json` / `remember`.
#[derive(Clone)]
pub struct RedisProvider {
    connection: MultiplexedConnection,
    prefix: String,
}

impl fmt::Debug for RedisProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RedisProvider").field("prefix", &self.prefix).finish()
    }
}

impl RedisProvider {
    pub async fn new(url: &str, prefix: &str) -> Result<Self, redis::RedisError> {
        let normalized_prefix = prefix.trim().trim_matches(':').to_string();
        let client = redis::Client::open(url)?;
        let config = AsyncConnectionConfig::new().set_connection_timeout(Some(CONNECT_TIMEOUT));

        let mut attempt: u32 = 1;
        loop {
            match Self::connect_once(&client, &config).await {
                Ok(conn) => {
                    tracing::info!("Connected to Redis: {}", normalized_prefix);
                    return Ok(RedisProvider { connection: conn, prefix: normalized_prefix });
                }
                Err(err) if attempt < MAX_CONNECT_ATTEMPTS => {
                    let delay = RETRY_BASE_DELAY.saturating_mul(attempt);
                    tracing::warn!(
                        attempt,
                        max_attempts = MAX_CONNECT_ATTEMPTS,
                        delay_ms = delay.as_millis(),
                        error = %err,
                        "Redis connection attempt failed, retrying"
                    );
                    tokio::time::sleep(delay).await;
                    attempt = attempt.saturating_add(1);
                }
                Err(err) => return Err(err),
            }
        }
    }

    async fn connect_once(
        client: &redis::Client,
        config: &AsyncConnectionConfig,
    ) -> Result<MultiplexedConnection, redis::RedisError> {
        let mut conn = client.get_multiplexed_async_connection_with_config(config).await?;
        redis::cmd("PING").query_async::<()>(&mut conn).await?;
        Ok(conn)
    }

    #[inline]
    pub fn conn(&self) -> MultiplexedConnection {
        self.connection.clone()
    }

    #[inline]
    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    pub fn key(&self, parts: &[&str]) -> String {
        let joined = parts.join(":");
        if self.prefix.is_empty() { joined } else { format!("{}:{joined}", self.prefix) }
    }

    pub async fn del_parts(&self, parts: &[&str]) -> AppResult<()> {
        let key = self.key(parts);
        let mut conn = self.conn();
        let _: () = conn
            .del(&key)
            .await
            .map_err(|e| AppError::database(format!("redis DEL {key}: {e}")))?;
        Ok(())
    }

    pub async fn get_json<T: DeserializeOwned>(&self, parts: &[&str]) -> AppResult<Option<T>> {
        let key = self.key(parts);
        let mut conn = self.conn();
        let raw: Option<String> = conn
            .get(&key)
            .await
            .map_err(|e| AppError::database(format!("redis GET {key}: {e}")))?;
        raw.map(|s| {
            serde_json::from_str(&s)
                .map_err(|e| AppError::database(format!("redis JSON decode error on {key}: {e}")))
        })
        .transpose()
    }

    pub async fn set_json<T: Serialize>(
        &self,
        parts: &[&str],
        value: &T,
        ttl_seconds: u64,
    ) -> AppResult<()> {
        let key = self.key(parts);
        let raw = serde_json::to_string(value)
            .map_err(|e| AppError::database(format!("redis JSON encode error on {key}: {e}")))?;
        let mut conn = self.conn();
        let _: () = conn
            .set_ex(&key, raw, ttl_seconds)
            .await
            .map_err(|e| AppError::database(format!("redis SETEX {key}: {e}")))?;
        Ok(())
    }

    pub async fn remember<T, F, Fut>(
        &self,
        parts: &[&str],
        ttl_seconds: u64,
        loader: F,
    ) -> AppResult<T>
    where
        T: Serialize + DeserializeOwned,
        F: FnOnce() -> Fut,
        Fut: Future<Output = AppResult<T>>,
    {
        if let Ok(Some(cached)) = self.get_json::<T>(parts).await {
            return Ok(cached);
        }
        let fresh = loader().await?;
        if let Err(err) = self.set_json(parts, &fresh, ttl_seconds).await {
            tracing::warn!(error = %err.internal_detail(), "Failed to populate Redis cache; returning fresh value");
        }
        Ok(fresh)
    }
}
