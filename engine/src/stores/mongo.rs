use std::ops::Deref;
use std::time::Duration;

use futures::TryStreamExt;
use mongodb::{
    Client, ClientSession, Collection, Database, IndexModel,
    bson::{self, Document, doc},
    error::{Error as MongoError, ErrorKind as MongoErrorKind, WriteFailure},
    options::{
        Acknowledgment, ClientOptions, CollectionOptions, ReadPreference, SelectionCriteria,
    },
};
use serde::{Serialize, de::DeserializeOwned};
use tokio::time::timeout;

use crate::{
    cast::{Cast, DbRepr},
    error::{AppError, AppResult},
    stores::QueryResult,
    time::UtcDateTime,
};

/// Conexión a una base de datos MongoDB (`Deref<Target = Database>` + `Client` para sesiones).
#[derive(Clone)]
pub struct MongoDb {
    client: Client,
    db: Database,
}

impl MongoDb {
    /// Conecta a MongoDB aplicando timeouts de `10s`, `app_name`, `WriteConcern::Majority` y
    /// valida la conexión con un comando `ping`.
    ///
    /// # Errores
    /// Retorna `AppError::timeout` (`504`) si vence el descubrimiento de URI o `AppError::database` (`500`).
    pub async fn connect(url: &str, database: &str, app_name: &str) -> AppResult<Self> {
        connect(app_name, url, database).await
    }

    /// Construye el handle a partir de un `Client` y `Database` ya inicializados.
    pub fn from_parts(client: Client, db: Database) -> Self {
        Self { client, db }
    }

    /// Expone el `Client` subyacente del driver oficial.
    #[inline]
    pub fn client(&self) -> &Client {
        &self.client
    }

    /// Expone el `Database` subyacente del driver oficial.
    #[inline]
    pub fn database(&self) -> &Database {
        &self.db
    }

    /// Devuelve un `Collection<T>` nativo con preferencia de lectura en primario (`Primary`).
    pub fn collection<T: Send + Sync>(&self, name: &str) -> Collection<T> {
        let options = CollectionOptions::builder()
            .selection_criteria(SelectionCriteria::ReadPreference(ReadPreference::Primary))
            .build();
        self.db.collection_with_options(name, options)
    }

    /// Devuelve un `Collection<T>` nativo con preferencia de lectura en secundarios (`SecondaryPreferred`).
    pub fn secondary_collection<T: Send + Sync>(&self, name: &str) -> Collection<T> {
        let options = CollectionOptions::builder()
            .selection_criteria(SelectionCriteria::ReadPreference(
                ReadPreference::SecondaryPreferred { options: None },
            ))
            .build();
        self.db.collection_with_options(name, options)
    }

    /// Abre una sesión del driver para ejecutar transacciones multi-documento.
    pub async fn start_session(&self) -> AppResult<ClientSession> {
        Ok(self.client.start_session().await?)
    }
}

impl Deref for MongoDb {
    type Target = Database;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.db
    }
}

#[cfg(any(test, feature = "testing"))]
#[allow(clippy::expect_used)]
impl MongoDb {
    pub async fn connect_for_tests() -> Self {
        use mongodb::bson::oid::ObjectId;

        let url = std::env::var("MONGO_TEST_URL")
            .expect("MONGO_TEST_URL must point to a disposable MongoDB");
        let name = format!("test_{}", ObjectId::new().to_hex());
        connect("rust-srv-template-tests", &url, &name).await.expect("connect to the test MongoDB")
    }

    pub async fn drop_for_tests(&self) {
        self.db.drop().await.expect("drop the test database");
    }
}

