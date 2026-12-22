use engine::{AppError, AppResult, QueryResult, StatusCode, UtcDateTime};

use crate::models::{User, UserId};
use crate::stores::{UpdateOutcome, UserFilter, UserStore};

#[derive(Clone)]
pub struct UserService {
    store: UserStore,
}

impl UserService {
    /// Inicializa el servicio de usuarios.
    ///
    /// # Parámetros
    /// - `store`: almacén `UserStore` inyectado.
    ///
    /// # Retorno
    /// Devuelve una instancia de `UserService`.
    pub fn new(store: UserStore) -> Self {
        Self { store }
    }

    /// Obtiene un usuario activo por su identificador.
    ///
    /// # Parámetros
    /// - `id`: identificador `UserId` del usuario.
    ///
    /// # Retorno
    /// Devuelve la entidad `User` activa encontrada.
    ///
    /// # Errores
    /// Retorna `AppError::not_found` si no existe un usuario activo con ese `id`, o propaga fallos del almacén.
    #[tracing::instrument(skip_all, fields(%id))]
    pub async fn find_active(&self, id: &UserId) -> AppResult<User> {
        self.store.find_active(id).await?.ok_or_else(|| AppError::not_found("User", id.as_str()))
    }

    /// Crea un usuario nuevo validando sus invariantes y que el correo no esté ocupado.
    ///
    /// # Parámetros
    /// - `name`: nombre del usuario.
    /// - `email`: correo electrónico a normalizar y verificar.
    ///
    /// # Retorno
    /// Devuelve la entidad `User` creada y persistida.
    ///
    /// # Errores
    /// Retorna `AppError::invalid` si los datos incumplen las reglas del modelo o `AppError::already_exists` si el `email` ya está en uso.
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

    /// Lista usuarios activos de forma paginada con búsqueda textual opcional.
    ///
    /// # Parámetros
    /// - `search`: término opcional para filtrar por nombre o correo.
    /// - `skip`: cantidad de registros a omitir.
    /// - `limit`: tamaño máximo de la página.
    ///
    /// # Retorno
    /// Devuelve `QueryResult<User>` con los elementos y el total coincidente.
    ///
    /// # Errores
    /// Propaga errores de consulta del almacén.
    #[tracing::instrument(skip_all)]
    pub async fn list(
        &self,
        search: Option<String>,
        skip: u64,
        limit: u32,
    ) -> AppResult<QueryResult<User>> {
        self.store.list_active(&UserFilter { search }, skip, limit).await
    }

    /// Actualiza nombre y correo de un usuario activo validando versión optimista y unicidad.
    ///
    /// # Parámetros
    /// - `id`: identificador `UserId` del usuario.
    /// - `name`: nuevo nombre del usuario.
    /// - `email`: nuevo correo electrónico.
    /// - `version`: versión actual esperada para el control optimista.
    ///
    /// # Retorno
    /// Devuelve la entidad `User` actualizada.
    ///
    /// # Errores
    /// Retorna `AppError::not_found` si no existe, `AppError::invalid` si el perfil es inválido, `AppError::already_exists` si el nuevo `email` está ocupado o `AppError::censored` (`409 CONFLICT`) si la `version` no coincide.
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

    /// Realiza el borrado lógico de un usuario activo.
    ///
    /// # Parámetros
    /// - `id`: identificador `UserId` del usuario.
    ///
    /// # Retorno
    /// Devuelve `Ok(())` si el usuario fue marcado como eliminado.
    ///
    /// # Errores
    /// Retorna `AppError::not_found` si el usuario no existe o ya estaba eliminado, o propaga fallos del almacén.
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
