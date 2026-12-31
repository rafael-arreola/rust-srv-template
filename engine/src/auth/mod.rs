mod jwks;

use std::fmt;
use std::future::Future;
use std::marker::PhantomData;
use std::ops::Deref;
use std::sync::Arc;

use axum::{
    Router,
    extract::{FromRequestParts, Request, State},
    http::{HeaderMap, header::AUTHORIZATION, request::Parts},
    middleware::{self, Next},
    response::Response,
    routing::MethodRouter,
};

pub use axum::http::request::Parts as RequestParts;

pub use self::jwks::{JwksConfig, JwksVerifier, JwtAlgorithm};
use crate::error::{AppError, AppResult};

const MAX_AUTHORIZATION_HEADER_BYTES: usize = 16 * 1024 + 64;
const X_FORWARDED_AUTHORIZATION: &str = "x-forwarded-authorization";

/// Extractor HTTP tipado para la identidad resuelta por el `AuthProvider` del reino.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Auth<I>(pub I);

impl<I> Auth<I> {
    /// Extrae la identidad autenticada del servicio.
    pub fn into_inner(self) -> I {
        self.0
    }
}

impl<I> Deref for Auth<I> {
    type Target = I;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<S: Send + Sync, I: Clone + Send + Sync + 'static> FromRequestParts<S> for Auth<I> {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<Self>()
            .cloned()
            .ok_or_else(|| AppError::unauthorized("Missing authentication context."))
    }
}

/// Credencial Bearer verificada y conservada en las extensiones HTTP en rutas montadas con
/// `with_relay_auth` para llamadas delegadas hacia APIs internas.
#[derive(Clone, PartialEq, Eq)]
pub struct DelegatedCredential(String);

impl DelegatedCredential {
    /// Envuelve el token Bearer verificado redactando su contenido en `Debug`.
    pub fn new(token: impl Into<String>) -> Self {
        Self(token.into())
    }

    /// Devuelve el token Bearer crudo para reenviarlo en llamadas internas delegadas.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for DelegatedCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DelegatedCredential(<redacted>)")
    }
}

impl<S: Send + Sync> FromRequestParts<S> for DelegatedCredential {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<Self>()
            .cloned()
            .ok_or_else(|| AppError::unauthorized("Missing delegated credential."))
    }
}

/// Identidad mínima para endpoints internos protegidos con `.with_task_auth(secret)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaskAuth;

/// Contrato implementado por el servicio para autenticar un token y construir su propia identidad.
pub trait AuthProvider: Send + Sync + 'static {
    /// Tipo de identidad de dominio que se inyectará en `Auth<Self::Identity>`.
    type Identity: Clone + Send + Sync + 'static;

    /// Nombre corto del proveedor registrado en los spans de tracing.
    fn name(&self) -> &'static str;

    /// Valida `token` y devuelve la identidad autenticada o un `AppError` (`401`/`403`/`5xx`).
    fn authenticate(&self, token: &str) -> impl Future<Output = AppResult<Self::Identity>> + Send;
}

impl<T: AuthProvider> AuthProvider for Arc<T> {
    type Identity = T::Identity;

    fn name(&self) -> &'static str {
        (**self).name()
    }

    fn authenticate(&self, token: &str) -> impl Future<Output = AppResult<Self::Identity>> + Send {
        (**self).authenticate(token)
    }
}

#[derive(Clone)]
struct StaticSecretAuth(Arc<str>);

impl AuthProvider for StaticSecretAuth {
    type Identity = TaskAuth;

    fn name(&self) -> &'static str {
        "task"
    }

    async fn authenticate(&self, token: &str) -> AppResult<Self::Identity> {
        if self.0.is_empty() {
            return Err(AppError::internal("auth provider 'task' secret is not configured"));
        }
        if !constant_time_eq(token.as_bytes(), self.0.as_bytes()) {
            return Err(AppError::unauthorized("Invalid authentication token."));
        }
        Ok(TaskAuth)
    }
}