#[tracing::instrument(skip_all, fields(dependency = "mongodb"))]
async fn connect(app_name: &str, mongo_url: &str, mongo_db: &str) -> AppResult<MongoDb> {
    let mut client_options = timeout(Duration::from_secs(10), ClientOptions::parse(mongo_url))
        .await
        .map_err(|_| AppError::timeout("MongoDB configuration discovery"))?
        .map_err(|e| AppError::database(format!("Failed to parse MongoDB URI: {e}")))?;

    client_options.app_name = Some(app_name.to_string());
    client_options.connect_timeout = Some(Duration::from_secs(10));
    client_options.server_selection_timeout = Some(Duration::from_secs(10));
    client_options.selection_criteria.get_or_insert_with(|| {
        SelectionCriteria::ReadPreference(ReadPreference::SecondaryPreferred { options: None })
    });
    client_options.write_concern.get_or_insert_default().w.get_or_insert(Acknowledgment::Majority);

    let client = Client::with_options(client_options)
        .map_err(|e| AppError::database(format!("Failed to initialize MongoDB client: {e}")))?;
    let db = client.database(mongo_db);
    db.run_command(doc! { "ping": 1 })
        .await
        .map_err(|e| AppError::database(format!("Failed to ping MongoDB: {e}")))?;

    tracing::info!("Connected to MongoDB database: {}", mongo_db);
    Ok(MongoDb { client, db })
}

const DUPLICATE_KEY_CODE: i32 = 11000;

