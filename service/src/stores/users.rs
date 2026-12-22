use engine::db::{
    BsonExt, Collection, IndexModel, IndexOptions, QueryResult, ReturnDocument, doc, escape_regex,
    paginate,
};
use engine::{AppResult, MongoDb, UtcDateTime};

use crate::models::{User, UserId};

const COL: &str = "users";

/// Criterios tipados para búsquedas cerradas dentro de [`UserStore`].
#[derive(Debug, Clone, Default)]
pub struct UserFilter {
    pub search: Option<String>,
}

/// Resultado tipado de actualización con control de concurrencia optimista.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateOutcome<T> {
    Updated(T),
    Conflict,
    NotFound,
}

/// Almacén de `User` sobre `Collection<User>` nativo con lectura en primario.
#[derive(Clone)]
pub struct UserStore {
    col: Collection<User>,
}

impl UserStore {
    /// Inicializa el almacén sobre la colección `users`.
    pub fn new(db: &MongoDb) -> Self {
        Self { col: db.collection(COL) }
    }

    /// Asegura los índices único por `(email, deleted_at)` y de listado activo en `users`.
    ///
    /// # Errores
    /// Retorna `AppError::database` si falla la creación de índices en MongoDB.
    #[tracing::instrument(skip_all)]
    pub async fn init_indexes(&self) -> AppResult<()> {
        let indexes = vec![
            IndexModel::builder()
                .keys(doc! { "email": 1, "deleted_at": 1 })
                .options(
                    IndexOptions::builder()
                        .unique(true)
                        .name("users_email_active_unique_idx".to_string())
                        .build(),
                )
                .build(),
            IndexModel::builder()
                .keys(doc! { "deleted_at": 1, "created_at": -1, "_id": -1 })
                .options(IndexOptions::builder().name("users_active_list_idx".to_string()).build())
                .build(),
        ];
        self.col.create_indexes(indexes).await?;
        Ok(())
    }

    /// Inserta un nuevo documento `User`.
    ///
    /// # Errores
    /// Retorna `AppError::already_exists` ante colisión de índice único o `AppError::database`.
    #[tracing::instrument(skip_all)]
    pub async fn insert(&self, user: &User) -> AppResult<()> {
        self.col.insert_one(user).await?;
        Ok(())
    }

    /// Busca un usuario activo (`deleted_at` nulo) por su identificador.
    #[tracing::instrument(skip_all)]
    pub async fn find_active(&self, id: &UserId) -> AppResult<Option<User>> {
        Ok(self.col.find_one(doc! { "_id": id.to_bson()?, "deleted_at": null }).await?)
    }

    /// Verifica si existe un usuario activo con el correo indicado.
    #[tracing::instrument(skip_all)]
    pub async fn email_exists(&self, email: &str) -> AppResult<bool> {
        let count =
            self.col.count_documents(doc! { "email": email, "deleted_at": null }).limit(1).await?;
        Ok(count > 0)
    }

    /// Lista usuarios activos paginados aplicando búsqueda textual opcional sobre `name` y `email`.
    #[tracing::instrument(skip_all)]
    pub async fn list_active(
        &self,
        filter: &UserFilter,
        skip: u64,
        limit: u32,
    ) -> AppResult<QueryResult<User>> {
        let mut query = doc! { "deleted_at": null };
        if let Some(term) = filter.search.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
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

    /// Actualiza `name`, `email` y `updated_at` con control de concurrencia optimista sobre `version`.
    ///
    /// # Retorno
    /// `Updated(User)` si coincidió la `version`, `Conflict` si cambió o `NotFound` si no existe.
    #[tracing::instrument(skip_all)]
    pub async fn update_versioned(&self, user: &User) -> AppResult<UpdateOutcome<User>> {
        let filter = doc! {
            "_id": user.id.to_bson()?,
            "version": user.version,
            "deleted_at": null,
        };
        let changes = doc! {
            "$set": {
                "name": &user.name,
                "email": &user.email,
                "updated_at": user.updated_at.to_bson(),
            },
            "$inc": { "version": 1 },
        };

        if let Some(updated) = self
            .col
            .find_one_and_update(filter, changes)
            .return_document(ReturnDocument::After)
            .await?
        {
            return Ok(UpdateOutcome::Updated(updated));
        }

        match self.find_active(&user.id).await? {
            Some(_) => Ok(UpdateOutcome::Conflict),
            None => Ok(UpdateOutcome::NotFound),
        }
    }

    /// Marca un usuario activo como eliminado estableciendo `deleted_at`.
    #[tracing::instrument(skip_all)]
    pub async fn soft_delete(&self, id: &UserId, now: UtcDateTime) -> AppResult<bool> {
        let filter = doc! { "_id": id.to_bson()?, "deleted_at": null };
        let update = doc! { "$set": { "deleted_at": now.to_bson() } };
        let res = self.col.update_one(filter, update).await?;
        Ok(res.matched_count > 0)
    }
}
