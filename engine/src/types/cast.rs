use std::{
    fmt,
    hash::{Hash, Hasher},
    marker::PhantomData,
    ops::Deref,
    str::FromStr,
};

#[cfg(feature = "mongo")]
pub use mongodb::bson::oid::ObjectId;
#[cfg(feature = "mongo")]
use mongodb::bson::{self, Bson};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
#[cfg(feature = "uuid")]
pub use uuid::Uuid;

use crate::error::AppError;

/// Contrato de puente entre la vista Rust/JSON (`String`) y su representación nativa en BD (`Db`).
pub trait DbRepr: Sized {
    /// Valida la cadena recibida en aplicación o JSON antes de construir `Cast<Db>`.
    #[inline]
    fn validate(app: &str) -> Result<(), String> {
        Self::to_db(app).map(|_| ())
    }
    /// Convierte la cadena al tipo nativo de almacenamiento `Db`.
    fn to_db(app: &str) -> Result<Self, String>;
    /// Convierte el valor nativo leído de la base de datos a su representación `String` canónica.
    fn from_db(db: Self) -> Result<String, String>;
}

/// Tipos de identificador capaces de generarse automáticamente desde `Cast::generate()` o `MiId::generate()`.
pub trait GenerateId: DbRepr {
    /// Genera un nuevo identificador válido en su representación `String`.
    fn generate() -> String;
}

/// Puente `Cast<i64>`: string numérico en JSON (seguro para JS > `2^53`) <-> `i64` nativo en BD.
impl DbRepr for i64 {
    #[inline]
    fn to_db(app: &str) -> Result<Self, String> {
        app.trim().parse::<i64>().map_err(|_| "expected a valid 64-bit integer string".to_string())
    }

    #[inline]
    fn from_db(db: Self) -> Result<String, String> {
        Ok(db.to_string())
    }
}

/// Puente `Cast<Uuid>` (requiere feature `uuid`): string con guiones en JSON <-> `UUID` nativo en BD.
#[cfg(feature = "uuid")]
impl DbRepr for Uuid {
    #[inline]
    fn to_db(app: &str) -> Result<Self, String> {
        Uuid::parse_str(app.trim()).map_err(|_| "expected a valid UUID string".to_string())
    }

    #[inline]
    fn from_db(db: Self) -> Result<String, String> {
        Ok(db.hyphenated().to_string())
    }
}

#[cfg(feature = "uuid")]
impl GenerateId for Uuid {
    #[inline]
    fn generate() -> String {
        Uuid::now_v7().hyphenated().to_string()
    }
}

/// Identificador flexible para colecciones MongoDB heredadas que mezclan `_id: ObjectId` y `_id: String`.
#[cfg(feature = "mongo")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlexibleId {
    ObjectId(ObjectId),
    String(String),
}

#[cfg(feature = "mongo")]
impl Serialize for FlexibleId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::ObjectId(oid) => oid.serialize(serializer),
            Self::String(s) => s.serialize(serializer),
        }
    }
}

#[cfg(feature = "mongo")]
impl<'de> Deserialize<'de> for FlexibleId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match Bson::deserialize(deserializer)? {
            Bson::ObjectId(oid) => Ok(Self::ObjectId(oid)),
            Bson::String(s) => Ok(match ObjectId::parse_str(s.trim()) {
                Ok(oid) => Self::ObjectId(oid),
                Err(_) => Self::String(s),
            }),
            other => Err(de::Error::custom(format!(
                "expected BSON ObjectId or String for FlexibleId, got {:?}",
                other.element_type()
            ))),
        }
    }
}

#[cfg(feature = "mongo")]
impl DbRepr for FlexibleId {
    #[inline]
    fn validate(app: &str) -> Result<(), String> {
        if app.trim().is_empty() {
            return Err("identifier cannot be empty".to_string());
        }
        Ok(())
    }

    #[inline]
    fn to_db(app: &str) -> Result<Self, String> {
        let trimmed = app.trim();
        if trimmed.is_empty() {
            return Err("identifier cannot be empty".to_string());
        }
        Ok(match ObjectId::parse_str(trimmed) {
            Ok(oid) => Self::ObjectId(oid),
            Err(_) => Self::String(trimmed.to_string()),
        })
    }

