use std::fmt;

use engine::AppResult;
use engine::env::{load_dotenv, or, required};

pub struct Env {
    pub service_name: String,
    pub service_env: String,
    pub project_id: String,
    pub debug_level: String,
    pub port: u16,
    pub cors_origins: String,
    pub mongo_url: String,
    pub mongo_db: String,
}

impl fmt::Debug for Env {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Env")
            .field("service_name", &self.service_name)
            .field("service_env", &self.service_env)
            .field("project_id", &self.project_id)
            .field("debug_level", &self.debug_level)
            .field("port", &self.port)
            .field("cors_origins", &self.cors_origins)
            .field("mongo_url", &"<redacted>")
            .field("mongo_db", &self.mongo_db)
            .finish()
    }
}

impl Env {
    pub fn load() -> AppResult<Self> {
        load_dotenv()?;
        Ok(Self {
            service_name: required("SERVICE_NAME")?,
            service_env: or("SERVICE_ENV", "DEV".to_string())?,
            project_id: or("PROJECT_ID", String::new())?,
            debug_level: or("DEBUG_LEVEL", "info".to_string())?,
            port: or("PORT", 3000)?,
            cors_origins: or("CORS_ORIGINS", "*".to_string())?,
            mongo_url: required("MONGO_URL")?,
            mongo_db: required("MONGO_DB")?,
        })
    }
}