impl From<MongoError> for AppError {
    fn from(err: MongoError) -> Self {
        if is_duplicate_key(&err) {
            return AppError::already_exists("Resource", "a unique field is already in use")
                .with_internal("unique index violation (E11000)");
        }
        AppError::database(err.to_string())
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

/// Conversión hacia primitivos BSON confinada exclusivamente a `engine::db` (almacenes).
pub trait BsonExt {
    type Output;
    fn to_bson(&self) -> Self::Output;
}

impl<Db: DbRepr + Serialize> BsonExt for Cast<Db> {
    type Output = AppResult<bson::Bson>;

    #[inline]
    fn to_bson(&self) -> Self::Output {
        Cast::to_bson(self)
    }
}

impl BsonExt for UtcDateTime {
    type Output = bson::DateTime;

    #[inline]
    fn to_bson(&self) -> Self::Output {
        UtcDateTime::to_bson(*self)
    }
}

fn is_index_or_ns_not_found(err: &MongoError) -> bool {
    if let MongoErrorKind::Command(command_error) = &*err.kind
        && matches!(command_error.code, 26 | 27)
    {
        return true;
    }
    let msg = err.to_string();
    msg.contains("NamespaceNotFound")
        || msg.contains("IndexNotFound")
        || msg.contains("ns does not exist")
        || msg.contains("index not found")
}

/// Elimina un índice obsoleto ignorando colección o índice inexistentes (`26`/`27`).
#[tracing::instrument(skip_all)]
pub async fn drop_index_if_exists<T: Send + Sync>(
    col: &Collection<T>,
    index_name: &str,
) -> AppResult<()> {
    match col.drop_index(index_name).await {
        Ok(()) => Ok(()),
        Err(err) if is_index_or_ns_not_found(&err) => Ok(()),
        Err(err) => Err(err.into()),
    }
}

/// Elimina un índice únicamente cuando existe con llaves distintas a `expected_keys`.
#[tracing::instrument(skip_all)]
pub async fn drop_mismatched_index<T: Send + Sync>(
    col: &Collection<T>,
    index_name: &str,
    expected_keys: &Document,
) -> AppResult<()> {
    let cursor = match col.list_indexes().await {
        Ok(cursor) => cursor,
        Err(err) if is_index_or_ns_not_found(&err) => return Ok(()),
        Err(err) => return Err(err.into()),
    };
    let indexes: Vec<IndexModel> = cursor.try_collect().await?;
    let needs_drop = indexes.into_iter().any(|idx| {
        idx.options.as_ref().and_then(|opt| opt.name.as_deref()) == Some(index_name)
            && &idx.keys != expected_keys
    });
    if needs_drop {
        drop_index_if_exists(col, index_name).await?;
    }
    Ok(())
}

/// Ejecuta conteo y consulta paginada en paralelo sobre un `Collection<E>` nativo.
#[tracing::instrument(skip_all)]
pub async fn paginate<E: DeserializeOwned + Send + Sync>(
    col: &Collection<E>,
    filter: Document,
    sort: Document,
    skip: u64,
    limit: u32,
) -> AppResult<QueryResult<E>> {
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
    use crate::{Cast, FlexibleId, UtcDateTime};

    crate::define_id!(EntityId => ObjectId);

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    struct MongoEntity {
        #[serde(rename = "_id")]
        pub id: EntityId,
        pub flex_oid: Cast<FlexibleId>,
        pub flex_str: Cast<FlexibleId>,
        pub legacy_seq: Cast<i64>,
        pub created_at: UtcDateTime,
    }

    #[test]
    fn raw_bson_and_json_adapt_automatically_via_is_human_readable() {
        let oid = ObjectId::parse_str("65f0a1b2c3d4e5f60718293a").expect("oid");
        let created_at = UtcDateTime::from_timestamp_millis(1_700_000_000_000).expect("ms");

        let entity = MongoEntity {
            id: EntityId::from_db(oid).expect("id"),
            flex_oid: Cast::parse(oid.to_hex()).expect("flex oid"),
            flex_str: Cast::parse("MX-WH-01").expect("flex str"),
            legacy_seq: Cast::from_db(99_i64).expect("legacy_seq"),
            created_at,
        };
        assert_eq!(entity.id.to_bson().expect("to_bson"), bson::Bson::ObjectId(oid));
        assert_eq!(EntityId::parse(oid.to_hex()).expect("parse").into_inner(), oid.to_hex());

        // Camino exacto usado por `mongodb::Collection<T>` (`is_human_readable() == false`).
        let raw = bson::serialize_to_raw_document_buf(&entity).expect("raw bson encode");
        assert_eq!(raw.get("_id").expect("get _id"), Some(RawBsonRef::ObjectId(oid)));
        assert_eq!(raw.get("flex_oid").expect("get flex_oid"), Some(RawBsonRef::ObjectId(oid)));
        assert_eq!(
            raw.get("flex_str").expect("get flex_str"),
            Some(RawBsonRef::String("MX-WH-01"))
        );
        assert_eq!(raw.get("legacy_seq").expect("get legacy_seq"), Some(RawBsonRef::Int64(99)));
        assert_eq!(
            raw.get("created_at").expect("get created_at"),
            Some(RawBsonRef::DateTime(created_at.to_bson()))
        );

        let from_raw: MongoEntity =
            bson::deserialize_from_slice(raw.as_bytes()).expect("raw bson decode");
        assert_eq!(from_raw, entity);

        // Camino usado por Axum / `serde_json` (`is_human_readable() == true`).
        let json = serde_json::to_value(&entity).expect("json encode");
        assert_eq!(json.get("_id").and_then(|v| v.as_str()), Some("65f0a1b2c3d4e5f60718293a"));
        assert_eq!(json.get("flex_oid").and_then(|v| v.as_str()), Some("65f0a1b2c3d4e5f60718293a"));
        assert_eq!(json.get("flex_str").and_then(|v| v.as_str()), Some("MX-WH-01"));
        assert_eq!(json.get("legacy_seq").and_then(|v| v.as_str()), Some("99"));
        assert_eq!(
            json.get("created_at").and_then(|v| v.as_str()),
            Some("2023-11-14T22:13:20.000Z")
        );
        let from_json: MongoEntity = serde_json::from_value(json).expect("json decode");
        assert_eq!(from_json, entity);

        // Documento heredado donde `created_at` se guardó como string RFC 3339.
        let legacy_doc = doc! {
            "_id": oid,
            "flex_oid": oid,
            "flex_str": "MX-WH-01",
            "legacy_seq": 99_i64,
            "created_at": "2023-11-14T22:13:20.000Z",
        };
        let legacy_raw = bson::serialize_to_raw_document_buf(&legacy_doc).expect("legacy raw");
        let from_legacy: MongoEntity =
            bson::deserialize_from_slice(legacy_raw.as_bytes()).expect("legacy decode");
        assert_eq!(from_legacy, entity);

        assert_eq!(escape_regex("a+b*(c)"), r"a\+b\*\(c\)");
    }
}
