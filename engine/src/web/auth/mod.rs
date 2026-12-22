pub mod guard;
pub mod jwks;

use std::future::Future;
use std::ops::Deref;
use std::pin::Pin;
use std::sync::Arc;

use axum::{
    Router,
    extract::{FromRequestParts, Request, State},
    http::{HeaderMap, header::AUTHORIZATION, request::Parts},
    middleware::{self, Next},
    response::Response,
};

pub use self::guard::{AuthGuard, RequestParts, RouterGuardExt};
pub use self::jwks::{JwksConfig, JwksVerifier, JwtAlgorithm};
use crate::context::DelegatedCredential;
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

type TokenEvaluator<I> =
    Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = AppResult<I>> + Send>> + Send + Sync>;

/// Proveedor de autenticación por token (API Key, token opaco o secreto estático) que delega al
/// servicio la evaluación asíncrona hacia cualquier identidad tipada `I`.
pub struct TokenAuthProvider<I> {
    provider_name: &'static str,
    evaluator: TokenEvaluator<I>,
}

impl<I> Clone for TokenAuthProvider<I> {
    fn clone(&self) -> Self {
        Self { provider_name: self.provider_name, evaluator: Arc::clone(&self.evaluator) }
    }
}

impl<I: Clone + Send + Sync + 'static> TokenAuthProvider<I> {
    /// Crea un proveedor delegando la validación del token al cierre asíncrono `evaluator`.
    pub fn new<F, Fut>(provider_name: &'static str, evaluator: F) -> Self
    where
        F: Fn(String) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = AppResult<I>> + Send + 'static,
    {
        Self { provider_name, evaluator: Arc::new(move |token| Box::pin(evaluator(token))) }
    }
}

impl TokenAuthProvider<TaskAuth> {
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
                Ok(TaskAuth)
            }
        })
    }
}

impl<I: Clone + Send + Sync + 'static> AuthProvider for TokenAuthProvider<I> {
    type Identity = I;

    fn name(&self) -> &'static str {
        self.provider_name
    }

    #[tracing::instrument(skip_all, fields(provider = self.provider_name))]
    async fn authenticate(&self, token: &str) -> AppResult<Self::Identity> {
        (self.evaluator)(token.to_string()).await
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

/// Middleware que autentica `Bearer <token>`, elimina cabeceras de auth e inyecta `Auth<P::Identity>`.
#[tracing::instrument(skip_all, fields(provider = provider.name()))]
pub async fn bearer_auth_middleware<P: AuthProvider>(
    State(provider): State<Arc<P>>,
    mut req: Request,
    next: Next,
) -> Result<Response, AppError> {
    let token = extract_bearer_token(req.headers())?;
    let identity = provider.authenticate(token).await?;
    strip_auth_headers(req.headers_mut());
    req.extensions_mut().insert(Auth(identity));
    Ok(next.run(req).await)
}

/// Middleware igual a [`bearer_auth_middleware`] que además conserva el token verificado en
/// `DelegatedCredential` para llamadas salientes delegadas.
#[tracing::instrument(skip_all, fields(provider = provider.name()))]
pub async fn relay_auth_middleware<P: AuthProvider>(
    State(provider): State<Arc<P>>,
    mut req: Request,
    next: Next,
) -> Result<Response, AppError> {
    let credential = extract_bearer_token(req.headers())?.to_owned();
    let identity = provider.authenticate(&credential).await?;
    strip_auth_headers(req.headers_mut());
    req.extensions_mut().insert(DelegatedCredential::new(credential));
    req.extensions_mut().insert(Auth(identity));
    Ok(next.run(req).await)
}

/// Middleware que lee y valida un token desde la cabecera `header_name`, la retira e inyecta `Auth<P::Identity>`.
#[tracing::instrument(skip_all, fields(provider = provider.name(), header = header_name))]
pub async fn header_auth_middleware<P: AuthProvider>(
    State((header_name, provider)): State<(&'static str, Arc<P>)>,
    mut req: Request,
    next: Next,
) -> Result<Response, AppError> {
    let token = extract_raw_header_token(req.headers(), header_name)?;
    let identity = provider.authenticate(token).await?;
    req.headers_mut().remove(header_name);
    req.extensions_mut().insert(Auth(identity));
    Ok(next.run(req).await)
}

/// Extensión fluida para proteger reinos de rutas (`ui`, `xb`, `worker`, `b2b`) en `routes.rs`.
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
        self.route_layer(middleware::from_fn_with_state(
            Arc::new(provider),
            bearer_auth_middleware::<P>,
        ))
    }

    fn with_relay_auth<P: AuthProvider>(self, provider: P) -> Self {
        self.route_layer(middleware::from_fn_with_state(
            Arc::new(provider),
            relay_auth_middleware::<P>,
        ))
    }

    fn with_header_auth<P: AuthProvider>(self, header_name: &'static str, provider: P) -> Self {
        self.route_layer(middleware::from_fn_with_state(
            (header_name, Arc::new(provider)),
            header_auth_middleware::<P>,
        ))
    }

    fn with_task_auth(self, secret: impl Into<String>) -> Self {
        self.with_bearer_auth(TokenAuthProvider::static_secret("task", secret))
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
                    .expect("req"),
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

    #[tokio::test]
    async fn custom_token_evaluator_and_header_auth_work_seamlessly() {
        let provider = TokenAuthProvider::new("api-key", |token| async move {
            if token == "k_live_123" {
                Ok(Partner { id: "partner_99".to_string(), can_write: true })
            } else {
                Err(AppError::unauthorized("invalid key"))
            }
        });

        let app = Router::new()
            .route(
                "/hook",
                get(|Auth(partner): Auth<Partner>, req: Request<Body>| async move {
                    assert!(req.headers().get("x-api-key").is_none());
                    partner.id
                })
                .require(|p: &Partner| p.can_write),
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