/// Extrae `Bearer <token>` desde `X-Forwarded-Authorization` (prioritario tras API Gateway) o
/// `Authorization`.
pub fn extract_bearer_token(headers: &HeaderMap) -> AppResult<&str> {
    let header_name = if headers.contains_key(X_FORWARDED_AUTHORIZATION) {
        X_FORWARDED_AUTHORIZATION
    } else {
        AUTHORIZATION.as_str()
    };

    let auth_str = extract_raw_header_token(headers, header_name)?;
    let (scheme, credential) =
        auth_str.split_once(|ch: char| ch.is_ascii_whitespace()).ok_or_else(|| {
            AppError::unauthorized(
                "The Authorization header must use the Bearer scheme ('Bearer <token>').",
            )
        })?;

    if !scheme.eq_ignore_ascii_case("Bearer") {
        return Err(AppError::unauthorized(
            "The Authorization header must use the Bearer scheme ('Bearer <token>').",
        ));
    }

    let token = credential.trim();
    if token.is_empty() {
        return Err(AppError::unauthorized("The provided Bearer token is empty."));
    }

    Ok(token)
}

fn extract_raw_header_token<'a>(headers: &'a HeaderMap, header_name: &str) -> AppResult<&'a str> {
    let mut values = headers.get_all(header_name).iter();
    let value = values.next().ok_or_else(|| {
        AppError::unauthorized(format!("Missing required '{header_name}' credential header."))
    })?;

    if values.next().is_some() || value.as_bytes().len() > MAX_AUTHORIZATION_HEADER_BYTES {
        return Err(AppError::unauthorized(format!("Unsupported '{header_name}' header.")));
    }

    let token = value
        .to_str()
        .map_err(|_| {
            AppError::unauthorized(format!("The '{header_name}' header must be valid UTF-8."))
        })?
        .trim();

    if token.is_empty() {
        return Err(AppError::unauthorized(format!("The '{header_name}' token is empty.")));
    }

    Ok(token)
}

fn strip_auth_headers(headers: &mut HeaderMap) {
    headers.remove(AUTHORIZATION);
    headers.remove(X_FORWARDED_AUTHORIZATION);
}

#[derive(Clone, Copy)]
enum AuthScheme {
    Bearer { relay: bool },
    Header(&'static str),
}

struct AuthLayerState<P> {
    scheme: AuthScheme,
    provider: Arc<P>,
}

impl<P> Clone for AuthLayerState<P> {
    fn clone(&self) -> Self {
        Self { scheme: self.scheme, provider: Arc::clone(&self.provider) }
    }
}

#[tracing::instrument(skip_all, fields(provider = state.provider.name()))]
async fn auth_middleware<P: AuthProvider>(
    State(state): State<AuthLayerState<P>>,
    mut req: Request,
    next: Next,
) -> Result<Response, AppError> {
    match state.scheme {
        AuthScheme::Bearer { relay } => {
            let token = extract_bearer_token(req.headers())?;
            let relay_credential = relay.then(|| token.to_owned());
            let identity = state.provider.authenticate(token).await?;
            strip_auth_headers(req.headers_mut());
            if let Some(credential) = relay_credential {
                req.extensions_mut().insert(DelegatedCredential::new(credential));
            }
            req.extensions_mut().insert(Auth(identity));
        }
        AuthScheme::Header(header_name) => {
            let token = extract_raw_header_token(req.headers(), header_name)?;
            let identity = state.provider.authenticate(token).await?;
            req.headers_mut().remove(header_name);
            req.extensions_mut().insert(Auth(identity));
        }
    }

    Ok(next.run(req).await)
}

/// Extensión fluida para proteger reinos de rutas (`ui`, `xb`, `worker`, `b2b`) en `app.rs`.
pub trait RouterAuthExt: Sized {
    /// Exige autenticación `Bearer` con `provider` sin conservar la credencial cruda.
    fn with_bearer_auth<P: AuthProvider>(self, provider: P) -> Self;
    /// Exige autenticación `Bearer` con `provider` e inyecta `DelegatedCredential` para relay.
    fn with_relay_auth<P: AuthProvider>(self, provider: P) -> Self;
    /// Exige autenticación usando la cabecera personalizada `header_name`.
    fn with_header_auth<P: AuthProvider>(self, header_name: &'static str, provider: P) -> Self;
    /// Exige un token Bearer estático compartido comparado en tiempo constante (ej. colas o workers).
    fn with_task_auth(self, secret: impl Into<String>) -> Self;
}

impl<S: Clone + Send + Sync + 'static> RouterAuthExt for Router<S> {
    fn with_bearer_auth<P: AuthProvider>(self, provider: P) -> Self {
        let state = AuthLayerState {
            scheme: AuthScheme::Bearer { relay: false },
            provider: Arc::new(provider),
        };
        self.route_layer(middleware::from_fn_with_state(state, auth_middleware::<P>))
    }

