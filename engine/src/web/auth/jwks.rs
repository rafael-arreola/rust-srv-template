use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub use jsonwebtoken::Algorithm as JwtAlgorithm;
use jsonwebtoken::{AlgorithmFamily, DecodingKey, Validation, decode, decode_header, jwk};
use reqwest::header;
use serde::de::DeserializeOwned;
use tokio::sync::{Mutex, RwLock};

use crate::error::{AppError, AppResult};
use crate::net::HttpClient;

const CACHE_TTL: Duration = Duration::from_secs(15 * 60);
const REFRESH_COOLDOWN: Duration = Duration::from_secs(30);
const MAX_JWKS_BYTES: usize = 1024 * 1024;
const MAX_JWKS_KEYS: usize = 64;
const MAX_KID_BYTES: usize = 128;

/// Configuración del verificador JWKS para validar firma y claims estándar RFC 7519.
#[derive(Debug, Clone)]
pub struct JwksConfig {
    pub jwks_url: String,
    /// Opcional: si es `None` o viene vacío (ej. Hydra validado solo por JWKS), no exige `iss`.
    pub issuer: Option<String>,
    /// Opcional: si viene vacío, desactiva validación de `aud` para soportar tokens M2M sin audiencia fija.
    pub audiences: Vec<String>,
    /// Algoritmos asimétricos permitidos (por defecto `[JwtAlgorithm::RS256]`).
    pub algorithms: Vec<JwtAlgorithm>,
}

impl JwksConfig {
    /// Crea una configuración base apuntando a `jwks_url` con `RS256` y sin validación fija de `iss`/`aud`.
    pub fn new(jwks_url: impl Into<String>) -> Self {
        Self {
            jwks_url: jwks_url.into(),
            issuer: None,
            audiences: Vec::new(),
            algorithms: vec![JwtAlgorithm::RS256],
        }
    }

    /// Atajo para tenants de Auth0 normalizando dominio, `jwks_url`, `issuer` y audiencia opcional.
    pub fn auth0(domain: &str, audience: impl Into<String>) -> Self {
        let host = domain.trim().trim_start_matches("https://").trim_end_matches('/');
        let aud = audience.into();
        let audiences = if aud.trim().is_empty() { Vec::new() } else { vec![aud] };
        Self {
            jwks_url: format!("https://{host}/.well-known/jwks.json"),
            issuer: Some(format!("https://{host}/")),
            audiences,
            algorithms: vec![JwtAlgorithm::RS256],
        }
    }

    /// Exige que el claim `iss` coincida con `issuer` (cadena vacía desactiva la validación).
    #[must_use]
    pub fn with_issuer(mut self, issuer: impl Into<String>) -> Self {
        let raw = issuer.into();
        let trimmed = raw.trim();
        self.issuer = if trimmed.is_empty() { None } else { Some(trimmed.to_string()) };
        self
    }

    /// Exige que el claim `aud` incluya al menos una de las audiencias indicadas.
    #[must_use]
    pub fn with_audiences<I, S>(mut self, audiences: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.audiences = audiences.into_iter().map(Into::into).collect();
        self
    }

    /// Sobrescribe la lista de algoritmos asimétricos permitidos (rechaza HMAC).
    #[must_use]
    pub fn with_algorithms<I>(mut self, algorithms: I) -> Self
    where
        I: IntoIterator<Item = JwtAlgorithm>,
    {
        self.algorithms = algorithms.into_iter().collect();
        self
    }
}

#[derive(Clone)]
struct CachedKey {
    family: AlgorithmFamily,
    key: DecodingKey,
}

struct KeyCache {
    keys: HashMap<String, CachedKey>,
    fetched_at: Instant,
}

impl KeyCache {
    fn is_fresh(&self) -> bool {
        self.fetched_at.elapsed() < CACHE_TTL
    }
}

struct JwksState {
    jwks_url: String,
    http: HttpClient,
    validation: Validation,
    allowed_families: Vec<AlgorithmFamily>,
    cache: RwLock<Arc<KeyCache>>,
    refresh_guard: Mutex<Option<Instant>>,
}

/// Motor criptográfico JWT sobre JWKS con caché y refresco single-flight (`HttpClient` + `aws-lc-rs`).
///
/// Verifica firma, algoritmo y claims estándar (`exp`, `nbf`, `iss`, `aud`), y deserializa el
/// payload en el tipo `C` declarado por el servicio.
#[derive(Clone)]
pub struct JwksVerifier(Arc<JwksState>);

