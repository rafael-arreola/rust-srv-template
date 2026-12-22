use std::env;

use crate::error::AppError;

/// Errores de lectura o validación de variables de entorno en el arranque del servicio.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    /// Falta una variable obligatoria o quedó vacía tras recortar espacios y comillas.
    #[error("Required environment variable '{name}' is missing or empty")]
    Missing { name: &'static str },

    /// El valor de la variable no contiene UTF-8 válido.
    #[error("Environment variable '{name}' must contain valid UTF-8")]
    NotUnicode { name: &'static str },

    /// El valor no cumple el formato o restricción de su tipo `EnvValue`.
    #[error("Environment variable '{name}' has an invalid value")]
    Invalid { name: &'static str },

    /// Ocurrió un error al leer o parsear el archivo `.env` local.
    #[error("Failed to load .env configuration file")]
    EnvironmentFile,
}

impl From<ConfigError> for AppError {
    #[track_caller]
    fn from(err: ConfigError) -> Self {
        AppError::internal(err.to_string()).with_code("CONFIG_ERROR")
    }
}

/// Carga el archivo `.env` local cuando existe; su ausencia en contenedores de producción es normal.
pub fn load_dotenv() -> Result<(), ConfigError> {
    match dotenvy::dotenv() {
        Ok(_) => Ok(()),
        Err(err) if err.not_found() => Ok(()),
        Err(_) => Err(ConfigError::EnvironmentFile),
    }
}

/// Tipo parseable desde una variable de entorno recortada y sin comillas envolventes.
///
/// Los enteros sin signo (`u16`, `u32`, `u64`, `usize`) exigen valores mayores a `0`, y
/// `Vec<String>` separa por comas rechazando elementos vacíos y eliminando duplicados.
pub trait EnvValue: Sized {
    /// Intenta convertir la cadena limpia al tipo destino.
    fn parse_env(raw: &str) -> Option<Self>;
}

impl EnvValue for String {
    fn parse_env(raw: &str) -> Option<Self> {
        Some(raw.to_string())
    }
}

impl EnvValue for bool {
    fn parse_env(raw: &str) -> Option<Self> {
        match raw.to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" => Some(true),
            "0" | "false" | "no" => Some(false),
            _ => None,
        }
    }
}

/// Puertos, timeouts y límites de tamaño deben ser estrictamente mayores a cero.
macro_rules! positive_uint {
    ($($ty:ty),*) => {$(
        impl EnvValue for $ty {
            fn parse_env(raw: &str) -> Option<Self> {
                raw.parse::<$ty>().ok().filter(|v| *v > 0)
            }
        }
    )*};
}
positive_uint!(u16, u32, u64, usize);

macro_rules! signed_int {
    ($($ty:ty),*) => {$(
        impl EnvValue for $ty {
            fn parse_env(raw: &str) -> Option<Self> {
                raw.parse::<$ty>().ok()
            }
        }
    )*};
}
signed_int!(i32, i64);

/// Lista separada por comas sin elementos vacíos y sin duplicados, preservando el orden.
impl EnvValue for Vec<String> {
    fn parse_env(raw: &str) -> Option<Self> {
        let mut entries = Vec::new();
        for item in raw.split(',').map(str::trim) {
            if item.is_empty() {
                return None;
            }
            if !entries.iter().any(|existing| existing == item) {
                entries.push(item.to_string());
            }
        }
        Some(entries)
    }
}

fn clean_raw(raw: &str) -> &str {
    let trimmed = raw.trim();
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .or_else(|| trimmed.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
        .unwrap_or(trimmed);
    unquoted.trim()
}

/// Lee una variable opcional: ausente o vacía devuelve `Ok(None)`; presente pero inválida devuelve `Err`.
pub fn optional<T: EnvValue>(name: &'static str) -> Result<Option<T>, ConfigError> {
    let raw = match env::var(name) {
        Ok(val) => val,
        Err(env::VarError::NotPresent) => return Ok(None),
        Err(env::VarError::NotUnicode(_)) => return Err(ConfigError::NotUnicode { name }),
    };

    match clean_raw(&raw) {
        "" => Ok(None),
        cleaned => T::parse_env(cleaned).map(Some).ok_or(ConfigError::Invalid { name }),
    }
}

/// Exige que la variable exista, no esté vacía y sea válida para `T`.
pub fn required<T: EnvValue>(name: &'static str) -> Result<T, ConfigError> {
    optional(name)?.ok_or(ConfigError::Missing { name })
}

/// Usa `default` si la variable está ausente o vacía; falla si está presente con formato inválido.
pub fn or<T: EnvValue>(name: &'static str, default: T) -> Result<T, ConfigError> {
    Ok(optional(name)?.unwrap_or(default))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_typed_env_values_and_cleans_quotes() {
        assert_eq!(String::parse_env("orders-srv"), Some("orders-srv".into()));
        assert_eq!(u16::parse_env("8080"), Some(8080));
        assert_eq!(u16::parse_env("0"), None);
        assert_eq!(i32::parse_env("-42"), Some(-42));
        assert_eq!(bool::parse_env("TRUE"), Some(true));
        assert_eq!(bool::parse_env("no"), Some(false));
        assert_eq!(bool::parse_env("maybe"), None);
        assert_eq!(
            Vec::<String>::parse_env("a, b, a, c"),
            Some(vec!["a".into(), "b".into(), "c".into()])
        );
        assert_eq!(Vec::<String>::parse_env("a,,b"), None);
        assert_eq!(clean_raw("  \"secret_val\"  "), "secret_val");
        assert_eq!(clean_raw("  'single_quoted'  "), "single_quoted");
    }
}
