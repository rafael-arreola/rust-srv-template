use engine::web::{
    ApiResponse, PaginationQuery, PathParam, Router, State, StatusCode, ValidatedBody,
    ValidatedQuery, get, post,
};
use engine::{AppResult, QueryResult};
use serde::Deserialize;
use validator::Validate;

use crate::app::AppContext;
use crate::models::{User, UserId};
use crate::services::UserService;

#[derive(Debug, Deserialize, Validate)]
struct ListUsersQuery {
    #[validate(length(max = 100, message = "Search term must be at most 100 characters"))]
    search: Option<String>,
}

#[derive(Debug, Deserialize, Validate)]
struct UserPayload {
    #[validate(length(min = 2, max = 100, message = "Name must be between 2 and 100 characters"))]
    name: String,

    #[validate(email(message = "Invalid email format"))]
    email: String,
}

pub fn routes() -> Router<AppContext> {
    Router::new()
        .route("/", post(create_user).get(list_users))
        .route("/{id}", get(get_user).put(update_user).delete(delete_user))
}

async fn create_user(
    State(users): State<UserService>,
    ValidatedBody(req): ValidatedBody<UserPayload>,
) -> AppResult<ApiResponse<User>> {
    Ok(ApiResponse::created(users.create(req.name, req.email).await?))
}

async fn get_user(
    State(users): State<UserService>,
    PathParam(id): PathParam<UserId>,
) -> AppResult<ApiResponse<User>> {
    Ok(ApiResponse::ok(users.find_active(id).await?))
}

async fn list_users(
    State(users): State<UserService>,
    ValidatedQuery(pagination): ValidatedQuery<PaginationQuery>,
    ValidatedQuery(filter): ValidatedQuery<ListUsersQuery>,
) -> AppResult<ApiResponse<QueryResult<User>>> {
    Ok(ApiResponse::ok(
        users.list(filter.search.as_deref(), pagination.skip(), pagination.limit()).await?,
    ))
}

async fn update_user(
    State(users): State<UserService>,
    PathParam(id): PathParam<UserId>,
    ValidatedBody(req): ValidatedBody<UserPayload>,
) -> AppResult<ApiResponse<User>> {
    Ok(ApiResponse::ok(users.update(id, req.name, req.email).await?))
}

async fn delete_user(
    State(users): State<UserService>,
    PathParam(id): PathParam<UserId>,
) -> AppResult<StatusCode> {
    users.delete(id).await?;
    Ok(StatusCode::NO_CONTENT)
}