impl JwksVerifier {
    /// Descarga las llaves iniciales usando `http` (heredando `USER_AGENT` y timeouts), mantiene caché
    /// por `15m` y aplica refresco single-flight con cooldown de `30s` ante `kid` desconocido.
    ///
    /// # Errores
    /// Retorna `AppError::internal` si la configuración carece de URL o algoritmos asimétricos, o
    /// `AppError::timeout`/`AppError::external_service` si falla la descarga inicial del JWKS.
    pub async fn new(config: JwksConfig, http: HttpClient) -> AppResult<Self> {
        let jwks_url = config.jwks_url.trim().to_string();
        if jwks_url.is_empty() {
            return Err(AppError::internal("JWKS verifier requires a non-empty jwks_url"));
        }

        let mut algorithms = Vec::new();
        let mut allowed_families = Vec::new();
        for alg in config.algorithms {
            let family = alg.family();
            if family == AlgorithmFamily::Hmac {
                return Err(AppError::internal(
                    "JWKS verifier only supports asymmetric algorithms",
                ));
            }
            if !algorithms.contains(&alg) {
                algorithms.push(alg);
            }
            if !allowed_families.contains(&family) {
                allowed_families.push(family);
            }
        }

        let Some(&first_alg) = algorithms.first() else {
            return Err(AppError::internal("JWKS verifier requires at least one algorithm"));
        };

        let mut validation = Validation::new(first_alg);
        validation.algorithms = algorithms;
        validation.validate_exp = true;
        validation.validate_nbf = true;

        let mut required_claims = vec!["exp"];
        if let Some(issuer) = config.issuer.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            required_claims.push("iss");
            validation.set_issuer(&[issuer]);
        }

        let audiences: Vec<&str> = config
            .audiences
            .iter()
            .map(String::as_str)
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .collect();
        if audiences.is_empty() {
            validation.validate_aud = false;
        } else {
            required_claims.push("aud");
            validation.set_audience(&audiences);
        }
        validation.set_required_spec_claims(&required_claims);

        let keys = fetch_jwks_keys(&http, &jwks_url, &allowed_families).await?;

        Ok(Self(Arc::new(JwksState {
            jwks_url,
            http,
            validation,
            allowed_families,
            cache: RwLock::new(Arc::new(KeyCache { keys, fetched_at: Instant::now() })),
            refresh_guard: Mutex::new(None),
        })))
    }

    /// Verifica firma y claims estándar JWT y deserializa los claims al tipo `C` del servicio.
    #[tracing::instrument(skip_all)]
    pub async fn verify<C: DeserializeOwned>(&self, token: &str) -> AppResult<C> {
        let header = decode_header(token).map_err(|e| {
            AppError::unauthorized("The provided token is invalid or has expired.")
                .with_internal(format!("malformed JWT header: {e}"))
        })?;

        if header.crit.is_some() || !self.0.validation.algorithms.contains(&header.alg) {
            return Err(AppError::unauthorized("The provided token is invalid or has expired.")
                .with_internal("unsupported JWT algorithm or critical header"));
        }

        let kid = header.kid.filter(|k| is_valid_kid(k)).ok_or_else(|| {
            AppError::unauthorized("The provided token is invalid or has expired.")
                .with_internal("JWT header carries no valid kid")
        })?;

        let cached = self.resolve_key(&kid).await?;
        if cached.family != header.alg.family() {
            return Err(AppError::unauthorized("The provided token is invalid or has expired.")
                .with_internal("JWT algorithm does not match JWK family"));
        }

        let token_data = decode::<C>(token, &cached.key, &self.0.validation).map_err(|e| {
            AppError::unauthorized("The provided token is invalid or has expired.")
                .with_internal(format!("JWT validation failed: {e}"))
        })?;

        Ok(token_data.claims)
    }

    async fn resolve_key(&self, kid: &str) -> AppResult<CachedKey> {
        {
            let cached = self.0.cache.read().await;
            if cached.is_fresh()
                && let Some(key) = cached.keys.get(kid)
            {
                return Ok(key.clone());
            }
        }

        let mut last_refresh = self.0.refresh_guard.lock().await;
        {
            let cached = self.0.cache.read().await;
            if cached.is_fresh()
                && let Some(key) = cached.keys.get(kid)
            {
                return Ok(key.clone());
            }
            if last_refresh.is_some_and(|at| at.elapsed() < REFRESH_COOLDOWN) && cached.is_fresh() {
                return Err(AppError::unauthorized(
                    "The provided token is invalid or has expired.",
                )
                .with_internal(format!("unknown JWT kid '{kid}' during refresh cooldown")));
            }
        }

        let fresh_keys =
            fetch_jwks_keys(&self.0.http, &self.0.jwks_url, &self.0.allowed_families).await?;
        let updated = Arc::new(KeyCache { keys: fresh_keys, fetched_at: Instant::now() });
        *self.0.cache.write().await = Arc::clone(&updated);
        *last_refresh = Some(Instant::now());

        updated.keys.get(kid).cloned().ok_or_else(|| {
            AppError::unauthorized("The provided token is invalid or has expired.")
                .with_internal(format!("JWT kid '{kid}' is absent from refreshed JWKS"))
        })
    }
}

