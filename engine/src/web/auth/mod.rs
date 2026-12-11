pub mod jwks;
pub mod policy;

use std::collections::HashSet;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use async_trait::async_trait;
use axum::{
    Router,
    extract::{FromRequestParts, Request, State},
    http::{HeaderMap, header::AUTHORIZATION, request::Parts},
    middleware::{self, Next},
    response::Response,
};

pub use self::jwks::{JwtJwksAuthProvider, JwtJwksClaims, JwtJwksConfig};
pub use self::policy::{Policy, RequirePermissionExt};
use crate::context::{Actor, DelegatedCredential};
use crate::error::{AppError, AppResult};

const MAX_AUTHORIZATION_HEADER_BYTES: usize = 16 * 1024 + 64;
const X_FORWARDED_AUTHORIZATION: &str = "x-forwarded-authorization";

impl From<&AuthPrincipal> for Actor {
    fn from(principal: &AuthPrincipal) -> Self {
        Self {
            provider: principal.provider,
            client_id: principal.client_id.clone(),
            email: principal.email.clone(),
        }
    }
}

/// Identidad autenticada resuelta por un proveedor de autenticación.
#[derive(Clone, PartialEq, Eq)]
pub struct AuthPrincipal {
    pub provider: &'static str,
    pub client_id: String,
    pub user_id: Option<String>,
    pub email: Option<String>,
    pub permissions: HashSet<String>,
    pub token: String,
}

impl fmt::Debug for AuthPrincipal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AuthPrincipal")
            .field("provider", &self.provider)
            .field("client_id", &self.client_id)
            .field("user_id", &self.user_id)
            .field("email", &self.email)
            .field("permissions", &self.permissions)
            .field("token", &"<redacted>")
            .finish()
    }
}

impl AuthPrincipal {
    /// Constructor mínimo para tokens básicos o clientes M2M sin tener que armar el struct completo.
    pub fn new(provider: &'static str, client_id: impl Into<String>) -> Self {
        Self {
            provider,
            client_id: client_id.into(),
            user_id: None,
            email: None,
            permissions: HashSet::new(),
            token: String::new(),
        }
    }

    #[must_use]
    pub fn with_user(mut self, user_id: impl Into<String>, email: Option<String>) -> Self {
        self.user_id = Some(user_id.into());
        self.email = email;
        self
    }

    #[must_use]
    pub fn with_permissions<I, S>(mut self, permissions: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.permissions = permissions.into_iter().map(Into::into).collect();
        self
    }

    pub fn has_permission(&self, permission: &str) -> bool {
        let trimmed = permission.trim();
        if trimmed.is_empty() {
            return false;
        }
        self.permissions.contains(trimmed) || self.permissions.contains("*")
    }

    pub fn has_all_permissions(&self, permissions: &[&str]) -> bool {
        !permissions.is_empty()
            && permissions.iter().all(|permission| self.has_permission(permission))
    }

    pub fn has_any_permission(&self, permissions: &[&str]) -> bool {
        permissions.iter().any(|permission| self.has_permission(permission))
    }
}

impl<S: Send + Sync> FromRequestParts<S> for AuthPrincipal {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts.extensions.get::<AuthPrincipal>().cloned().ok_or_else(|| {
            AppError::unauthorized("Missing authentication context. Bearer token required.")
        })
    }
}

#[async_trait]
pub trait AuthProvider: Send + Sync + 'static {
    fn name(&self) -> &'static str;
    async fn authenticate(&self, token: &str) -> AppResult<AuthPrincipal>;
}

#[async_trait]
impl<T: AuthProvider + ?Sized> AuthProvider for Arc<T> {
    fn name(&self) -> &'static str {
        (**self).name()
    }

    async fn authenticate(&self, token: &str) -> AppResult<AuthPrincipal> {
        (**self).authenticate(token).await
    }
}

type TokenEvaluator = Arc<
    dyn Fn(String) -> Pin<Box<dyn Future<Output = AppResult<AuthPrincipal>> + Send>> + Send + Sync,
>;

/// Proveedor de autenticación por token básico / API Key donde el servicio define su propia
/// fórmula asíncrona de evaluación (ej. consulta en Redis/Mongo, HMAC, o secreto estático).
#[derive(Clone)]
pub struct TokenAuthProvider {
    provider_name: &'static str,
    evaluator: TokenEvaluator,
}

impl TokenAuthProvider {
    pub fn new<F, Fut>(provider_name: &'static str, evaluator: F) -> Self
    where
        F: Fn(String) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = AppResult<AuthPrincipal>> + Send + 'static,
    {
        Self { provider_name, evaluator: Arc::new(move |token| Box::pin(evaluator(token))) }
    }

    /// Variante directa para tokens estáticos compartidos comparados en tiempo constante.
    pub fn static_secret(provider_name: &'static str, secret: impl Into<String>) -> Self {
        let expected = Arc::new(secret.into());
        Self::new(provider_name, move |presented| {
            let expected = Arc::clone(&expected);
            async move {
                if expected.is_empty() {
                    return Err(AppError::internal(format!(
                        "auth provider '{provider_name}' secret is not configured"
                    )));
                }
                if !constant_time_eq(presented.as_bytes(), expected.as_bytes()) {
                    return Err(AppError::unauthorized("Invalid authentication token."));
                }
                Ok(AuthPrincipal::new(provider_name, provider_name))
            }
        })
    }
}

#[async_trait]
impl AuthProvider for TokenAuthProvider {
    fn name(&self) -> &'static str {
        self.provider_name
    }

