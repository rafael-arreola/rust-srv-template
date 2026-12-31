use std::ops::Deref;
use std::time::Duration;

pub use futures::TryStreamExt;
pub use mongodb::{
    Client, ClientSession, Collection, Database, IndexModel,
    bson::{Bson, Document, doc, oid::ObjectId},
    options::{CollectionOptions, IndexOptions, ReadPreference, ReturnDocument, SelectionCriteria},
};
use mongodb::{
    error::{Error as MongoError, ErrorKind as MongoErrorKind, WriteFailure},
    options::{Acknowledgment, ClientOptions},
};
use serde::de::DeserializeOwned;
use tokio::time::timeout;

pub use crate::QueryResult;
use crate::error::{AppError, AppResult};

/// Conexión a una base de datos MongoDB (`Deref<Target = Database>` + `Client` para sesiones).
#[derive(Clone)]
pub struct MongoDb {
    client: Client,
    db: Database,
}

impl MongoDb {
    /// Conecta a MongoDB aplicando timeouts de `10s`, `app_name`, `ReadPreference::Primary`,
    /// `WriteConcern::Majority` y valida la conexión con un comando `ping`.
    ///
    /// # Errores
    /// Retorna `AppError::timeout` (`504`) si vence el descubrimiento de URI o `AppError::internal` (`500`).
    #[tracing::instrument(skip_all, fields(dependency = "mongodb"))]
    pub async fn connect(url: &str, database: &str, app_name: &str) -> AppResult<Self> {
        let mut client_options = timeout(Duration::from_secs(10), ClientOptions::parse(url))
            .await
            .map_err(|_| AppError::timeout("MongoDB configuration discovery"))?
            .map_err(|e| AppError::internal(format!("Failed to parse MongoDB URI: {e}")))?;

        client_options.app_name = Some(app_name.to_string());
        client_options.connect_timeout = Some(Duration::from_secs(10));
        client_options.server_selection_timeout = Some(Duration::from_secs(10));
        client_options
            .selection_criteria
            .get_or_insert_with(|| SelectionCriteria::ReadPreference(ReadPreference::Primary));
        client_options
            .write_concern
            .get_or_insert_default()
            .w
            .get_or_insert(Acknowledgment::Majority);

        let client = Client::with_options(client_options)
            .map_err(|e| AppError::internal(format!("Failed to initialize MongoDB client: {e}")))?;
        let db = client.database(database);
        db.run_command(doc! { "ping": 1 })
            .await
            .map_err(|e| AppError::internal(format!("Failed to ping MongoDB: {e}")))?;

        tracing::info!("Connected to MongoDB database: {}", database);
        Ok(Self { client, db })
    }

    /// Expone el `Client` subyacente del driver oficial (ej. para `start_session()`).
    #[inline]
    pub fn client(&self) -> &Client {
        &self.client
    }
}

impl Deref for MongoDb {
    type Target = Database;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.db
    }
}

const DUPLICATE_KEY_CODE: i32 = 11000;

impl From<MongoError> for AppError {
    fn from(err: MongoError) -> Self {
        if is_duplicate_key(&err) {
            return AppError::already_exists("Resource", "a unique field is already in use")
                .with_internal("unique index violation (E11000)");
        }
        AppError::internal(err.to_string())
    }
}

/// Indica si un error del driver corresponde a una violación de índice único (`E11000`) en
/// escrituras individuales, comandos, `insert_many` o `bulk_write`.
pub fn is_duplicate_key(err: &MongoError) -> bool {
    match &*err.kind {
        MongoErrorKind::Write(WriteFailure::WriteError(write_error)) => {
            write_error.code == DUPLICATE_KEY_CODE
        }
        MongoErrorKind::Command(command_error) => command_error.code == DUPLICATE_KEY_CODE,
        MongoErrorKind::InsertMany(insert_error) => insert_error
            .write_errors
            .as_ref()
            .is_some_and(|errors| errors.iter().any(|e| e.code == DUPLICATE_KEY_CODE)),
        MongoErrorKind::BulkWrite(bulk_error) => {
            bulk_error.write_errors.values().any(|e| e.code == DUPLICATE_KEY_CODE)
        }
        _ => false,
    }
}

