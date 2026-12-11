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
pub struct CreateUserRequest {
    #[validate(length(min = 2, max = 100, message = "Name must be between 2 and 100 characters"))]
    pub name: String,

    #[validate(email(message = "Invalid email format"))]
    pub email: String,
}

#[derive(Debug, Deserialize, Validate)]
pub struct UpdateUserRequest {
    #[validate(length(min = 2, max = 100, message = "Name must be between 2 and 100 characters"))]
    pub name: String,

    #[validate(email(message = "Invalid email format"))]
    pub email: String,

    pub version: u32,
}

// ── CONTROLADOR HTTP (Solo invoca UserService inyectado vía State) ────────

pub fn routes() -> Router<AppContext> {
    Router::new()
        .route("/", post(create_user).get(list_users))
        .route("/{id}", get(get_user).put(update_user).delete(delete_user))
}

#[tracing::instrument(skip_all)]
async fn create_user(
    State(users): State<UserService>,
    ValidatedBody(req): ValidatedBody<CreateUserRequest>,
) -> AppResult<ApiResponse<User>> {
    Ok(ApiResponse::created(users.create(req.name, req.email).await?))
}

#[tracing::instrument(skip_all)]
async fn get_user(
    State(users): State<UserService>,
    PathParam(id): PathParam<UserId>,
) -> AppResult<ApiResponse<User>> {
    Ok(ApiResponse::ok(users.find_active(&id).await?))
}

#[tracing::instrument(skip_all)]
async fn list_users(
    State(users): State<UserService>,
    ValidatedQuery(query): ValidatedQuery<PaginationQuery>,
) -> AppResult<ApiResponse<QueryResult<User>>> {
    Ok(ApiResponse::ok(users.list(None, query.skip(), query.limit()).await?))
}

#[tracing::instrument(skip_all)]
async fn update_user(
    State(users): State<UserService>,
    PathParam(id): PathParam<UserId>,
    ValidatedBody(req): ValidatedBody<UpdateUserRequest>,
) -> AppResult<ApiResponse<User>> {
    Ok(ApiResponse::ok(users.update(&id, req.name, req.email, req.version).await?))
}

#[tracing::instrument(skip_all)]
async fn delete_user(
    State(users): State<UserService>,
    PathParam(id): PathParam<UserId>,
) -> AppResult<StatusCode> {
    users.delete(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}
