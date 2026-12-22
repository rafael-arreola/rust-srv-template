use std::future::Future;
use std::marker::PhantomData;
use std::ops::Deref;
use std::time::Duration;

use futures::TryStreamExt;
use mongodb::{
    Client, ClientSession, Collection, Database, IndexModel,
    bson::{self, Document, doc},
    error::{Error as MongoError, ErrorKind as MongoErrorKind, WriteFailure},
    options::{
        Acknowledgment, ClientOptions, CollectionOptions, ReadPreference, ReturnDocument,
        SelectionCriteria,
    },
};
use serde::{Serialize, de::DeserializeOwned};
use tokio::time::timeout;

use crate::{
    cast::{Cast, DbRepr, with_db_mode},
    error::{AppError, AppResult},
    runtime::registry::Registry,
    stores::QueryResult,
    time::UtcDateTime,
};

static MONGO_REGISTRY: Registry<MongoDb> = Registry::new("Mongo");

/// Conexión registrada a una base de datos MongoDB (`Deref<Target = Database>` + `Client` para sesiones).
#[derive(Clone)]
pub struct MongoDb {
    client: Client,
    db: Database,
}

impl MongoDb {
    pub fn from_parts(client: Client, db: Database) -> Self {
        Self { client, db }
    }

    #[inline]
    pub fn client(&self) -> &Client {
        &self.client
    }

    #[inline]
    pub fn database(&self) -> &Database {
        &self.db
    }

    pub fn primary_collection(&self, name: &str) -> Collection<Document> {
        let options = CollectionOptions::builder()
            .selection_criteria(SelectionCriteria::ReadPreference(ReadPreference::Primary))
            .build();
        self.db.collection_with_options(name, options)
    }

    pub fn secondary_collection(&self, name: &str) -> Collection<Document> {
        let options = CollectionOptions::builder()
            .selection_criteria(SelectionCriteria::ReadPreference(
                ReadPreference::SecondaryPreferred { options: None },
            ))
            .build();
        self.db.collection_with_options(name, options)
    }

    pub fn collection<E>(&self, name: &str) -> MongoCollection<E> {
        MongoCollection::new(self.db.clone(), self.primary_collection(name))
    }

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

/// Facade global de instancias MongoDB (`Mongo::connect(url, db).await?`, `Mongo::collection("users")?`).
pub struct Mongo;

impl Mongo {
    pub const DEFAULT: &'static str = "default";

    pub async fn connect(url: &str, database: &str) -> AppResult<MongoDb> {
        Self::connect_named(Self::DEFAULT, url, database).await
    }

    pub async fn connect_named(instance: &str, url: &str, database: &str) -> AppResult<MongoDb> {
        let handle = connect(instance, url, database).await?;
        MONGO_REGISTRY.register(instance, handle.clone());
        Ok(handle)
    }

    #[track_caller]
    pub fn db() -> AppResult<MongoDb> {
        Self::db_named(Self::DEFAULT)
    }

    #[track_caller]
    pub fn db_named(instance: &str) -> AppResult<MongoDb> {
        MONGO_REGISTRY.get(instance)
    }

    #[track_caller]
    pub fn collection<E>(name: &str) -> AppResult<MongoCollection<E>> {
        Ok(Self::db()?.collection(name))
    }

    #[track_caller]
    pub fn collection_named<E>(instance: &str, name: &str) -> AppResult<MongoCollection<E>> {
        Ok(Self::db_named(instance)?.collection(name))
    }

    #[track_caller]
    pub fn raw_collection(name: &str) -> AppResult<Collection<Document>> {
        Ok(Self::db()?.primary_collection(name))
    }

    #[track_caller]
    pub fn raw_collection_named(instance: &str, name: &str) -> AppResult<Collection<Document>> {
        Ok(Self::db_named(instance)?.primary_collection(name))
    }

    pub async fn scope<F: Future>(db: MongoDb, fut: F) -> F::Output {
        Self::scope_named(Self::DEFAULT, db, fut).await
    }