fn is_valid_kid(kid: &str) -> bool {
    !kid.is_empty()
        && kid.len() <= MAX_KID_BYTES
        && kid.trim() == kid
        && !kid.chars().any(char::is_control)
}

#[tracing::instrument(skip_all, fields(dependency = "jwks"))]
async fn fetch_jwks_keys(
    http: &HttpClient,
    jwks_url: &str,
    allowed_families: &[AlgorithmFamily],
) -> AppResult<HashMap<String, CachedKey>> {
    let mut response = http
        .get(jwks_url)
        .header(header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|e| crate::net::map_client_error("JWKS", e))?;

    if !response.status().is_success() {
        return Err(AppError::external_service(
            "JWKS",
            format!("HTTP {} from {jwks_url}", response.status()),
        ));
    }

    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| AppError::external_service("JWKS", format!("unreadable body: {e}")))?
    {
        if chunk.len() > MAX_JWKS_BYTES.saturating_sub(body.len()) {
            return Err(AppError::external_service("JWKS", "JWKS payload exceeds 1 MiB limit"));
        }
        body.extend_from_slice(&chunk);
    }

    let jwks: jwk::JwkSet = serde_json::from_slice(&body)
        .map_err(|e| AppError::external_service("JWKS", format!("malformed JwkSet: {e}")))?;

    if jwks.keys.is_empty() || jwks.keys.len() > MAX_JWKS_KEYS {
        return Err(AppError::external_service(
            "JWKS",
            format!("JWKS key count ({}) outside allowed bounds", jwks.keys.len()),
        ));
    }

    let mut keys = HashMap::new();
    for jwk in &jwks.keys {
        let Some(kid) = &jwk.common.key_id else {
            continue;
        };
        if !is_valid_kid(kid) {
            continue;
        }
        let family = match jwk.algorithm {
            jwk::AlgorithmParameters::RSA(_) => AlgorithmFamily::Rsa,
            jwk::AlgorithmParameters::EllipticCurve(_) => AlgorithmFamily::Ec,
            jwk::AlgorithmParameters::OctetKeyPair(_) => AlgorithmFamily::Ed,
            _ => continue,
        };
        if !allowed_families.contains(&family) {
            continue;
        }
        if jwk
            .common
            .public_key_use
            .as_ref()
            .is_some_and(|usage| *usage != jwk::PublicKeyUse::Signature)
        {
            continue;
        }
        if let Ok(key) = DecodingKey::from_jwk(jwk) {
            keys.insert(kid.clone(), CachedKey { family, key });
        }
    }

    if keys.is_empty() {
        return Err(AppError::external_service(
            "JWKS",
            "JWKS contains no usable verification key for configured algorithms",
        ));
    }

    Ok(keys)
}

#[cfg(test)]
mod tests {
    use super::{JwksConfig, JwtAlgorithm};

    #[test]
    fn auth0_config_normalizes_domain_and_audience() {
        let cfg = JwksConfig::auth0("tenant.us.auth0.com", "https://api.example.com");
        assert_eq!(cfg.jwks_url, "https://tenant.us.auth0.com/.well-known/jwks.json");
        assert_eq!(cfg.issuer.as_deref(), Some("https://tenant.us.auth0.com/"));
        assert_eq!(cfg.audiences, vec!["https://api.example.com".to_string()]);
        assert_eq!(cfg.algorithms, vec![JwtAlgorithm::RS256]);

        let no_aud = JwksConfig::auth0("https://tenant.us.auth0.com/", "");
        assert_eq!(no_aud.jwks_url, "https://tenant.us.auth0.com/.well-known/jwks.json");
        assert_eq!(no_aud.issuer.as_deref(), Some("https://tenant.us.auth0.com/"));
        assert!(no_aud.audiences.is_empty());
    }
}