    fn with_relay_auth<P: AuthProvider>(self, provider: P) -> Self {
        let state = AuthLayerState {
            scheme: AuthScheme::Bearer { relay: true },
            provider: Arc::new(provider),
        };
        self.route_layer(middleware::from_fn_with_state(state, auth_middleware::<P>))
    }

    fn with_header_auth<P: AuthProvider>(self, header_name: &'static str, provider: P) -> Self {
        let state = AuthLayerState {
            scheme: AuthScheme::Header(header_name),
            provider: Arc::new(provider),
        };
        self.route_layer(middleware::from_fn_with_state(state, auth_middleware::<P>))
    }

    fn with_task_auth(self, secret: impl Into<String>) -> Self {
        self.with_bearer_auth(StaticSecretAuth(Arc::from(secret.into())))
    }
}

/// Regla de autorización definida por el servicio sobre su propia identidad tipada y los metadatos
/// de la petición HTTP.
pub trait AuthGuard: Clone + Send + Sync + 'static {
    /// Identidad autenticada que debe haber sido insertada previamente por el middleware de auth.
    type Identity: Clone + Send + Sync + 'static;

    /// Autoriza la petición devolviendo `Ok(())` o la rechaza con `AppError` (habitualmente `403`).
    fn check(&self, identity: &Self::Identity, parts: &RequestParts) -> AppResult<()>;
}

struct PredicateGuard<I, F> {
    predicate: F,
    _identity: PhantomData<fn() -> I>,
}

impl<I, F: Clone> Clone for PredicateGuard<I, F> {
    fn clone(&self) -> Self {
        Self { predicate: self.predicate.clone(), _identity: PhantomData }
    }
}

impl<I, F> AuthGuard for PredicateGuard<I, F>
where
    I: Clone + Send + Sync + 'static,
    F: Fn(&I) -> bool + Clone + Send + Sync + 'static,
{
    type Identity = I;

    fn check(&self, identity: &Self::Identity, _parts: &RequestParts) -> AppResult<()> {
        if (self.predicate)(identity) { Ok(()) } else { Err(AppError::forbidden("")) }
    }
}

async fn enforce_guard<G: AuthGuard>(
    State(guard): State<G>,
    req: Request,
    next: Next,
) -> Result<Response, AppError> {
    let (parts, body) = req.into_parts();
    let auth = parts
        .extensions
        .get::<Auth<G::Identity>>()
        .ok_or_else(|| AppError::unauthorized("Missing authentication context."))?;

    guard.check(&auth.0, &parts)?;
    Ok(next.run(Request::from_parts(parts, body)).await)
}

/// Extensión fluida para adjuntar guardas de autorización sobre rutas (`get(h).guard(...)`)
/// o sub-routers completos.
pub trait RouterGuardExt: Sized {
    /// Exige que la guarda declarada por el negocio autorice la petición.
    fn guard<G: AuthGuard>(self, guard: G) -> Self;

    /// Atajo para validar un predicado síncrono inline sobre la identidad autenticada (`403` si falla).
    fn require<I, F>(self, predicate: F) -> Self
    where
        I: Clone + Send + Sync + 'static,
        F: Fn(&I) -> bool + Clone + Send + Sync + 'static,
    {
        self.guard(PredicateGuard { predicate, _identity: PhantomData })
    }
}

impl<S: Clone + Send + Sync + 'static> RouterGuardExt for MethodRouter<S> {
    fn guard<G: AuthGuard>(self, guard: G) -> Self {
        self.route_layer(middleware::from_fn_with_state(guard, enforce_guard::<G>))
    }
}

impl<S: Clone + Send + Sync + 'static> RouterGuardExt for Router<S> {
    fn guard<G: AuthGuard>(self, guard: G) -> Self {
        self.route_layer(middleware::from_fn_with_state(guard, enforce_guard::<G>))
    }
}

