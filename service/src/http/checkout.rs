use engine::AppResult;
use engine::web::{ApiResponse, Router, State, ValidatedBody, post};
use serde::{Deserialize, Serialize};
use validator::Validate;

use crate::bootstrap::AppContext;
use crate::models::{Money, Order, OrderId, OrderItem, OrderStatus, UserId};
use crate::services::CheckoutService;

// ── FORM REQUESTS & JSON RESOURCES ────────────────────────────────────────

// `Serialize` es requerido por `validator` al validar `length` sobre `Vec<CheckoutItemRequest>`.
#[derive(Debug, Serialize, Deserialize, Validate)]
struct CheckoutItemRequest {
    #[validate(length(min = 1, message = "Item name is required"))]
    name: String,

    #[validate(range(min = 1, message = "Quantity must be at least 1"))]
    quantity: u32,

    unit_price: Money,
}

#[derive(Debug, Deserialize, Validate)]
struct CheckoutRequest {
    user_id: UserId,

    #[validate(length(min = 1, max = 128, message = "idempotency_key must be 1-128 characters"))]
    idempotency_key: String,

    #[validate(length(min = 1, message = "At least one item is required"), nested)]
    items: Vec<CheckoutItemRequest>,
}

#[derive(Debug, Clone, Serialize)]
struct CheckoutResource {
    order_id: OrderId,
    user_id: UserId,
    total: Money,
    items_count: usize,
    status: OrderStatus,
}

impl From<Order> for CheckoutResource {
    fn from(order: Order) -> Self {
        let items_count = order.items.len();
        Self {
            order_id: order.id,
            user_id: order.user_id,
            total: order.total,
            items_count,
            status: order.status,
        }
    }
}

// ── CONTROLADOR HTTP (Solo invoca CheckoutService inyectado vía State) ────

/// Registra las rutas HTTP del flujo de checkout.
///
/// # Retorno
/// Devuelve un `Router<AppContext>` con el endpoint de ejecución de checkout.
pub fn routes() -> Router<AppContext> {
    Router::new().route("/", post(execute_checkout))
}

/// Ejecuta un checkout transformando los artículos validados en `OrderItem`.
///
/// # Parámetros
/// - `req`: carga JSON con `user_id`, `idempotency_key` y `items`.
///
/// # Retorno
/// Devuelve `201 CREATED` con `ApiResponse<CheckoutResource>`.
///
/// # Errores
/// Retorna `AppError::invalid` (`400`), `AppError::business_rule` (`422`) o `AppError::already_exists` (`409`) ante conflictos de idempotencia.
#[tracing::instrument(skip_all)]
async fn execute_checkout(
    State(checkout): State<CheckoutService>,
    ValidatedBody(req): ValidatedBody<CheckoutRequest>,
) -> AppResult<ApiResponse<CheckoutResource>> {
    let items = req
        .items
        .into_iter()
        .map(|item| OrderItem::new(item.name, item.quantity, item.unit_price))
        .collect::<AppResult<Vec<_>>>()?;

    let order = checkout.execute(req.user_id, req.idempotency_key, items).await?;
    Ok(ApiResponse::created(CheckoutResource::from(order)))
}
