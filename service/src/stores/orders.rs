use engine::db::{BsonExt, Collection, IndexModel, IndexOptions, doc, is_duplicate_key};
use engine::{AppError, AppResult, MongoDb};

use crate::models::{Order, OrderId};

const COL: &str = "orders";

/// Resultado de escritura idempotente sobre `orders`.
#[derive(Debug, Clone)]
pub enum PlaceOutcome {
    Inserted,
    AlreadyPlaced(Order),
}

/// Almacén de `Order` sobre `Collection<Order>` nativo con lectura en primario.
#[derive(Clone)]
pub struct OrderStore {
    col: Collection<Order>,
}

impl OrderStore {
    /// Inicializa el almacén sobre la colección `orders`.
    pub fn new(db: &MongoDb) -> Self {
        Self { col: db.collection(COL) }
    }

    /// Asegura el índice único por `(user_id, idempotency_key)` en `orders`.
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
    /// # Retorno
    /// `Inserted` si es nueva o `AlreadyPlaced(Order)` si la llave ya existía.
    ///
    /// # Errores
    /// Retorna `AppError::database` si la colisión no corresponde a una orden legible.
    #[tracing::instrument(skip_all)]
    pub async fn insert_idempotent(&self, order: &Order) -> AppResult<PlaceOutcome> {
        match self.col.insert_one(order).await {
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

                Ok(PlaceOutcome::AlreadyPlaced(existing))
            }
            Err(err) => Err(err.into()),
        }
    }

    /// Busca una orden por su identificador.
    #[tracing::instrument(skip_all)]
    pub async fn find_by_id(&self, id: &OrderId) -> AppResult<Option<Order>> {
        Ok(self.col.find_one(doc! { "_id": id.to_bson()? }).await?)
    }
}
