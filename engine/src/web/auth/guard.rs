use std::marker::PhantomData;

use axum::{
    Router,
    extract::{Request, State},
    middleware::{self, Next},
    response::Response,
    routing::MethodRouter,
};

pub use axum::http::request::Parts as RequestParts;

use super::Auth;
use crate::error::{AppError, AppResult};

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
