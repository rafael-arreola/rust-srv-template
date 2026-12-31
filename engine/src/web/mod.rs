mod extractors;
mod layers;
mod response;
mod server;

pub use axum::{
    Extension, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, FromRef, State},
    http::StatusCode,
    middleware,
    response::{IntoResponse, Response},
    routing::{delete, get, patch, post, put},
};

pub use self::extractors::{PaginationQuery, PathParam, ValidatedBody, ValidatedQuery};
pub use self::response::ApiResponse;
pub use self::server::ServerLauncher;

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
