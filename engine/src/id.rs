use mongodb::bson::oid::ObjectId;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use crate::error::{AppError, AppResult};

/// Parsea una cadena hexadecimal de 24 caracteres a `ObjectId`.
#[doc(hidden)]
pub fn parse_object_id(raw: &str) -> AppResult<ObjectId> {
    ObjectId::parse_str(raw.trim())
        .map_err(|_| AppError::invalid("id", "expected a valid 24-character hex identifier"))
}

/// Serializa un `ObjectId` como cadena hexadecimal en formatos legibles y nativo en BSON.
#[doc(hidden)]
pub fn serialize_object_id<S: Serializer>(
    oid: &ObjectId,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    if serializer.is_human_readable() {
        serializer.serialize_str(&oid.to_hex())
    } else {
        oid.serialize(serializer)
    }
}

/// Deserializa un `ObjectId` desde cadena hexadecimal en formatos legibles y nativo en BSON.
#[doc(hidden)]
pub fn deserialize_object_id<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<ObjectId, D::Error> {
    if deserializer.is_human_readable() {
        let raw = String::deserialize(deserializer)?;
        ObjectId::parse_str(raw.trim())
            .map_err(|_| de::Error::custom("expected a valid 24-character hex identifier"))
    } else {
        ObjectId::deserialize(deserializer)
    }
}

/// Declara un newtype nominal `Copy` (12 bytes) sobre `ObjectId` para evitar mezclar IDs entre dominios.
///
/// Serializa como cadena hexadecimal de 24 caracteres en JSON (`is_human_readable()`) y como
/// `BSON ObjectId` nativo en MongoDB, implementando `From<MiId> for Bson` y `From<&MiId> for Bson`.
///
/// Ejemplo: `engine::define_id!(pub UserId);`
#[cfg(feature = "mongo")]
#[macro_export]
macro_rules! define_id {
    ($(#[$meta:meta])* $vis:vis $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        $vis struct $name($crate::__private::ObjectId);

        impl $name {
            /// Genera un nuevo identificador único respaldado por `ObjectId`.
            #[inline]
            pub fn generate() -> Self {
                Self($crate::__private::ObjectId::new())
            }

            /// Valida y parsea una cadena hexadecimal de 24 caracteres.
            #[inline]
            pub fn parse(value: &str) -> $crate::AppResult<Self> {
                $crate::__private::parse_object_id(value).map(Self)
            }

            /// Envuelve un `ObjectId` nativo sin asignaciones en memoria.
            #[inline]
            pub const fn from_object_id(oid: $crate::__private::ObjectId) -> Self {
                Self(oid)
            }

            /// Extrae el `ObjectId` nativo subyacente.
            #[inline]
            pub const fn into_object_id(self) -> $crate::__private::ObjectId {
                self.0
            }

            /// Devuelve la representación hexadecimal canónica de 24 caracteres.
            #[inline]
            pub fn to_hex(self) -> String {
                self.0.to_hex()
            }
        }

        impl Default for $name {
            #[inline]
            fn default() -> Self {
                Self::generate()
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
                Self::parse(s)
            }
        }

        impl From<$crate::__private::ObjectId> for $name {
            #[inline]
            fn from(oid: $crate::__private::ObjectId) -> Self {
                Self::from_object_id(oid)
            }
        }

        impl From<$name> for $crate::__private::ObjectId {
            #[inline]
            fn from(id: $name) -> Self {
                id.into_object_id()
            }
        }

        impl From<$name> for String {
            #[inline]
            fn from(id: $name) -> Self {
                id.to_hex()
            }
        }

        impl From<$name> for $crate::__private::Bson {
            #[inline]
            fn from(id: $name) -> Self {
                $crate::__private::Bson::ObjectId(id.0)
            }
        }

        impl $crate::__private::serde::Serialize for $name {
            #[inline]
            fn serialize<S: $crate::__private::serde::Serializer>(
                &self,
                serializer: S,
            ) -> Result<S::Ok, S::Error> {
                $crate::__private::serialize_object_id(&self.0, serializer)
            }
        }

        impl<'de> $crate::__private::serde::Deserialize<'de> for $name {
            #[inline]
            fn deserialize<D: $crate::__private::serde::Deserializer<'de>>(
                deserializer: D,
            ) -> Result<Self, D::Error> {
                $crate::__private::deserialize_object_id(deserializer).map(Self)
            }
        }
    };
}

#[cfg(test)]
mod tests {
    use mongodb::bson::{Bson, doc, oid::ObjectId};

    define_id!(SampleId);

    #[test]
    fn define_id_bridges_json_bson_and_copy_semantics() {
        let oid = ObjectId::parse_str("65f0a1b2c3d4e5f60718293a").expect("oid");
        let id = SampleId::from_object_id(oid);
        let copied = id;

        assert_eq!(copied.into_object_id(), oid);
        assert_eq!(id.to_hex(), "65f0a1b2c3d4e5f60718293a");
        assert_eq!(id.to_string(), "65f0a1b2c3d4e5f60718293a");
        assert_eq!(SampleId::parse("65f0a1b2c3d4e5f60718293a").expect("parse"), id);
        assert_eq!("65f0a1b2c3d4e5f60718293a".parse::<SampleId>().expect("from_str"), id);
        assert_eq!(serde_json::to_string(&id).expect("json"), "\"65f0a1b2c3d4e5f60718293a\"");
        assert_eq!(Bson::from(id), Bson::ObjectId(oid));
        assert_eq!(Bson::from(&id), Bson::ObjectId(oid));
        assert_eq!(doc! { "_id": id, "ref": &id }, doc! { "_id": oid, "ref": oid });
        assert_ne!(SampleId::generate(), id);

        assert!(serde_json::from_str::<SampleId>("\"not-an-id\"").is_err());
        assert!(
            serde_json::from_str::<SampleId>(r#"{"$oid":"65f0a1b2c3d4e5f60718293a"}"#).is_err()
        );
    }
}
