use engine::db::{
    BsonExt, Collection, Document, IndexModel, IndexOptions, QueryResult, ReturnDocument,
    decode_entity, doc, encode_entity, escape_regex, paginate,
};
use engine::{AppResult, Mongo, UtcDateTime};

use crate::models::{User, UserId};

const COL: &str = "users";

/// Estructura auxiliar de criterios tipados para búsquedas cerradas dentro de [`UserStore`].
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

/// Almacén de `User`: obtiene la conexión del singleton `Mongo` sin DI y usa la API nativa
/// de `mongodb::Collection<Document>` encapsulando índices y consultas BSON.
#[derive(Clone)]
pub struct UserStore {
    col: Collection<Document>,
}

impl UserStore {
    /// Inicializa el almacén sobre la colección `users` con lectura en primario.
    ///
    /// # Retorno
    /// Devuelve una instancia de `UserStore`.
    ///
    /// # Errores
    /// Retorna error si la conexión `Mongo` no ha sido inicializada.
    pub fn new() -> AppResult<Self> {
        Ok(Self { col: Mongo::collection(COL)? })
    }

    /// Crea los índices único por `(email, deleted_at)` y de listado activo en `users`.
    ///
    /// # Retorno
    /// Devuelve `Ok(())` cuando los índices quedan asegurados.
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

    /// Inserta un nuevo documento `User` en la colección `users`.
    ///
    /// # Parámetros
    /// - `user`: entidad `User` a persistir.
    ///
    /// # Retorno
    /// Devuelve `Ok(())` tras completar la inserción.
    ///
    /// # Errores
    /// Retorna `AppError::already_exists` ante violación de índice único o `AppError::database` por fallo de serialización o MongoDB.
    #[tracing::instrument(skip_all)]
    pub async fn insert(&self, user: &User) -> AppResult<()> {
        self.col.insert_one(encode_entity(user)?).await?;
        Ok(())
    }

    /// Busca un usuario activo (`deleted_at` nulo) por su identificador.
    ///
    /// # Parámetros
    /// - `id`: identificador `UserId` del usuario.
    ///
    /// # Retorno
    /// Devuelve `Some(User)` si existe y sigue activo, o `None` en caso contrario.
    ///
    /// # Errores
    /// Retorna error si `id` no puede convertirse a BSON o falla la consulta/decodificación.
    #[tracing::instrument(skip_all)]
    pub async fn find_active(&self, id: &UserId) -> AppResult<Option<User>> {
        let doc = self.col.find_one(doc! { "_id": id.to_bson()?, "deleted_at": null }).await?;
        doc.map(decode_entity).transpose()
    }

    /// Verifica si existe un usuario activo con el correo indicado.
    ///
    /// # Parámetros
    /// - `email`: correo electrónico normalizado a comprobar.
    ///
    /// # Retorno
    /// Devuelve `true` si existe al menos un usuario activo con ese `email`; `false` en caso contrario.
    ///
    /// # Errores
    /// Retorna `AppError::database` si falla la consulta en MongoDB.
    #[tracing::instrument(skip_all)]
    pub async fn email_exists(&self, email: &str) -> AppResult<bool> {
        let count =
            self.col.count_documents(doc! { "email": email, "deleted_at": null }).limit(1).await?;
        Ok(count > 0)
    }

    /// Lista usuarios activos de forma paginada aplicando filtro opcional de texto.
    ///
    /// # Parámetros
    /// - `filter`: criterios tipados (`search` sobre `name` y `email`).
    /// - `skip`: número de documentos a omitir.
    /// - `limit`: cantidad máxima de registros por página.
    ///
    /// # Retorno
    /// Devuelve `QueryResult<User>` con los usuarios de la página y el total coincidente.
    ///
    /// # Errores
    /// Retorna `AppError::database` si falla la paginación o decodificación de documentos.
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
    /// # Parámetros
    /// - `user`: entidad `User` con los nuevos datos y la `version` esperada.
    ///
    /// # Retorno
    /// Devuelve `UpdateOutcome::Updated(User)` si actualizó, `UpdateOutcome::Conflict` si cambió la `version` o `UpdateOutcome::NotFound` si no existe o está eliminado.
    ///
    /// # Errores
    /// Retorna `AppError::already_exists` por índice único o `AppError::database` ante fallos de BSON o MongoDB.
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

        let updated = self
            .col
            .find_one_and_update(filter, changes)
            .return_document(ReturnDocument::After)
            .await?;

        if let Some(doc) = updated {
            return Ok(UpdateOutcome::Updated(decode_entity(doc)?));
        }

        match self.find_active(&user.id).await? {
            Some(_) => Ok(UpdateOutcome::Conflict),
            None => Ok(UpdateOutcome::NotFound),
        }
    }

    /// Marca un usuario activo como eliminado estableciendo `deleted_at`.
    ///
    /// # Parámetros
    /// - `id`: identificador `UserId` del usuario.
    /// - `now`: fecha y hora UTC del borrado lógico.
    ///
    /// # Retorno
    /// Devuelve `true` si coincidió con un usuario activo y se marcó; `false` en caso contrario.
    ///
    /// # Errores
    /// Retorna error si `id` no puede convertirse a BSON o falla la actualización en MongoDB.
    #[tracing::instrument(skip_all)]
    pub async fn soft_delete(&self, id: &UserId, now: UtcDateTime) -> AppResult<bool> {
        let filter = doc! { "_id": id.to_bson()?, "deleted_at": null };
        let update = doc! { "$set": { "deleted_at": now.to_bson() } };
        let res = self.col.update_one(filter, update).await?;
        Ok(res.matched_count > 0)
    }
}