    #[inline]
    fn from_db(db: Self) -> Result<String, String> {
        Ok(match db {
            Self::ObjectId(oid) => oid.to_hex(),
            Self::String(s) => s,
        })
    }
}

/// Puente `Cast<ObjectId>` (requiere feature `mongo`): string hex de 24 caracteres <-> `BSON ObjectId`.
#[cfg(feature = "mongo")]
impl DbRepr for ObjectId {
    #[inline]
    fn to_db(app: &str) -> Result<Self, String> {
        ObjectId::parse_str(app.trim())
            .map_err(|_| "expected a valid 24-character hex identifier".to_string())
    }

    #[inline]
    fn from_db(db: Self) -> Result<String, String> {
        Ok(db.to_hex())
    }
}

#[cfg(feature = "mongo")]
impl GenerateId for ObjectId {
    #[inline]
    fn generate() -> String {
        ObjectId::new().to_hex()
    }
}

/// Traductor declarativo de formato mediante `serde::is_human_readable()`.
///
/// En memoria y JSON opera como `String`; en formatos binarios como `mongodb::Collection<T>`
/// serializa y deserializa usando el tipo nativo `Db`.
pub struct Cast<Db> {
    value: String,
    _db: PhantomData<fn() -> Db>,
}

impl<Db: GenerateId> Cast<Db> {
    /// Genera un identificador nuevo usando la estrategia por defecto de `Db`.
    #[inline]
    pub fn generate() -> Self {
        Self { value: Db::generate(), _db: PhantomData }
    }
}

impl<Db: GenerateId> Default for Cast<Db> {
    fn default() -> Self {
        Self::generate()
    }
}

#[cfg(feature = "mongo")]
impl Cast<ObjectId> {
    /// Envuelve un `ObjectId` nativo conservando su representación hexadecimal.
    #[inline]
    pub fn from_oid(oid: ObjectId) -> Self {
        Self { value: oid.to_hex(), _db: PhantomData }
    }
}

#[cfg(feature = "uuid")]
impl Cast<Uuid> {
    /// Genera un `UUID v7` ordenable por tiempo.
    #[inline]
    pub fn new_v7() -> Self {
        Self::generate()
    }

    /// Genera un `UUID v4` aleatorio.
    #[inline]
    pub fn new_v4() -> Self {
        Self { value: Uuid::new_v4().hyphenated().to_string(), _db: PhantomData }
    }

    /// Envuelve un `Uuid` nativo en formato con guiones.
    #[inline]
    pub fn from_uuid(id: Uuid) -> Self {
        Self { value: id.hyphenated().to_string(), _db: PhantomData }
    }
}

impl<Db: DbRepr> Cast<Db> {
    /// Valida y envuelve una cadena según las reglas de `Db`.
    ///
    /// # Errores
    /// Retorna `AppError::invalid` (`400`) si la cadena no cumple el formato esperado por `Db`.
    pub fn parse(value: impl Into<String>) -> Result<Self, AppError> {
        let value = value.into();
        Db::validate(&value).map_err(|reason| AppError::invalid("id", reason))?;
        Ok(Self { value, _db: PhantomData })
    }

    /// Reconstruye `Cast<Db>` directamente desde el valor nativo leído del driver de BD.
    ///
    /// # Errores
    /// Retorna `AppError::database` si el valor almacenado no puede convertirse a `String`.
    pub fn from_db(db_value: Db) -> Result<Self, AppError> {
        let value = Db::from_db(db_value).map_err(AppError::database)?;
        Ok(Self { value, _db: PhantomData })
    }

    /// Devuelve la representación textual subyacente.
    #[inline]
    pub fn as_str(&self) -> &str {
        &self.value
    }

    /// Consume el wrapper y devuelve la cadena subyacente.
    #[inline]
    pub fn into_inner(self) -> String {
        self.value
    }

    /// Devuelve el valor convertido al tipo nativo de la BD (`ObjectId`, `FlexibleId`, `Uuid`, `i64`).
    ///
    /// # Errores
    /// Retorna `AppError::invalid` (`400`) si la cadena almacenada deja de ser válida para `Db`.
    pub fn to_db(&self) -> Result<Db, AppError> {
        Db::to_db(&self.value).map_err(|reason| AppError::invalid("id", reason))
    }

