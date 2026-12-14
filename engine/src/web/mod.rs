#[cfg(feature = "auth")]
pub mod auth;
pub mod extractors;
pub mod layers;
pub mod response;
pub mod server;

pub use axum::{
    Extension, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, FromRef, State},
    http::StatusCode,
    middleware,
    response::{IntoResponse, Response},
    routing::{delete, get, patch, post, put},
};

#[cfg(feature = "auth")]
pub use self::auth::{
    Auth, AuthGuard, AuthProvider, JwksConfig, JwksVerifier, JwtAlgorithm, RequestParts,
    RouterAuthExt, RouterGuardExt, TaskAuth, TokenAuthProvider,
};
#[cfg(feature = "multipart")]
pub use self::extractors::{FieldData, TryFromMultipart, ValidatedMultipart};
pub use self::extractors::{
    PaginationQuery, PathParam, ValidatedBody, ValidatedBodyWithRaw, ValidatedQuery,
};
pub use self::layers::{HeaderContextExt, require_header};
pub use self::response::{ApiResponse, FileResponse};
pub use self::server::{ServerLauncher, method_not_allowed, not_found};
pub use crate::stores::QueryResult;

/// Conecta los servicios del contenedor raíz (`AppContext`) con Axum `State<T>` para inyectarlos
/// individualmente en los controladores HTTP sin escribir `impl FromRef` repetitivos.
#[macro_export]
macro_rules! provide {
    ($ctx:ty => $($field:ident : $dep:ty),+ $(,)?) => {
        $(
            impl $crate::web::FromRef<$ctx> for $dep {
                #[inline]
                fn from_ref(state: &$ctx) -> Self {
                    state.$field.clone()
                }
            }
        )+
    };
}
