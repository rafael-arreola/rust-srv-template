use engine::{AppError, AppResult, HttpClient};
use serde::{Deserialize, Serialize};

use crate::models::{Country, Kilograms};

#[derive(Serialize)]
struct ShipmentRequest<'a> {
    destination_country: &'static str,
    destination_address: &'a str,
    recipient_name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    recipient_phone: Option<&'a str>,
    package_weight_kg: f64,
}

#[derive(Deserialize)]
struct ShipmentWireResponse {
    tracking_number: String,
    carrier_status: String,
    estimated_delivery: Option<String>,
}

/// Ticket de envío devuelto al dominio sin filtrar el contrato JSON remoto del proveedor.
#[derive(Debug, Clone)]
pub struct ShipmentTicket {
    pub tracking_number: String,
    pub carrier_status: String,
    pub estimated_delivery: Option<String>,
}

#[derive(Clone)]
pub struct CarrierClient {
    client: HttpClient,
    base_url: String,
    api_key: String,
}

impl CarrierClient {
    /// Inicializa el cliente HTTP del proveedor externo reutilizando el `HttpClient` compartido.
    ///
    /// # Parámetros
    /// - `client`: instancia configurada de `HttpClient` (con `USER_AGENT` y timeouts).
    /// - `base_url`: URL base del API del carrier (sin exigir barra final).
    /// - `api_key`: credencial Bearer para autenticar las peticiones salientes.
    ///
    /// # Retorno
    /// Devuelve una instancia lista de `CarrierClient`.
    ///
    /// # Errores
    /// Retorna `AppError::internal` si `api_key` está vacía.
    pub fn new(
        client: HttpClient,
        base_url: impl Into<String>,
        api_key: String,
    ) -> AppResult<Self> {
        if api_key.trim().is_empty() {
            return Err(AppError::internal("Carrier API key is empty"));
        }
        Ok(Self { client, base_url: base_url.into().trim_end_matches('/').to_string(), api_key })
    }

    /// Solicita la creación de un envío en el API externo del carrier.
    ///
    /// # Parámetros
    /// - `destination_country`: país destino (`Country`).
    /// - `destination_address`: dirección de entrega.
    /// - `recipient_name`: nombre del destinatario.
    /// - `recipient_phone`: teléfono opcional del destinatario.
    /// - `package_weight`: peso del paquete en kilogramos (`Kilograms`).
    ///
    /// # Retorno
    /// Devuelve `ShipmentTicket` con número de rastreo, estatus y entrega estimada opcional.
    ///
    /// # Errores
    /// Retorna `AppError::timeout` (`504`) si vence el tiempo límite o `AppError::external_service` (`502`) si falla el transporte, el HTTP no es `2xx` o el cuerpo no coincide con el esquema esperado.
    #[tracing::instrument(skip_all)]
    pub async fn create_shipment(
        &self,
        destination_country: Country,
        destination_address: &str,
        recipient_name: &str,
        recipient_phone: Option<&str>,
        package_weight: Kilograms,
    ) -> AppResult<ShipmentTicket> {
        let url = format!("{}/v1/shipments", self.base_url);
        let payload = ShipmentRequest {
            destination_country: match destination_country {
                Country::Mx => "MEX",
                Country::Co => "COL",
                Country::Pe => "PER",
                Country::Cl => "CHL",
            },
            destination_address,
            recipient_name,
            recipient_phone,
            package_weight_kg: package_weight.value(),
        };

        let response = self
            .client
            .post(&url)
            .bearer_auth(&self.api_key)
            .json(&payload)
            .send()
            .await
            .map_err(|e| engine::net::map_client_error("Carrier", e))?;

        let status = response.status();
        if !status.is_success() {
            let detail = match response.bytes().await {
                Ok(body) => format!("HTTP {status}, error body of {} bytes", body.len()),
                Err(e) => format!("HTTP {status}, error body unreadable: {e}"),
            };
            return Err(AppError::external_service("Carrier", detail));
        }

        let wire = response.json::<ShipmentWireResponse>().await.map_err(|_| {
            AppError::external_service("Carrier", "response body does not match carrier schema")
        })?;

        Ok(ShipmentTicket {
            tracking_number: wire.tracking_number,
            carrier_status: wire.carrier_status,
            estimated_delivery: wire.estimated_delivery,
        })
    }
}