    #[cfg(feature = "mongo")]
    pub(crate) fn to_bson(&self) -> Result<Bson, AppError>
    where
        Db: Serialize,
    {
        let db_val = self.to_db()?;
        bson::serialize_to_bson(&db_val)
            .map_err(|e| AppError::database(format!("failed to encode value to BSON: {e}")))
    }
}

impl<Db> Deref for Cast<Db> {
    type Target = str;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.value
    }
}

impl<Db> AsRef<str> for Cast<Db> {
    #[inline]
    fn as_ref(&self) -> &str {
        &self.value
    }
}

impl<Db> Clone for Cast<Db> {
    fn clone(&self) -> Self {
        Self { value: self.value.clone(), _db: PhantomData }
    }
}

impl<Db> PartialEq for Cast<Db> {
    fn eq(&self, other: &Self) -> bool {
        self.value == other.value
    }
}

impl<Db> Eq for Cast<Db> {}

impl<Db> PartialOrd for Cast<Db> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl<Db> Ord for Cast<Db> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.value.cmp(&other.value)
    }
}

impl<Db> Hash for Cast<Db> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.value.hash(state);
    }
}

impl<Db> fmt::Debug for Cast<Db> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Cast({:?})", self.value)
    }
}

impl<Db> fmt::Display for Cast<Db> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.value)
    }
}

impl<Db: DbRepr> FromStr for Cast<Db> {
    type Err = AppError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s.trim())
    }
}

impl<Db> PartialEq<&str> for Cast<Db> {
    fn eq(&self, other: &&str) -> bool {
        self.value == *other
    }
}

impl<Db: DbRepr + Serialize> Serialize for Cast<Db> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !serializer.is_human_readable() {
            let db_val = Db::to_db(&self.value).map_err(serde::ser::Error::custom)?;
            db_val.serialize(serializer)
        } else {
            serializer.serialize_str(&self.value)
        }
    }
}

impl<'de, Db: DbRepr + Deserialize<'de>> Deserialize<'de> for Cast<Db> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if !deserializer.is_human_readable() {
            let db_val = Db::deserialize(deserializer)?;
            let value = Db::from_db(db_val).map_err(de::Error::custom)?;
            Ok(Self { value, _db: PhantomData })
        } else {
            let value = String::deserialize(deserializer)?;
            Db::validate(&value).map_err(de::Error::custom)?;
            Ok(Self { value, _db: PhantomData })
        }
    }
}