/// Comparación en tiempo constante para validar secretos o API Keys sin filtración temporal.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let difference = a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y));
    std::hint::black_box(difference) == 0
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use axum::{
        body::Body,
        http::{Request, StatusCode},
        routing::get,
    };
    use tower::ServiceExt;

    use super::*;

    #[derive(Clone, Debug)]
    struct TestSession {
        user_id: String,
        grants: HashSet<String>,
    }

    #[derive(Clone, Copy)]
    struct RequireGrant(&'static str);

    impl AuthGuard for RequireGrant {
        type Identity = TestSession;

        fn check(&self, session: &TestSession, _parts: &RequestParts) -> AppResult<()> {
            if session.grants.contains(self.0) {
                Ok(())
            } else {
                Err(AppError::forbidden("Missing required grant."))
            }
        }
    }

    struct StubAuth;

    impl AuthProvider for StubAuth {
        type Identity = TestSession;

        fn name(&self) -> &'static str {
            "stub"
        }

        async fn authenticate(&self, _token: &str) -> AppResult<Self::Identity> {
            Ok(TestSession {
                user_id: "u1".to_string(),
                grants: HashSet::from(["orders:read".to_string()]),
            })
        }
    }

    #[tokio::test]
    async fn fluent_guards_and_relay_auth_enforce_rules_and_strip_header() {
        let provider = Arc::new(StubAuth);
        let app = Router::new()
            .route(
                "/orders",
                get(
                    |Auth(session): Auth<TestSession>,
                     cred: DelegatedCredential,
                     req: Request<Body>| async move {
                        assert!(req.headers().get(AUTHORIZATION).is_none());
                        assert!(req.headers().get(X_FORWARDED_AUTHORIZATION).is_none());
                        assert_eq!(cred.as_str(), "tok123");
                        session.user_id
                    },
                )
                .guard(RequireGrant("orders:read")),
            )
            .route(
                "/admin",
                get(|| async { "secret" })
                    .require(|s: &TestSession| s.grants.contains("orders:admin")),
            )
            .with_relay_auth(provider);

        let ok = app
            .clone()
            .oneshot(
                Request::get("/orders")
                    .header(X_FORWARDED_AUTHORIZATION, "Bearer tok123")
                    .body(Body::empty())
                    .expect("req"),
            )
            .await
            .expect("res");
        assert_eq!(ok.status(), StatusCode::OK);

        let forbidden = app
            .oneshot(
                Request::get("/admin")
                    .header(AUTHORIZATION, "Bearer tok123")
                    .body(Body::empty())
                    .expect("res"),
            )
            .await
            .expect("res");
        assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);
    }

    #[derive(Clone, Debug)]
    struct Partner {
        id: String,
        can_write: bool,
    }

    struct ApiKeyAuth;

    impl AuthProvider for ApiKeyAuth {
        type Identity = Partner;

        fn name(&self) -> &'static str {
            "api-key"
        }

        async fn authenticate(&self, token: &str) -> AppResult<Self::Identity> {
            if constant_time_eq(token.as_bytes(), b"k_live_123") {
                Ok(Partner { id: "partner_99".to_string(), can_write: true })
            } else {
                Err(AppError::unauthorized("invalid key"))
            }
        }
    }

    #[tokio::test]
    async fn custom_header_auth_provider_works_seamlessly() {
        let app = Router::new()
            .route(
                "/hook",
                get(|Auth(partner): Auth<Partner>, req: Request<Body>| async move {
                    assert!(req.headers().get("x-api-key").is_none());
                    partner.id
                })
                .require(|p: &Partner| p.can_write),
            )
            .with_header_auth("x-api-key", ApiKeyAuth);

        let ok = app
            .clone()
            .oneshot(
                Request::get("/hook")
                    .header("x-api-key", "k_live_123")
                    .body(Body::empty())
                    .expect("req"),
            )
            .await
            .expect("res");
        assert_eq!(ok.status(), StatusCode::OK);

        let bad = app
            .oneshot(
                Request::get("/hook")
                    .header("x-api-key", "wrong")
                    .body(Body::empty())
                    .expect("req"),
            )
            .await
            .expect("res");
        assert_eq!(bad.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn task_auth_validates_static_bearer_secret() {
        let app = Router::new()
            .route("/job", get(|Auth(_task): Auth<TaskAuth>| async move { "ok" }))
            .with_task_auth("secret");

        let ok = app
            .clone()
            .oneshot(
                Request::get("/job")
                    .header(AUTHORIZATION, "Bearer secret")
                    .body(Body::empty())
                    .expect("req"),
            )
            .await
            .expect("res");
        assert_eq!(ok.status(), StatusCode::OK);

        let bad = app
            .oneshot(
                Request::get("/job")
                    .header(AUTHORIZATION, "Bearer wrong")
                    .body(Body::empty())
                    .expect("req"),
            )
            .await
            .expect("res");
        assert_eq!(bad.status(), StatusCode::UNAUTHORIZED);
    }
}
