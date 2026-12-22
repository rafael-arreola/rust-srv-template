use engine::web::{ApiResponse, PathParam, Router, State, get};
use engine::{AppResult, UtcDateTime};
use serde::Serialize;

use crate::bootstrap::AppContext;
use crate::models::{Money, Order, OrderId, OrderItem, OrderStatus, UserId};
use crate::services::OrderService;

// ── JSON RESOURCES ────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
struct OrderItemResource {
    name: String,
    quantity: u32,
    unit_price: Money,
    total: Money,
}

impl From<OrderItem> for OrderItemResource {
    fn from(item: OrderItem) -> Self {
        Self {
            name: item.name,
            quantity: item.quantity,
            unit_price: item.unit_price,
            total: item.line_total,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
struct OrderResource {
    id: OrderId,
    user_id: UserId,
    items: Vec<OrderItemResource>,
    total: Money,
    status: OrderStatus,
    created_at: UtcDateTime,
}

impl From<Order> for OrderResource {
    fn from(order: Order) -> Self {
        Self {
            id: order.id,
            user_id: order.user_id,
            items: order.items.into_iter().map(OrderItemResource::from).collect(),
            total: order.total,
            status: order.status,
            created_at: order.created_at,
        }
    }
}

// ── CONTROLADOR HTTP (Solo invoca OrderService inyectado vía State) ───────

/// Registra las rutas HTTP del dominio de órdenes.
///
/// # Retorno
/// Devuelve un `Router<AppContext>` con la consulta individual por identificador.
pub fn routes() -> Router<AppContext> {
    Router::new().route("/{id}", get(get_order))
}

/// Obtiene el detalle de una orden proyectada en `OrderResource`.
///
/// # Parámetros
/// - `id`: identificador `OrderId` tomado de la ruta `{id}`.
///
/// # Retorno
/// Devuelve `200 OK` con `ApiResponse<OrderResource>`.
///
/// # Errores
/// Retorna `AppError::not_found` (`404`) si la orden no existe.
#[tracing::instrument(skip_all)]
async fn get_order(
    State(orders): State<OrderService>,
    PathParam(id): PathParam<OrderId>,
) -> AppResult<ApiResponse<OrderResource>> {
    let order = orders.get_by_id(&id).await?;
    Ok(ApiResponse::ok(OrderResource::from(order)))
}
