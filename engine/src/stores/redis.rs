use std::fmt;
use std::future::Future;
use std::time::Duration;

use redis::{AsyncCommands, AsyncConnectionConfig, aio::MultiplexedConnection};
use serde::{Serialize, de::DeserializeOwned};

use crate::error::{AppError, AppResult};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CONNECT_ATTEMPTS: u32 = 3;
const RETRY_BASE_DELAY: Duration = Duration::from_millis(500);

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
    /// Conecta a Redis y traduce cualquier fallo de conexión a `AppError::database` (`500`).
    pub async fn connect(url: &str, prefix: &str) -> AppResult<Self> {
        Self::new(url, prefix)
            .await
            .map_err(|e| AppError::database(format!("Failed to connect Redis: {e}")))
    }

    /// Abre una conexión multiplexada con timeout de `5s`, `PING` de validación y hasta `3` intentos.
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

    /// Devuelve una copia clonable de la conexión multiplexada para ejecutar comandos nativos de `redis`.
    #[inline]
    pub fn conn(&self) -> MultiplexedConnection {
        self.connection.clone()
    }

    /// Devuelve el prefijo normalizado aplicado a todas las llaves.
    #[inline]
    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    /// Compone una llave namespaced uniendo `parts` con `:` y anteponiendo `prefix` si no está vacío.
    pub fn key(&self, parts: &[&str]) -> String {
        let joined = parts.join(":");
        if self.prefix.is_empty() { joined } else { format!("{}:{joined}", self.prefix) }
    }

    /// Elimina la llave compuesta por `parts`.
    pub async fn del_parts(&self, parts: &[&str]) -> AppResult<()> {
        let key = self.key(parts);
        let mut conn = self.conn();
        let _: () = conn
            .del(&key)
            .await
            .map_err(|e| AppError::database(format!("redis DEL {key}: {e}")))?;
        Ok(())
    }

    /// Lee y deserializa como JSON el valor almacenado en la llave compuesta por `parts`.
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

    /// Serializa `value` como JSON y lo guarda en Redis con expiración `ttl_seconds`.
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

    /// Ejecuta lectura cache-aside tolerante: ante fallo de lectura o escritura en caché devuelve el
    /// resultado fresco de `loader` registrando una advertencia.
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