/// Declara un newtype nominal sobre `Cast<Db>` para evitar mezclar IDs de distintos dominios.
///
/// Ejemplos:
/// - `engine::define_id!(pub UserId => engine::ObjectId);` (incluye `generate()` y `Default`)
/// - `engine::define_id!(pub StationId => engine::FlexibleId, manual);` (sin `generate()`)
#[macro_export]
macro_rules! define_id {
    ($vis:vis $name:ident => $db:ty) => {
        $crate::define_id!($vis $name => $db, manual);

        impl $name {
            #[inline]
            pub fn generate() -> Self {
                Self($crate::Cast::<$db>::generate())
            }
        }

        impl Default for $name {
            #[inline]
            fn default() -> Self {
                Self::generate()
            }
        }
    };
    ($vis:vis $name:ident => $db:ty, manual) => {
        #[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
        $vis struct $name($crate::Cast<$db>);

        impl $name {
            #[inline]
            pub fn parse(value: impl Into<String>) -> Result<Self, $crate::AppError> {
                $crate::Cast::parse(value).map(Self)
            }

            #[inline]
            pub fn from_db(db_value: $db) -> Result<Self, $crate::AppError> {
                $crate::Cast::from_db(db_value).map(Self)
            }

            #[inline]
            pub fn into_inner(self) -> String {
                self.0.into_inner()
            }
        }

        impl std::ops::Deref for $name {
            type Target = $crate::Cast<$db>;

            #[inline]
            fn deref(&self) -> &Self::Target {
                &self.0
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                std::fmt::Display::fmt(&self.0, f)
            }
        }

        impl std::str::FromStr for $name {
            type Err = $crate::AppError;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                s.parse::<$crate::Cast<$db>>().map(Self)
            }
        }

        impl PartialEq<&str> for $name {
            fn eq(&self, other: &&str) -> bool {
                self.0 == *other
            }
        }

        impl $crate::__serde::Serialize for $name {
            #[inline]
            fn serialize<S: $crate::__serde::Serializer>(
                &self,
                serializer: S,
            ) -> Result<S::Ok, S::Error> {
                self.0.serialize(serializer)
            }
        }

        impl<'de> $crate::__serde::Deserialize<'de> for $name {
            #[inline]
            fn deserialize<D: $crate::__serde::Deserializer<'de>>(
                deserializer: D,
            ) -> Result<Self, D::Error> {
                $crate::Cast::deserialize(deserializer).map(Self)
            }
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    define_id!(LegacySeqId => i64, manual);

    #[test]
    fn i64_cast_and_define_id_work_without_optional_features() {
        let bridged = Cast::<i64>::from_db(9_007_199_254_740_993_i64).expect("from_db i64");
        assert_eq!(serde_json::to_string(&bridged).expect("json i64"), "\"9007199254740993\"");
        assert_eq!(bridged.to_db().expect("to_db i64"), 9_007_199_254_740_993_i64);
        assert!(serde_json::from_str::<Cast<i64>>("\"abc\"").is_err());

        let typed: LegacySeqId = "42".parse().expect("parse newtype");
        assert_eq!(typed, "42");
        assert_eq!(typed.to_db().expect("to_db"), 42_i64);
        assert_eq!(serde_json::to_string(&typed).expect("json"), "\"42\"");
        assert_eq!(LegacySeqId::parse("42").expect("parse").into_inner(), "42");
        assert_eq!(LegacySeqId::from_db(42).expect("from_db"), "42");
    }

    #[cfg(feature = "mongo")]
    #[test]
    fn string_to_objectid_bridges_json_and_bson_when_mongo_enabled() {
        define_id!(SampleId => ObjectId);
        define_id!(StationId => FlexibleId, manual);

        let oid = ObjectId::parse_str("65f0a1b2c3d4e5f60718293a").expect("oid");
        let id = SampleId::from_db(oid).expect("from_db oid");
        assert_eq!(id.as_str(), "65f0a1b2c3d4e5f60718293a");
        assert_eq!(serde_json::to_string(&id).expect("json"), "\"65f0a1b2c3d4e5f60718293a\"");
        assert_eq!(id.to_bson().expect("bson"), Bson::ObjectId(oid));
        assert!(!SampleId::generate().is_empty());
        assert_eq!(SampleId::parse(oid.to_hex()).expect("parse").into_inner(), oid.to_hex());

        assert!(serde_json::from_str::<Cast<ObjectId>>("\"not-an-id\"").is_err());
        assert!(
            serde_json::from_str::<Cast<ObjectId>>(r#"{"$oid":"65f0a1b2c3d4e5f60718293a"}"#)
                .is_err()
        );

        let flex_oid: StationId =
            serde_json::from_str("\"65f0a1b2c3d4e5f60718293a\"").expect("flex oid");
        assert_eq!(flex_oid.to_bson().expect("bson"), Bson::ObjectId(oid));

        let flex_str: StationId = serde_json::from_str("\"MX-WH-01\"").expect("flex str");
        assert_eq!(flex_str.to_bson().expect("bson"), Bson::String("MX-WH-01".into()));
        assert_eq!(StationId::parse("MX-WH-01").expect("parse").into_inner(), "MX-WH-01");
        assert_eq!(
            StationId::from_db(FlexibleId::ObjectId(oid)).expect("from_db"),
            oid.to_hex().as_str()
        );
    }

    #[cfg(feature = "uuid")]
    #[test]
    fn uuid_v7_and_v4_casts_bridge_string_and_native_uuid() {
        let id = Cast::<Uuid>::new_v7();
        assert_eq!(id.len(), 36);

        let native: Uuid = id.to_db().expect("native uuid");
        assert_eq!(native.get_version_num(), 7);

        let restored = Cast::<Uuid>::from_db(native).expect("from_db");
        assert_eq!(restored, id);

        let json = serde_json::to_string(&id).expect("json");
        let from_json: Cast<Uuid> = serde_json::from_str(&json).expect("decode");
        assert_eq!(from_json, id);

        assert!(serde_json::from_str::<Cast<Uuid>>("\"not-a-uuid\"").is_err());
    }
}
