use std::fmt;
use std::sync::OnceLock;

use engine::env::{self, ConfigError};
use engine::{AppError, AppResult};

static ENV: OnceLock<Env> = OnceLock::new();

/// Catálogo único de variables de entorno del microservicio.
///
/// Se inicializa una vez al arrancar ([`init()`]) y puede consultarse desde
/// cualquier punto del código con [`get()`].
pub struct Env {
    // Identidad y observabilidad
    pub service_name: String,
    pub service_env: String,
    pub project_id: String,
    pub debug_level: String,

    // Servidor HTTP
    pub port: u16,
    pub cors_origins: String,

    // Conexiones primarias
    /// Secreto: puede incluir credenciales en la URI; nunca se imprime en `Debug`.
    pub mongo_url: String,
    pub mongo_db: String,
    /// Secreto: puede incluir credenciales en la URI; nunca se imprime en `Debug`.
    pub redis_url: String,
    pub redis_prefix: String,

    // Integraciones secundarias (opcionales)
    pub carrier_url: Option<String>,
    /// Secreto: nunca se imprime en `Debug`.
    pub carrier_api_key: Option<String>,
}

impl fmt::Debug for Env {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Env")
            .field("service_name", &self.service_name)
            .field("service_env", &self.service_env)
            .field("port", &self.port)
            .field("mongo_db", &self.mongo_db)
            .field("redis_prefix", &self.redis_prefix)
            .finish_non_exhaustive()
    }
}

impl Env {
    fn load() -> Result<Self, ConfigError> {
        Ok(Self {
            service_name: env::required("SERVICE_NAME")?,
            service_env: env::or("SERVICE_ENV", "DEV".to_string())?,
            project_id: env::or("PROJECT_ID", String::new())?,
            debug_level: env::or("DEBUG_LEVEL", "info".to_string())?,

            port: env::or("PORT", 3000)?,
            cors_origins: env::or("CORS_ORIGINS", "*".to_string())?,

            mongo_url: env::required("MONGO_URL")?,
            mongo_db: env::required("MONGO_DB")?,
            redis_url: env::required("REDIS_URL")?,
            redis_prefix: env::required("REDIS_PREFIX")?,
            carrier_url: env::optional("CARRIER_URL")?,
            carrier_api_key: env::optional("CARRIER_API_KEY")?,
        })
    }
}

/// Carga `.env` (si existe) e inicializa la configuración tipada global una sola vez.
pub fn init() -> Result<&'static Env, ConfigError> {
    if let Some(existing) = ENV.get() {
        return Ok(existing);
    }
    env::load_dotenv()?;
    let loaded = Env::load()?;
    Ok(ENV.get_or_init(|| loaded))
}

/// Atajo global directo hacia la configuración tipada del servicio (`&'static Env`).
#[track_caller]
pub fn get() -> AppResult<&'static Env> {
    ENV.get().ok_or_else(|| AppError::internal("Env has not been initialized"))
}
