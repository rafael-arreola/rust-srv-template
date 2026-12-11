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
    pub fn new(users: UserService, orders: OrderService, carrier: Option<CarrierClient>) -> Self {
        Self { users, orders, carrier }
    }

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
