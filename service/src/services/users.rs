use engine::{AppError, AppResult, QueryResult, UtcDateTime};

use crate::models::{User, UserId};
use crate::stores::UserStore;

#[derive(Clone)]
pub struct UserService {
    store: UserStore,
}

impl UserService {
    pub fn new(store: UserStore) -> Self {
        Self { store }
    }

    #[tracing::instrument(skip_all, fields(%id))]
    pub async fn find_active(&self, id: UserId) -> AppResult<User> {
        self.store.find_active(id).await?.ok_or_else(|| AppError::not_found("User", id))
    }

    #[tracing::instrument(skip_all)]
    pub async fn create(&self, name: String, email: String) -> AppResult<User> {
        let user = User::new(name, email, UtcDateTime::now())?;
        self.store.insert(&user).await?;
        tracing::info!(user_id = %user.id, "User created successfully");
        Ok(user)
    }

    #[tracing::instrument(skip_all)]
    pub async fn list(
        &self,
        search: Option<&str>,
        skip: u64,
        limit: u32,
    ) -> AppResult<QueryResult<User>> {
        self.store.list_active(search, skip, limit).await
    }

    #[tracing::instrument(skip_all, fields(%id))]
    pub async fn update(&self, id: UserId, name: String, email: String) -> AppResult<User> {
        let mut user =
            self.store.find_active(id).await?.ok_or_else(|| AppError::not_found("User", id))?;

        user.update_profile(name, email, UtcDateTime::now())?;

        let updated =
            self.store.update(&user).await?.ok_or_else(|| AppError::not_found("User", id))?;

        tracing::info!(user_id = %id, "User updated");
        Ok(updated)
    }

    #[tracing::instrument(skip_all, fields(%id))]
    pub async fn delete(&self, id: UserId) -> AppResult<()> {
        if !self.store.soft_delete(id, UtcDateTime::now()).await? {
            return Err(AppError::not_found("User", id));
        }
        tracing::info!(user_id = %id, "User soft-deleted");
        Ok(())
    }
}
