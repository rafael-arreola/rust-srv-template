use engine::db::{
    BsonExt, Collection, Document, IndexModel, IndexOptions, decode_entity, doc, encode_entity,
    is_duplicate_key,
};
use engine::{AppError, AppResult, Mongo};

use crate::models::{Order, OrderId};

const COL: &str = "orders";

/// Resultado de escritura idempotente sobre `orders`.
#[derive(Debug, Clone)]
pub enum PlaceOutcome {
    Inserted,
    AlreadyPlaced(Order),
}

/// Almacén de `Order`: obtiene la conexión del singleton `Mongo` sin DI y encapsula
/// las fórmulas BSON e índices sobre `mongodb::Collection<Document>`.
#[derive(Clone)]
pub struct OrderStore {
    col: Collection<Document>,
}

impl OrderStore {
    /// Inicializa el almacén sobre la colección `orders` con lectura en primario.
    ///
    /// # Retorno
    /// Devuelve una instancia de `OrderStore`.
    ///
    /// # Errores
    /// Retorna error si la conexión `Mongo` no ha sido inicializada.
    pub fn new() -> AppResult<Self> {
        Ok(Self { col: Mongo::collection(COL)? })
    }

    /// Crea el índice único por `(user_id, idempotency_key)` en la colección `orders`.
    ///
    /// # Retorno
    /// Devuelve `Ok(())` cuando el índice queda asegurado.
    ///
    /// # Errores
    /// Retorna `AppError::database` si falla la creación del índice en MongoDB.
    #[tracing::instrument(skip_all)]
    pub async fn init_indexes(&self) -> AppResult<()> {
        let index = IndexModel::builder()
            .keys(doc! { "user_id": 1, "idempotency_key": 1 })
            .options(
                IndexOptions::builder()
                    .unique(true)
                    .name("orders_user_idempotency_unique_idx".to_string())
                    .build(),
            )
            .build();
        self.col.create_indexes(vec![index]).await?;
        Ok(())
    }

    /// Inserta una orden de forma idempotente respecto a `(user_id, idempotency_key)`.
    ///
    /// # Parámetros
    /// - `order`: entidad `Order` a registrar.
    ///
    /// # Retorno
    /// Devuelve `PlaceOutcome::Inserted` si se insertó o `PlaceOutcome::AlreadyPlaced(Order)` con la orden existente si la llave ya existía.
    ///
    /// # Errores
    /// Retorna `AppError::database` si falla la serialización, la lectura de la orden previa o MongoDB.
    #[tracing::instrument(skip_all)]
    pub async fn insert_idempotent(&self, order: &Order) -> AppResult<PlaceOutcome> {
        match self.col.insert_one(encode_entity(order)?).await {
            Ok(_) => Ok(PlaceOutcome::Inserted),
            Err(err) if is_duplicate_key(&err) => {
                let existing = self
                    .col
                    .find_one(doc! {
                        "user_id": order.user_id.to_bson()?,
                        "idempotency_key": &order.idempotency_key,
                    })
                    .await?
                    .ok_or_else(|| {
                        AppError::database(
                            "duplicate idempotency key reported but no order matches it",
                        )
                    })?;

                Ok(PlaceOutcome::AlreadyPlaced(decode_entity(existing)?))
            }
            Err(err) => Err(err.into()),
        }
    }

    /// Busca una orden por su identificador.
    ///
    /// # Parámetros
    /// - `id`: identificador `OrderId` de la orden.
    ///
    /// # Retorno
    /// Devuelve `Some(Order)` si existe o `None` en caso contrario.
    ///
    /// # Errores
    /// Retorna error si `id` no puede convertirse a BSON o falla la consulta/decodificación.
    #[tracing::instrument(skip_all)]
    pub async fn find_by_id(&self, id: &OrderId) -> AppResult<Option<Order>> {
        let doc = self.col.find_one(doc! { "_id": id.to_bson()? }).await?;
        doc.map(decode_entity).transpose()
    }
}
