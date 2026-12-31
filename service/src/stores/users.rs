use engine::db::{
    Collection, QueryResult, ReturnDocument, doc, escape_regex, is_duplicate_key, named_index,
    paginate,
};
use engine::{AppError, AppResult, MongoDb, UtcDateTime};

use crate::models::{User, UserId};

const COL: &str = "users";

#[derive(Clone)]
pub struct UserStore {
    col: Collection<User>,
}

impl UserStore {
    pub fn new(db: &MongoDb) -> Self {
        Self { col: db.collection(COL) }
    }

    pub async fn init_indexes(&self) -> AppResult<()> {
        let indexes = vec![
            named_index(
                "users_email_active_unique_idx",
                doc! { "email": 1, "deleted_at": 1 },
                true,
            ),
            named_index(
                "users_active_list_idx",
                doc! { "deleted_at": 1, "created_at": -1, "_id": -1 },
                false,
            ),
        ];
        self.col.create_indexes(indexes).await?;
        Ok(())
    }

    pub async fn insert(&self, user: &User) -> AppResult<()> {
        self.col.insert_one(user).await.map_err(|err| {
            if is_duplicate_key(&err) {
                AppError::already_exists("User", "email already in use")
            } else {
                err.into()
            }
        })?;
        Ok(())
    }

    pub async fn find_active(&self, id: UserId) -> AppResult<Option<User>> {
        Ok(self.col.find_one(doc! { "_id": id, "deleted_at": null }).await?)
    }

    pub async fn list_active(
        &self,
        search: Option<&str>,
        skip: u64,
        limit: u32,
    ) -> AppResult<QueryResult<User>> {
        let mut query = doc! { "deleted_at": null };
        if let Some(term) = search.map(str::trim).filter(|s| !s.is_empty()) {
            let escaped = escape_regex(term);
            query.insert(
                "$or",
                vec![
                    doc! { "name": { "$regex": &escaped, "$options": "i" } },
                    doc! { "email": { "$regex": &escaped, "$options": "i" } },
                ],
            );
        }

        paginate(&self.col, query, doc! { "created_at": -1, "_id": -1 }, skip, limit).await
    }

    pub async fn update(&self, user: &User) -> AppResult<Option<User>> {
        let filter = doc! { "_id": user.id, "deleted_at": null };
        let changes = doc! {
            "$set": {
                "name": &user.name,
                "email": &user.email,
                "updated_at": user.updated_at,
            },
        };

        self.col
            .find_one_and_update(filter, changes)
            .return_document(ReturnDocument::After)
            .await
            .map_err(|err| {
                if is_duplicate_key(&err) {
                    AppError::already_exists("User", "email already in use")
                } else {
                    err.into()
                }
            })
    }

    pub async fn soft_delete(&self, id: UserId, now: UtcDateTime) -> AppResult<bool> {
        let filter = doc! { "_id": id, "deleted_at": null };
        let update = doc! { "$set": { "deleted_at": now } };
        let res = self.col.update_one(filter, update).await?;
        Ok(res.matched_count > 0)
    }
}
