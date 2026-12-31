use std::{fmt, num::NonZeroU8, ops::Deref};

#[cfg(feature = "mongo")]
use mongodb::bson;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de, ser};
use time::format_description::well_known::{
    Iso8601, Rfc3339,
    iso8601::{Config as Iso8601Config, EncodedConfig, TimePrecision},
};
use time::{OffsetDateTime, UtcOffset};

const RFC3339_MILLIS_CONFIG: EncodedConfig = Iso8601Config::DEFAULT
    .set_time_precision(TimePrecision::Second { decimal_digits: NonZeroU8::new(3) })
    .encode();
const RFC3339_MILLIS: Iso8601<RFC3339_MILLIS_CONFIG> = Iso8601;

/// Instante UTC compatible con `time::OffsetDateTime`, HTTP ISO-8601 y (con feature `mongo`) MongoDB `ISODate`.
///
/// Usa `serde::is_human_readable()` para emitir RFC 3339 UTC con milisegundos en JSON (normalizando
/// offsets recibidos a UTC) y `BSON DateTime` nativo en MongoDB (tolerando strings RFC 3339 heredados).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UtcDateTime(OffsetDateTime);

impl UtcDateTime {
    /// Captura la hora UTC actual truncada a milisegundos para coincidir con la precisión de BSON.
    #[inline]
    pub fn now() -> Self {
        Self(OffsetDateTime::now_utc().truncate_to_millisecond())
    }

    /// Normaliza cualquier `OffsetDateTime` a desplazamiento UTC.
    #[inline]
    pub const fn from_offset_datetime(dt: OffsetDateTime) -> Self {
        Self(dt.to_offset(UtcOffset::UTC))
    }

    /// Construye un instante UTC desde segundos Unix; retorna `None` si sale de rango.
    #[inline]
    pub fn from_timestamp_secs(secs: i64) -> Option<Self> {
        OffsetDateTime::from_unix_timestamp(secs).ok().map(Self)
    }

    /// Construye un instante UTC desde milisegundos Unix; retorna `None` ante desbordamiento o rango inválido.
    #[inline]
    pub fn from_timestamp_millis(millis: i64) -> Option<Self> {
        let nanos = i128::from(millis).checked_mul(1_000_000)?;
        OffsetDateTime::from_unix_timestamp_nanos(nanos).ok().map(Self)
    }

    /// Extrae el `OffsetDateTime` interno en UTC.
    #[inline]
    pub const fn into_inner(self) -> OffsetDateTime {
        self.0
    }
}

impl Default for UtcDateTime {
    fn default() -> Self {
        Self::now()
    }
}

impl Deref for UtcDateTime {
    type Target = OffsetDateTime;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl From<OffsetDateTime> for UtcDateTime {
    fn from(dt: OffsetDateTime) -> Self {
        Self::from_offset_datetime(dt)
    }
}

impl From<UtcDateTime> for OffsetDateTime {
    fn from(dt: UtcDateTime) -> Self {
        dt.0
    }
}

#[cfg(feature = "mongo")]
impl From<UtcDateTime> for bson::DateTime {
    #[inline]
    fn from(dt: UtcDateTime) -> Self {
        bson::DateTime::from_time_0_3(dt.0)
    }
}

#[cfg(feature = "mongo")]
impl From<UtcDateTime> for bson::Bson {
    #[inline]
    fn from(dt: UtcDateTime) -> Self {
        bson::Bson::DateTime(bson::DateTime::from_time_0_3(dt.0))
    }
}

impl fmt::Display for UtcDateTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let formatted = self.0.format(&RFC3339_MILLIS).map_err(|_| fmt::Error)?;
        f.write_str(&formatted)
    }
}

impl Serialize for UtcDateTime {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[cfg(feature = "mongo")]
        if !serializer.is_human_readable() {
            return bson::DateTime::from_time_0_3(self.0).serialize(serializer);
        }

        let formatted = self.0.format(&RFC3339_MILLIS).map_err(ser::Error::custom)?;
        serializer.serialize_str(&formatted)
    }
}

fn parse_rfc3339_utc<E: de::Error>(raw: &str) -> Result<UtcDateTime, E> {
    OffsetDateTime::parse(raw.trim(), &Rfc3339)
        .map_err(E::custom)?
        .checked_to_offset(UtcOffset::UTC)
        .map(UtcDateTime)
        .ok_or_else(|| E::custom("date-time out of supported UTC range"))
}

impl<'de> Deserialize<'de> for UtcDateTime {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[cfg(feature = "mongo")]
        if !deserializer.is_human_readable() {
            return match bson::Bson::deserialize(deserializer)? {
                bson::Bson::DateTime(bdt) => Ok(Self(bdt.to_time_0_3())),
                bson::Bson::String(s) => parse_rfc3339_utc(&s),
                other => Err(de::Error::custom(format!(
                    "expected BSON DateTime or RFC 3339 String, got {:?}",
                    other.element_type()
                ))),
            };
        }

        struct IsoVisitor;

        impl de::Visitor<'_> for IsoVisitor {
            type Value = UtcDateTime;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an RFC 3339 date-time string")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                parse_rfc3339_utc(v)
            }
        }

        deserializer.deserialize_str(IsoVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_utc_z_and_converts_client_offsets_to_utc() {
        let dt = UtcDateTime::from_timestamp_millis(1_700_000_000_123).expect("valid ms");
        let json = serde_json::to_string(&dt).expect("json encode");
        assert_eq!(json, "\"2023-11-14T22:13:20.123Z\"");

        let parsed: UtcDateTime =
            serde_json::from_str("\"2023-11-14T16:13:20.123-06:00\"").expect("offset decode");
        assert_eq!(parsed, dt);
    }
}
