use engine::{AppError, AppResult, StatusCode, TraceExt};

use crate::clients::CarrierClient;
use crate::models::{Order, OrderItem, UserId};
use crate::services::orders::OrderService;
use crate::services::users::UserService;

/// Servicio agregador: recibe otros servicios y clientes externos por inyección de dependencias.
#[derive(Clone)]
pub struct CheckoutService {
    users: UserService,
    orders: OrderService,
    carrier: Option<CarrierClient>,
}

impl CheckoutService {
    /// Inicializa el servicio orquestador de checkout.
    ///
    /// # Parámetros
    /// - `users`: servicio `UserService` para validar al comprador.
    /// - `orders`: servicio `OrderService` para persistir la orden.
    /// - `carrier`: cliente opcional `CarrierClient` para integraciones de envío.
    ///
    /// # Retorno
    /// Devuelve una instancia de `CheckoutService`.
    pub fn new(users: UserService, orders: OrderService, carrier: Option<CarrierClient>) -> Self {
        Self { users, orders, carrier }
    }

    /// Ejecuta el flujo de checkout verificando que el usuario esté activo antes de registrar la orden.
    ///
    /// # Parámetros
    /// - `user_id`: identificador `UserId` del usuario que compra.
    /// - `idempotency_key`: llave de idempotencia de la operación.
    /// - `items`: artículos `OrderItem` a incluir en la orden.
    ///
    /// # Retorno
    /// Devuelve la `Order` creada o recuperada por idempotencia.
    ///
    /// # Errores
    /// Retorna `AppError::business_rule` si `user_id` no corresponde a un usuario activo, o propaga errores de `OrderService::place`.
    #[tracing::instrument(skip_all, fields(%user_id))]
    pub async fn execute(
        &self,
        user_id: UserId,
        idempotency_key: String,
        items: Vec<OrderItem>,
    ) -> AppResult<Order> {
        let user = self
            .users
            .find_active(&user_id)
            .await
            .map_err(|err| {
                if err.status_code() == StatusCode::NOT_FOUND {
                    AppError::business_rule("user_id does not reference an active user")
                        .with_internal(err.internal_detail())
                } else {
                    err
                }
            })
            .trace("Error verificando usuario para checkout")?;

        let order = self
            .orders
            .place(user.id, idempotency_key, items)
            .await
            .trace("Fallo creando la orden durante el proceso de checkout")?;

        tracing::info!(
            order_id = %order.id,
            user_id = %order.user_id,
            total_minor_units = order.total.amount(),
            currency = %order.total.currency(),
            carrier_configured = self.carrier.is_some(),
            "Checkout completed successfully"
        );

        Ok(order)
    }
}
