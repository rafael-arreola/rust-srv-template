use engine::{AppError, AppResult, QueryResult, StatusCode, UtcDateTime};

use crate::models::{User, UserId};
use crate::stores::{UpdateOutcome, UserFilter, UserStore};

#[derive(Clone)]
pub struct UserService {
    store: UserStore,
}

impl UserService {
    pub fn new(store: UserStore) -> Self {
        Self { store }
    }

    #[tracing::instrument(skip_all, fields(%id))]
    pub async fn find_active(&self, id: &UserId) -> AppResult<User> {
        self.store.find_active(id).await?.ok_or_else(|| AppError::not_found("User", id.as_str()))
    }

    #[tracing::instrument(skip_all)]
    pub async fn create(&self, name: String, email: String) -> AppResult<User> {
        let user = User::new(name, email, UtcDateTime::now())?;

        if self.store.email_exists(&user.email).await? {
            return Err(AppError::already_exists("User", "email already in use"));
        }

        self.store.insert(&user).await?;
        tracing::info!(user_id = %user.id, "User created successfully");
        Ok(user)
    }

    #[tracing::instrument(skip_all)]
    pub async fn list(
        &self,
        search: Option<String>,
        skip: u64,
        limit: u32,
    ) -> AppResult<QueryResult<User>> {
        self.store.list_active(&UserFilter { search }, skip, limit).await
    }

    #[tracing::instrument(skip_all, fields(%id))]
    pub async fn update(
        &self,
        id: &UserId,
        name: String,
        email: String,
        version: u32,
    ) -> AppResult<User> {
        let mut user = self
            .store
            .find_active(id)
            .await?
            .ok_or_else(|| AppError::not_found("User", id.as_str()))?;

        if user.version != version {
            return Err(concurrent_modification(id, version));
        }

        let previous_email = user.email.clone();
        user.update_profile(name, email, UtcDateTime::now())?;

        if user.email != previous_email && self.store.email_exists(&user.email).await? {
            return Err(AppError::already_exists("User", "email already in use"));
        }

        match self.store.update_versioned(&user).await? {
            UpdateOutcome::Updated(updated) => {
                tracing::info!(user_id = %id, "User updated");
                Ok(updated)
            }
            UpdateOutcome::NotFound => Err(AppError::not_found("User", id.as_str())),
            UpdateOutcome::Conflict => Err(concurrent_modification(id, version)),
        }
    }

    #[tracing::instrument(skip_all, fields(%id))]
    pub async fn delete(&self, id: &UserId) -> AppResult<()> {
        if !self.store.soft_delete(id, UtcDateTime::now()).await? {
            return Err(AppError::not_found("User", id.as_str()));
        }
        tracing::info!(user_id = %id, "User soft-deleted");
        Ok(())
    }
}

fn concurrent_modification(id: &UserId, version: u32) -> AppError {
    AppError::censored(
        StatusCode::CONFLICT,
        "CONCURRENT_MODIFICATION",
        "The user was modified by another request. Reload it and retry.",
        format!("optimistic lock failed for user {id} at version {version}"),
    )
}