    pub async fn scope_named<F: Future>(instance: &str, db: MongoDb, fut: F) -> F::Output {
        MONGO_REGISTRY.scope(instance, db, fut).await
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

impl<T, Db> BsonExt for Cast<T, Db>
where
    Db: DbRepr<T> + Serialize,
{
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

/// Serializa un modelo o struct hacia `Document` activando `with_db_mode` y mapeando `id` -> `_id`.
pub fn encode_entity<E: Serialize>(entity: &E) -> AppResult<Document> {
    let mut doc = with_db_mode(|| bson::serialize_to_document(entity))
        .map_err(|e| AppError::database(format!("BSON encode error: {e}")))?;
    if let Some(id) = doc.remove("id") {
        doc.insert("_id", id);
    }
    Ok(doc)
}

/// Deserializa un `Document` (incluyendo proyecciones parciales) hacia `E` activando `with_db_mode`
/// y copiando `_id` -> `id` (conservando `_id` para compatibilidad con `#[serde(rename = "_id")]`).
pub fn decode_entity<E: DeserializeOwned>(mut doc: Document) -> AppResult<E> {
    if !doc.contains_key("id")
        && let Some(id) = doc.get("_id").cloned()
    {
        doc.insert("id", id);
    }
    with_db_mode(|| bson::deserialize_from_document(doc))
        .map_err(|e| AppError::database(format!("BSON decode error: {e}")))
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
pub async fn drop_index_if_exists(col: &Collection<Document>, index_name: &str) -> AppResult<()> {
    match col.drop_index(index_name).await {
        Ok(()) => Ok(()),
        Err(err) if is_index_or_ns_not_found(&err) => Ok(()),
        Err(err) => Err(err.into()),
    }
}

/// Elimina un índice únicamente cuando existe con llaves distintas a `expected_keys`.
#[tracing::instrument(skip_all)]
pub async fn drop_mismatched_index(
    col: &Collection<Document>,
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

/// Wrapper tipado y liviano sobre `Collection<Document>` que encapsula `encode_entity` y `decode_entity`.
pub struct MongoCollection<E> {
    db: Database,
    col: Collection<Document>,
    _entity: PhantomData<fn() -> E>,
}

impl<E> Clone for MongoCollection<E> {
    fn clone(&self) -> Self {
        Self { db: self.db.clone(), col: self.col.clone(), _entity: PhantomData }
    }
}

impl<E> MongoCollection<E> {
    pub fn new(db: Database, col: Collection<Document>) -> Self {
        Self { db, col, _entity: PhantomData }
    }

    pub fn primary(&self) -> Self {
        let options = CollectionOptions::builder()
            .selection_criteria(SelectionCriteria::ReadPreference(ReadPreference::Primary))
            .build();
        Self::new(self.db.clone(), self.db.collection_with_options(self.col.name(), options))
    }

    pub fn secondary(&self) -> Self {
        let options = CollectionOptions::builder()
            .selection_criteria(SelectionCriteria::ReadPreference(
                ReadPreference::SecondaryPreferred { options: None },
            ))
            .build();
        Self::new(self.db.clone(), self.db.collection_with_options(self.col.name(), options))
    }

    #[inline]
    pub fn raw(&self) -> &Collection<Document> {
        &self.col
    }

    #[tracing::instrument(skip_all)]
    pub async fn create_indexes(
        &self,
        indexes: impl IntoIterator<Item = IndexModel>,
    ) -> AppResult<()> {
        self.col.create_indexes(indexes).await?;
        Ok(())
    }

    #[tracing::instrument(skip_all)]
    pub async fn drop_index_if_exists(&self, index_name: &str) -> AppResult<()> {
        drop_index_if_exists(&self.col, index_name).await
    }

    #[tracing::instrument(skip_all)]
    pub async fn drop_mismatched_index(
        &self,
        index_name: &str,
        expected_keys: &Document,
    ) -> AppResult<()> {
        drop_mismatched_index(&self.col, index_name, expected_keys).await
    }

    #[tracing::instrument(skip_all)]
    pub async fn exists(&self, filter: Document) -> AppResult<bool> {
        let count = self.col.count_documents(filter).limit(1).await?;
        Ok(count > 0)
    }

    #[tracing::instrument(skip_all)]
    pub async fn count(&self, filter: Document) -> AppResult<u64> {
        Ok(self.col.count_documents(filter).await?)
    }

    #[tracing::instrument(skip_all)]
    pub async fn delete_one(&self, filter: Document) -> AppResult<bool> {
        let res = self.col.delete_one(filter).await?;
        Ok(res.deleted_count > 0)
    }

    #[tracing::instrument(skip_all)]
    pub async fn delete_many(&self, filter: Document) -> AppResult<u64> {
        let res = self.col.delete_many(filter).await?;
        Ok(res.deleted_count)
    }

    #[tracing::instrument(skip_all)]
    pub async fn find_one_as<P: DeserializeOwned>(
        &self,
        filter: Document,
        projection: Document,
    ) -> AppResult<Option<P>> {
        let doc = self.col.find_one(filter).projection(projection).await?;
        doc.map(decode_entity).transpose()
    }

    #[tracing::instrument(skip_all)]
    pub async fn find_many_as<P: DeserializeOwned>(
        &self,
        filter: Document,
        projection: Document,
        sort: Option<Document>,
        limit: Option<i64>,
    ) -> AppResult<Vec<P>> {
        let mut action = self.col.find(filter).projection(projection);
        if let Some(sort_doc) = sort {
            action = action.sort(sort_doc);
        }
        if let Some(limit_val) = limit {
            action = action.limit(limit_val);
        }
        let cursor = action.await?;
        let docs: Vec<Document> = cursor.try_collect().await?;
        docs.into_iter().map(decode_entity).collect()
    }

    #[tracing::instrument(skip_all)]
    pub async fn aggregate<P: DeserializeOwned>(
        &self,
        pipeline: impl IntoIterator<Item = Document>,
    ) -> AppResult<Vec<P>> {
        let cursor = self.col.aggregate(pipeline).await?;
        let docs: Vec<Document> = cursor.try_collect().await?;
        docs.into_iter().map(decode_entity).collect()
    }
}

impl<E: Serialize> MongoCollection<E> {
    #[tracing::instrument(skip_all)]
    pub async fn insert_one(&self, entity: &E) -> AppResult<()> {
        self.col.insert_one(encode_entity(entity)?).await?;
        Ok(())
    }

    #[tracing::instrument(skip_all)]
    pub async fn insert_many(&self, entities: &[E]) -> AppResult<usize> {
        if entities.is_empty() {
            return Ok(0);
        }
        let docs = entities.iter().map(encode_entity).collect::<AppResult<Vec<_>>>()?;
        let res = self.col.insert_many(docs).await?;
        Ok(res.inserted_ids.len())
    }

    #[tracing::instrument(skip_all)]
    pub async fn insert_many_unordered(&self, entities: &[E]) -> AppResult<usize> {
        if entities.is_empty() {
            return Ok(0);
        }
        let docs = entities.iter().map(encode_entity).collect::<AppResult<Vec<_>>>()?;
        let res = self.col.insert_many(docs).ordered(false).await?;
        Ok(res.inserted_ids.len())
    }
}

impl<E: DeserializeOwned> MongoCollection<E> {
    #[tracing::instrument(skip_all)]
    pub async fn find_one(&self, filter: Document) -> AppResult<Option<E>> {
        let doc = self.col.find_one(filter).await?;
        doc.map(decode_entity).transpose()
    }

    #[tracing::instrument(skip_all)]
    pub async fn find_many(
        &self,
        filter: Document,
        sort: Option<Document>,
        limit: Option<i64>,
    ) -> AppResult<Vec<E>> {
        let mut action = self.col.find(filter);
        if let Some(sort_doc) = sort {
            action = action.sort(sort_doc);
        }
        if let Some(limit_val) = limit {
            action = action.limit(limit_val);
        }
        let cursor = action.await?;
        let docs: Vec<Document> = cursor.try_collect().await?;
        docs.into_iter().map(decode_entity).collect()
    }

    #[tracing::instrument(skip_all)]
    pub async fn find_one_and_update(
        &self,
        filter: Document,
        update: Document,
    ) -> AppResult<Option<E>> {
        let doc = self
            .col
            .find_one_and_update(filter, update)
            .return_document(ReturnDocument::After)
            .await?;
        doc.map(decode_entity).transpose()
    }

    #[tracing::instrument(skip_all)]
    pub async fn paginate(
        &self,
        filter: Document,
        sort: Document,
        skip: u64,
        limit: u32,
    ) -> AppResult<QueryResult<E>> {
        paginate(&self.col, filter, sort, skip, limit).await
    }
}

impl<E: Serialize + DeserializeOwned> MongoCollection<E> {
    #[tracing::instrument(skip_all)]
    pub async fn find_one_and_replace(&self, filter: Document, entity: &E) -> AppResult<Option<E>> {
        let doc = self
            .col
            .find_one_and_replace(filter, encode_entity(entity)?)
            .return_document(ReturnDocument::After)
            .await?;
        doc.map(decode_entity).transpose()
    }
}

/// Ejecuta conteo y consulta paginada en paralelo, decodificando cada documento con `decode_entity`.
#[tracing::instrument(skip_all)]
pub async fn paginate<E: DeserializeOwned>(
    col: &Collection<Document>,
    filter: Document,
    sort: Document,
    skip: u64,
    limit: u32,
) -> AppResult<QueryResult<E>> {
    let (total, cursor) = tokio::try_join!(
        col.count_documents(filter.clone()),
        col.find(filter).sort(sort).skip(skip).limit(i64::from(limit)),
    )?;
    let docs: Vec<Document> = cursor.try_collect().await?;
    let items = docs.into_iter().map(decode_entity).collect::<AppResult<Vec<E>>>()?;
    Ok(QueryResult::new(items, total))
}

#[cfg(test)]
mod tests {
    use mongodb::bson::{Bson, oid::ObjectId};
    use serde::{Deserialize, Serialize};

    use super::*;
    use crate::{Cast, UtcDateTime};

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    struct MongoEntity {
        pub id: Cast<String, ObjectId>,
        pub legacy_seq: i64,
        pub external_ref: String,
        pub amount_cents: i64,
        pub created_at: UtcDateTime,
    }

    #[test]
    fn encodes_all_cast_strategies_and_decodes_legacy_string_dates() {
        let oid = ObjectId::parse_str("65f0a1b2c3d4e5f60718293a").expect("oid");
        let created_at = UtcDateTime::from_timestamp_millis(1_700_000_000_000).expect("ms");

        let entity = MongoEntity {
            id: Cast::from_oid(oid),
            legacy_seq: 99_i64,
            external_ref: "ext_01".to_string(),
            amount_cents: 1999,
            created_at,
        };

        let doc = encode_entity(&entity).expect("encode");
        assert_eq!(doc.get("_id"), Some(&Bson::ObjectId(oid)));
        assert_eq!(doc.get("legacy_seq"), Some(&Bson::Int64(99)));
        assert_eq!(doc.get("external_ref"), Some(&Bson::String("ext_01".into())));
        assert_eq!(doc.get("created_at"), Some(&Bson::DateTime(created_at.to_bson())));

        let roundtrip: MongoEntity = decode_entity(doc).expect("decode");
        assert_eq!(roundtrip, entity);

        // Legacy document where an older service stored `created_at` as an RFC 3339 string
        let legacy_doc = doc! {
            "_id": oid,
            "legacy_seq": 99_i64,
            "external_ref": "ext_01",
            "amount_cents": 1999_i64,
            "created_at": "2023-11-14T22:13:20.000Z",
        };
        let from_legacy: MongoEntity = decode_entity(legacy_doc).expect("legacy decode");
        assert_eq!(from_legacy, entity);

        assert_eq!(escape_regex("a+b*(c)"), r"a\+b\*\(c\)");
    }

    #[test]
    fn decode_entity_supports_both_id_and_renamed_underscore_id_projections() {
        #[derive(Debug, PartialEq, Eq, Deserialize)]
        struct IdProjection {
            id: Cast<String, ObjectId>,
        }

        #[derive(Debug, PartialEq, Eq, Deserialize)]
        struct RenamedIdProjection {
            #[serde(rename = "_id")]
            id: Cast<String, ObjectId>,
        }

        let oid = ObjectId::parse_str("65f0a1b2c3d4e5f60718293a").expect("oid");
        let expected = Cast::from_oid(oid);

        let by_id: IdProjection = decode_entity(doc! { "_id": oid }).expect("id proj");
        assert_eq!(by_id.id, expected);

        let by_renamed: RenamedIdProjection =
            decode_entity(doc! { "_id": oid }).expect("renamed id proj");
        assert_eq!(by_renamed.id, expected);
    }
}