/// Escapa metacaracteres para búsquedas literales seguras con `$regex` en MongoDB.
pub fn escape_regex(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(
            ch,
            '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '|' | '[' | ']' | '{' | '}' | '^' | '$'
        ) {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}

/// Construye un `IndexModel` nombrado para `init_indexes()`, marcando `unique` solo cuando aplica.
pub fn named_index(name: &str, keys: Document, unique: bool) -> IndexModel {
    let options =
        IndexOptions::builder().name(name.to_string()).unique(unique.then_some(true)).build();
    IndexModel::builder().keys(keys).options(options).build()
}

/// Ejecuta conteo y consulta paginada en paralelo sobre un `Collection<E>` nativo,
/// asegurando desempate determinista por `"_id": -1` si `sort` no incluye `_id`.
#[tracing::instrument(skip_all)]
pub async fn paginate<E: DeserializeOwned + Send + Sync>(
    col: &Collection<E>,
    filter: Document,
    mut sort: Document,
    skip: u64,
    limit: u32,
) -> AppResult<QueryResult<E>> {
    if !sort.contains_key("_id") {
        sort.insert("_id", -1);
    }
    let (total, cursor) = tokio::try_join!(
        col.count_documents(filter.clone()),
        col.find(filter).sort(sort).skip(skip).limit(i64::from(limit)),
    )?;
    let items: Vec<E> = cursor.try_collect().await?;
    Ok(QueryResult::new(items, total))
}

#[cfg(test)]
mod tests {
    use mongodb::bson::{self, RawBsonRef, doc, oid::ObjectId};
    use serde::{Deserialize, Serialize};

    use super::*;
    use crate::UtcDateTime;

    crate::define_id!(EntityId);

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    struct MongoEntity {
        #[serde(rename = "_id")]
        pub id: EntityId,
        pub created_at: UtcDateTime,
    }

    #[test]
    fn raw_bson_and_json_adapt_automatically_via_is_human_readable() {
        let oid = ObjectId::parse_str("65f0a1b2c3d4e5f60718293a").expect("oid");
        let created_at = UtcDateTime::from_timestamp_millis(1_700_000_000_000).expect("ms");

        let entity = MongoEntity { id: EntityId::from_object_id(oid), created_at };
        assert_eq!(Bson::from(entity.id), Bson::ObjectId(oid));
        assert_eq!(
            doc! { "_id": entity.id, "updated_at": created_at, "ref_at": &created_at },
            doc! { "_id": oid, "updated_at": bson::DateTime::from(created_at), "ref_at": bson::DateTime::from(created_at) }
        );

        // Camino exacto usado por `mongodb::Collection<T>` (`is_human_readable() == false`).
        let raw = bson::serialize_to_raw_document_buf(&entity).expect("raw bson encode");
        assert_eq!(raw.get("_id").expect("get _id"), Some(RawBsonRef::ObjectId(oid)));
        assert_eq!(
            raw.get("created_at").expect("get created_at"),
            Some(RawBsonRef::DateTime(bson::DateTime::from(created_at)))
        );

        let from_raw: MongoEntity =
            bson::deserialize_from_slice(raw.as_bytes()).expect("raw bson decode");
        assert_eq!(from_raw, entity);

        // Camino usado por Axum / `serde_json` (`is_human_readable() == true`).
        let json = serde_json::to_value(&entity).expect("json encode");
        assert_eq!(json.get("_id").and_then(|v| v.as_str()), Some("65f0a1b2c3d4e5f60718293a"));
        assert_eq!(
            json.get("created_at").and_then(|v| v.as_str()),
            Some("2023-11-14T22:13:20.000Z")
        );
        let from_json: MongoEntity = serde_json::from_value(json).expect("json decode");
        assert_eq!(from_json, entity);

        // Documento heredado donde `created_at` se guardó como string RFC 3339.
        let legacy_doc = doc! {
            "_id": oid,
            "created_at": "2023-11-14T22:13:20.000Z",
        };
        let legacy_raw = bson::serialize_to_raw_document_buf(&legacy_doc).expect("legacy raw");
        let from_legacy: MongoEntity =
            bson::deserialize_from_slice(legacy_raw.as_bytes()).expect("legacy decode");
        assert_eq!(from_legacy, entity);

        assert_eq!(escape_regex("a+b*(c)"), r"a\+b\*\(c\)");

        let idx = named_index("idx_users_email", doc! { "email": 1 }, true);
        let opts = idx.options.expect("index options");
        assert_eq!(opts.name.as_deref(), Some("idx_users_email"));
        assert_eq!(opts.unique, Some(true));

        let non_unique = named_index("idx_users_created_at", doc! { "created_at": -1 }, false);
        assert_eq!(non_unique.options.expect("index options").unique, None);
    }
}
