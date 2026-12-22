use serde::{Deserialize, Serialize};

use engine::{AppError, AppResult, UtcDateTime};

const MIN_NAME_CHARS: usize = 2;

engine::define_id!(pub UserId => engine::ObjectId);

/// Modelo `User`: `id` se expone y persiste como `_id` (`String` en JSON y `ObjectId` en MongoDB).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    #[serde(rename = "_id")]
    pub id: UserId,
    pub name: String,
    pub email: String,
    pub version: u32,
    pub created_at: UtcDateTime,
    pub updated_at: UtcDateTime,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_at: Option<UtcDateTime>,
}

impl User {
    /// Construye un usuario activo nuevo normalizando `name` y `email` con `version = 0`.
    ///
    /// # Errores
    /// Retorna `AppError::invalid` (`400`) si `name` tiene menos de 2 caracteres.
    pub fn new(name: String, email: String, now: UtcDateTime) -> AppResult<Self> {
        Ok(Self {
            id: UserId::generate(),
            name: Self::normalize_name(&name)?,
            email: Self::normalize_email(&email),
            version: 0,
            created_at: now,
            updated_at: now,
            deleted_at: None,
        })
    }

    /// Actualiza `name`, `email` y `updated_at` aplicando las mismas reglas de normalización.
    ///
    /// # Errores
    /// Retorna `AppError::invalid` (`400`) si `name` tiene menos de 2 caracteres.
    pub fn update_profile(
        &mut self,
        name: String,
        email: String,
        now: UtcDateTime,
    ) -> AppResult<()> {
        self.name = Self::normalize_name(&name)?;
        self.email = Self::normalize_email(&email);
        self.updated_at = now;
        Ok(())
    }

    fn normalize_name(raw: &str) -> AppResult<String> {
        let trimmed = raw.trim();
        if trimmed.chars().count() < MIN_NAME_CHARS {
            return Err(AppError::invalid(
                "name",
                format!("must have at least {MIN_NAME_CHARS} characters"),
            ));
        }
        Ok(trimmed.to_string())
    }

    fn normalize_email(raw: &str) -> String {
        raw.trim().to_ascii_lowercase()
    }
}