    #[tracing::instrument(skip_all, fields(provider = self.provider_name))]
    async fn authenticate(&self, token: &str) -> AppResult<AuthPrincipal> {
        let mut principal = (self.evaluator)(token.to_string()).await?;
        if principal.token.is_empty() {
            principal.token = token.to_string();
        }
        Ok(principal)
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

#[tracing::instrument(skip_all, fields(provider = provider.name()))]
pub async fn auth_middleware(
    State(provider): State<Arc<dyn AuthProvider>>,
    mut req: Request,
    next: Next,
) -> Result<Response, AppError> {
    let token = extract_bearer_token(req.headers())?;
    let principal = provider.authenticate(token).await?;
    strip_auth_headers(req.headers_mut());
    req.extensions_mut().insert(Actor::from(&principal));
    req.extensions_mut().insert(principal);
    Ok(next.run(req).await)
}

#[tracing::instrument(skip_all, fields(provider = provider.name()))]
pub async fn relay_auth_middleware(
    State(provider): State<Arc<dyn AuthProvider>>,
    mut req: Request,
    next: Next,
) -> Result<Response, AppError> {
    let credential = extract_bearer_token(req.headers())?.to_owned();
    let principal = provider.authenticate(&credential).await?;
    strip_auth_headers(req.headers_mut());
    req.extensions_mut().insert(Actor::from(&principal));
    req.extensions_mut().insert(DelegatedCredential::new(credential));
    req.extensions_mut().insert(principal);
    Ok(next.run(req).await)
}

#[tracing::instrument(skip_all, fields(provider = provider.name(), header = header_name))]
pub async fn header_auth_middleware(
    State((header_name, provider)): State<(&'static str, Arc<dyn AuthProvider>)>,
    mut req: Request,
    next: Next,
) -> Result<Response, AppError> {
    let token = extract_raw_header_token(req.headers(), header_name)?;
    let principal = provider.authenticate(token).await?;
    req.headers_mut().remove(header_name);
    req.extensions_mut().insert(Actor::from(&principal));
    req.extensions_mut().insert(principal);
    Ok(next.run(req).await)
}

/// Extensión fluida para proteger reinos de rutas (`ui`, `xb`, `worker`, `b2b`) en `routes.rs`.
pub trait RouterAuthExt: Sized {
    fn with_jwt_auth(self, provider: impl AuthProvider) -> Self;
    fn with_relay_auth(self, provider: impl AuthProvider) -> Self;
    fn with_header_auth(self, header_name: &'static str, provider: impl AuthProvider) -> Self;
    fn with_task_auth(self, secret: impl Into<String>) -> Self;
}

impl<S: Clone + Send + Sync + 'static> RouterAuthExt for Router<S> {
    fn with_jwt_auth(self, provider: impl AuthProvider) -> Self {
        let provider: Arc<dyn AuthProvider> = Arc::new(provider);
        self.route_layer(middleware::from_fn_with_state(provider, auth_middleware))
    }

    fn with_relay_auth(self, provider: impl AuthProvider) -> Self {
        let provider: Arc<dyn AuthProvider> = Arc::new(provider);
        self.route_layer(middleware::from_fn_with_state(provider, relay_auth_middleware))
    }

    fn with_header_auth(self, header_name: &'static str, provider: impl AuthProvider) -> Self {
        let provider: Arc<dyn AuthProvider> = Arc::new(provider);
        self.route_layer(middleware::from_fn_with_state(
            (header_name, provider),
            header_auth_middleware,
        ))
    }

    fn with_task_auth(self, secret: impl Into<String>) -> Self {
        self.with_jwt_auth(TokenAuthProvider::static_secret("task", secret))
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
    use axum::{
        body::Body,
        http::{Request, StatusCode},
        routing::get,
    };
    use tower::ServiceExt;

    use super::*;

    struct StubAuth;

    #[async_trait]
    impl AuthProvider for StubAuth {
        fn name(&self) -> &'static str {
            "stub"
        }

        async fn authenticate(&self, token: &str) -> AppResult<AuthPrincipal> {
            Ok(AuthPrincipal::new("stub", "ui-app")
                .with_user("u1", None)
                .with_permissions(["orders:read"]))
            .map(|mut p| {
                p.token = token.into();
                p
            })
        }
    }

    #[tokio::test]
    async fn fluent_permissions_and_relay_auth_enforce_policies_and_strip_header() {
        let provider: Arc<dyn AuthProvider> = Arc::new(StubAuth);
        let app = Router::new()
            .route(
                "/orders",
                get(|cred: DelegatedCredential, req: Request<Body>| async move {
                    assert!(req.headers().get(AUTHORIZATION).is_none());
                    assert!(req.headers().get(X_FORWARDED_AUTHORIZATION).is_none());
                    assert_eq!(cred.as_str(), "tok123");
                    "ok"
                })
                .require_permission("orders:read"),
            )
            .route("/admin", get(|| async { "secret" }).require_permission("orders:admin"))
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
                    .expect("req"),
            )
            .await
            .expect("res");
        assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn custom_token_evaluator_and_header_auth_work_seamlessly() {
        let provider = TokenAuthProvider::new("api-key", |token| async move {
            if token == "k_live_123" {
                Ok(AuthPrincipal::new("api-key", "partner_99")
                    .with_permissions(["shipments:write"]))
            } else {
                Err(AppError::unauthorized("invalid key"))
            }
        });

        let app = Router::new()
            .route(
                "/hook",
                get(|actor: Actor, req: Request<Body>| async move {
                    assert!(req.headers().get("x-api-key").is_none());
                    actor.client_id
                })
                .require_permission("shipments:write"),
            )
            .with_header_auth("x-api-key", provider);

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
            .route("/job", get(|actor: Actor| async move { actor.client_id }))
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
