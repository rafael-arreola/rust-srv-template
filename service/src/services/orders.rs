use engine::{AppError, AppResult, UtcDateTime};

use crate::models::{Order, OrderId, OrderItem, UserId};
use crate::stores::{OrderStore, PlaceOutcome};

#[derive(Clone)]
pub struct OrderService {
    store: OrderStore,
}

impl OrderService {
    /// Inicializa el servicio de órdenes.
    ///
    /// # Parámetros
    /// - `store`: almacén `OrderStore` inyectado.
    ///
    /// # Retorno
    /// Devuelve una instancia de `OrderService`.
    pub fn new(store: OrderStore) -> Self {
        Self { store }
    }

    /// Crea una orden de forma idempotente o reutiliza la existente si el request coincide.
    ///
    /// # Parámetros
    /// - `user_id`: identificador `UserId` propietario de la orden.
    /// - `idempotency_key`: llave de idempotencia del cliente.
    /// - `items`: líneas `OrderItem` incluidas en la orden.
    ///
    /// # Retorno
    /// Devuelve la `Order` recién creada o la previamente registrada cuando se trata de un reintento idéntico.
    ///
    /// # Errores
    /// Retorna `AppError::invalid` si la orden incumple invariantes o `AppError::already_exists` si `idempotency_key` fue reutilizada con artículos distintos.
    #[tracing::instrument(skip_all, fields(%user_id))]
    pub async fn place(
        &self,
        user_id: UserId,
        idempotency_key: String,
        items: Vec<OrderItem>,
    ) -> AppResult<Order> {
        let order = Order::new(user_id, idempotency_key, items, UtcDateTime::now())?;

        match self.store.insert_idempotent(&order).await? {
            PlaceOutcome::Inserted => {
                tracing::info!(order_id = %order.id, "Order created successfully");
                Ok(order)
            }
            PlaceOutcome::AlreadyPlaced(existing) if existing.is_same_request(&order) => {
                tracing::info!(order_id = %existing.id, "Idempotent replay: order already placed");
                Ok(existing)
            }
            PlaceOutcome::AlreadyPlaced(existing) => Err(AppError::already_exists(
                "Order",
                "idempotency_key was already used for a different purchase",
            )
            .with_internal(format!(
                "idempotency_key reused with different items; existing order {}",
                existing.id
            ))),
        }
    }

    /// Obtiene una orden por su identificador.
    ///
    /// # Parámetros
    /// - `id`: identificador `OrderId` de la orden.
    ///
    /// # Retorno
    /// Devuelve la entidad `Order` encontrada.
    ///
    /// # Errores
    /// Retorna `AppError::not_found` si no existe ninguna orden con ese `id`, o propaga fallos del almacén.
    #[tracing::instrument(skip_all, fields(%id))]
    pub async fn get_by_id(&self, id: &OrderId) -> AppResult<Order> {
        self.store.find_by_id(id).await?.ok_or_else(|| AppError::not_found("Order", id.as_str()))
    }
}
