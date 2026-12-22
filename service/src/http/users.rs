use engine::AppResult;
use engine::web::{
    ApiResponse, PaginationQuery, PathParam, QueryResult, Router, State, StatusCode, ValidatedBody,
    ValidatedQuery, get, post,
};
use serde::Deserialize;
use validator::Validate;

use crate::bootstrap::AppContext;
use crate::models::{User, UserId};
use crate::services::UserService;

// ── FORM REQUESTS ─────────────────────────────────────────────────────────

#[derive(Debug, Deserialize, Validate)]
struct ListUsersQuery {
    #[validate(length(max = 100, message = "Search term must be at most 100 characters"))]
    search: Option<String>,
}

#[derive(Debug, Deserialize, Validate)]
struct CreateUserRequest {
    #[validate(length(min = 2, max = 100, message = "Name must be between 2 and 100 characters"))]
    name: String,

    #[validate(email(message = "Invalid email format"))]
    email: String,
}

#[derive(Debug, Deserialize, Validate)]
struct UpdateUserRequest {
    #[validate(length(min = 2, max = 100, message = "Name must be between 2 and 100 characters"))]
    name: String,

    #[validate(email(message = "Invalid email format"))]
    email: String,

    version: u32,
}

// ── CONTROLADOR HTTP (Solo invoca UserService inyectado vía State) ────────

/// Registra las rutas HTTP del dominio de usuarios.
///
/// # Retorno
/// Devuelve un `Router<AppContext>` con endpoints CRUD y listado paginado.
pub fn routes() -> Router<AppContext> {
    Router::new()
        .route("/", post(create_user).get(list_users))
        .route("/{id}", get(get_user).put(update_user).delete(delete_user))
}

/// Crea un usuario nuevo a partir del cuerpo validado.
///
/// # Parámetros
/// - `req`: carga JSON con `name` y `email`.
///
/// # Retorno
/// Devuelve `201 CREATED` con `ApiResponse<User>`.
///
/// # Errores
/// Retorna `AppError::invalid` (`400`), `AppError::already_exists` (`409`) o errores del servicio.
#[tracing::instrument(skip_all)]
async fn create_user(
    State(users): State<UserService>,
    ValidatedBody(req): ValidatedBody<CreateUserRequest>,
) -> AppResult<ApiResponse<User>> {
    Ok(ApiResponse::created(users.create(req.name, req.email).await?))
}

/// Obtiene el detalle de un usuario activo por su identificador.
///
/// # Parámetros
/// - `id`: identificador `UserId` tomado de la ruta `{id}`.
///
/// # Retorno
/// Devuelve `200 OK` con `ApiResponse<User>`.
///
/// # Errores
/// Retorna `AppError::not_found` (`404`) si el usuario no existe o está eliminado.
#[tracing::instrument(skip_all)]
async fn get_user(
    State(users): State<UserService>,
    PathParam(id): PathParam<UserId>,
) -> AppResult<ApiResponse<User>> {
    Ok(ApiResponse::ok(users.find_active(&id).await?))
}

/// Lista usuarios activos aplicando paginación y búsqueda opcional.
///
/// # Parámetros
/// - `pagination`: parámetros `page` y `limit` (`PaginationQuery`).
/// - `filter`: filtro opcional con `search` (`ListUsersQuery`).
///
/// # Retorno
/// Devuelve `200 OK` con `ApiResponse<QueryResult<User>>`.
///
/// # Errores
/// Retorna `AppError::invalid` (`400`) ante query params inválidos o propaga fallos del servicio.
#[tracing::instrument(skip_all)]
async fn list_users(
    State(users): State<UserService>,
    ValidatedQuery(pagination): ValidatedQuery<PaginationQuery>,
    ValidatedQuery(filter): ValidatedQuery<ListUsersQuery>,
) -> AppResult<ApiResponse<QueryResult<User>>> {
    Ok(ApiResponse::ok(users.list(filter.search, pagination.skip(), pagination.limit()).await?))
}

/// Actualiza el perfil de un usuario activo validando control de concurrencia optimista.
///
/// # Parámetros
/// - `id`: identificador `UserId` tomado de la ruta `{id}`.
/// - `req`: carga JSON con `name`, `email` y `version`.
///
/// # Retorno
/// Devuelve `200 OK` con `ApiResponse<User>`.
///
/// # Errores
/// Retorna `AppError::not_found` (`404`), `AppError::invalid` (`400`), `AppError::already_exists` (`409`) o conflicto de versión (`409`).
#[tracing::instrument(skip_all)]
async fn update_user(
    State(users): State<UserService>,
    PathParam(id): PathParam<UserId>,
    ValidatedBody(req): ValidatedBody<UpdateUserRequest>,
) -> AppResult<ApiResponse<User>> {
    Ok(ApiResponse::ok(users.update(&id, req.name, req.email, req.version).await?))
}

/// Realiza el borrado lógico de un usuario activo.
///
/// # Parámetros
/// - `id`: identificador `UserId` tomado de la ruta `{id}`.
///
/// # Retorno
/// Devuelve `204 NO_CONTENT` sin cuerpo.
///
/// # Errores
/// Retorna `AppError::not_found` (`404`) si el usuario no existe o ya estaba eliminado.
#[tracing::instrument(skip_all)]
async fn delete_user(
    State(users): State<UserService>,
    PathParam(id): PathParam<UserId>,
) -> AppResult<StatusCode> {
    users.delete(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}
