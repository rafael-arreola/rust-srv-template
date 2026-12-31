use std::collections::BTreeMap;

use axum::{
    Json,
    extract::{FromRequest, FromRequestParts, Path, Query, Request},
    http::{StatusCode, request::Parts},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use validator::{Validate, ValidationErrors, ValidationErrorsKind};

use crate::error::AppError;

/// Extractor JSON que exige `Content-Type: application/json`, deserializa `T` y ejecuta
/// `validator::Validate`, traduciendo cualquier rechazo al sobre uniforme `AppError`.
#[derive(Debug, Clone, Copy, Default)]
pub struct ValidatedBody<T>(pub T);

impl<T, S> FromRequest<S> for ValidatedBody<T>
where
    T: DeserializeOwned + Validate,
    S: Send + Sync,
{
    type Rejection = AppError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let Json(value) = Json::<T>::from_request(req, state)
            .await
            .map_err(|e| body_rejection(e.status(), e.body_text()))?;
        value.validate().map_err(|errs| validation_rejection("body", &errs))?;
        Ok(Self(value))
    }
}

/// Parámetros estándar de paginación (`page >= 1`, `1 <= limit <= 100`).
///
/// Extraer junto a un segundo `ValidatedQuery<MiFiltro>` en lugar de usar `#[serde(flatten)]`,
/// porque `serde_urlencoded` falla al deserializar campos numéricos aplanados.
#[derive(Debug, Clone, Deserialize, Serialize, Validate)]
pub struct PaginationQuery {
    #[validate(range(min = 1, message = "Page must be greater than or equal to 1"))]
    pub page: Option<u32>,

    #[validate(range(min = 1, max = 100, message = "Limit must be between 1 and 100"))]
    pub limit: Option<u32>,
}

impl PaginationQuery {
    /// Devuelve la página solicitada (`1` por defecto).
    pub fn page(&self) -> u32 {
        self.page.unwrap_or(1).max(1)
    }

    /// Devuelve el límite por página acotado al rango `1..=100` (`20` por defecto).
    pub fn limit(&self) -> u32 {
        self.limit.unwrap_or(20).clamp(1, 100)
    }

    /// Calcula el desplazamiento `(page - 1) * limit` con aritmética saturada.
    pub fn skip(&self) -> u64 {
        u64::from(self.page().saturating_sub(1)).saturating_mul(u64::from(self.limit()))
    }
}

impl Default for PaginationQuery {
    fn default() -> Self {
        Self { page: Some(1), limit: Some(20) }
    }
}

/// Extractor de query string que deserializa `T` y ejecuta `validator::Validate`, respondiendo `400`
/// dentro del sobre uniforme ante errores.
#[derive(Debug, Clone, Copy, Default)]
pub struct ValidatedQuery<T>(pub T);

impl<T, S> FromRequestParts<S> for ValidatedQuery<T>
where
    T: DeserializeOwned + Validate,
    S: Send + Sync,
{
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let Query(value) = Query::<T>::from_request_parts(parts, state)
            .await
            .map_err(|e| AppError::invalid("query", e.to_string()))?;

        value.validate().map_err(|errs| validation_rejection("query", &errs))?;

        Ok(ValidatedQuery(value))
    }
}

/// Extractor de segmento de ruta `{id}` que devuelve `400 INVALID_INPUT` dentro del sobre uniforme
/// si no puede parsearse a `T`.
#[derive(Debug, Clone, Copy, Default)]
pub struct PathParam<T>(pub T);

impl<T, S> FromRequestParts<S> for PathParam<T>
where
    T: DeserializeOwned + Send,
    S: Send + Sync,
{
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let Path(value) = Path::<T>::from_request_parts(parts, state).await.map_err(|e| {
            if e.status().is_server_error() {
                AppError::internal(format!("path extraction failed: {e}"))
            } else {
                AppError::invalid("path", e.body_text())
            }
        })?;

        Ok(PathParam(value))
    }
}

fn body_rejection(status: StatusCode, detail: String) -> AppError {
    match status {
        StatusCode::PAYLOAD_TOO_LARGE => AppError::censored(
            status,
            "PAYLOAD_TOO_LARGE",
            "The request body exceeds the maximum allowed size.",
            detail,
        ),
        StatusCode::UNSUPPORTED_MEDIA_TYPE => AppError::censored(
            status,
            "UNSUPPORTED_MEDIA_TYPE",
            "The request Content-Type is not supported.",
            detail,
        ),
        StatusCode::UNPROCESSABLE_ENTITY => {
            AppError::censored(status, "INVALID_INPUT", format!("Invalid body: {detail}"), detail)
        }
        status if status.is_server_error() => {
            AppError::internal(format!("body extraction failed: {detail}"))
        }
        _ => AppError::invalid("body", detail),
    }
}

fn validation_rejection(source: &'static str, errors: &ValidationErrors) -> AppError {
    let mut fields = BTreeMap::new();
    collect_validation_errors("", errors, &mut fields);

    AppError::invalid(source, "validation failed")
        .with_public(format!("Invalid {source}: one or more fields failed validation"))
        .with_details(fields)
}

fn collect_validation_errors(
    prefix: &str,
    errors: &ValidationErrors,
    out: &mut BTreeMap<String, Vec<String>>,
) {
    for (field, kind) in errors.errors() {
        let path = if prefix.is_empty() { field.to_string() } else { format!("{prefix}.{field}") };
        match kind {
            ValidationErrorsKind::Field(field_errs) => {
                let msgs = field_errs
                    .iter()
                    .map(|err| {
                        err.message
                            .as_ref()
                            .map(ToString::to_string)
                            .unwrap_or_else(|| format!("failed '{}' validation", err.code))
                    })
                    .collect();
                out.insert(path, msgs);
            }
            ValidationErrorsKind::Struct(nested) => {
                collect_validation_errors(&path, nested, out);
            }
            ValidationErrorsKind::List(list) => {
                for (index, nested) in list {
                    collect_validation_errors(&format!("{path}[{index}]"), nested, out);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use axum::Router;
    use axum::body::{Body, to_bytes};
    use axum::http::{Request, StatusCode, header};
    use axum::response::Response;
    use axum::routing::post;
    use serde::{Deserialize, Serialize};
    use tower::ServiceExt;
    use validator::Validate;

    use super::{PaginationQuery, ValidatedBody};
    use crate::web::ApiResponse;
    use crate::{QueryResult, UtcDateTime};

    #[derive(Debug, Deserialize, Validate)]
    struct Probe {
        #[validate(length(min = 2, message = "name too short"))]
        name: String,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Validate)]
    struct DirectEntity {
        id: String,
        #[validate(length(min = 2, message = "name too short"))]
        name: String,
        #[serde(default)]
        created_at: UtcDateTime,
    }

    #[derive(Debug, Deserialize)]
    struct Envelope<T> {
        data: Option<T>,
        code: Option<String>,
        cause: Option<String>,
        details: Option<BTreeMap<String, Vec<String>>>,
    }

    fn app() -> Router {
        Router::new()
            .route("/probe", post(|ValidatedBody(p): ValidatedBody<Probe>| async { p.name }))
            .route(
                "/entities",
                post(|ValidatedBody(entity): ValidatedBody<DirectEntity>| async move {
                    ApiResponse::created(entity)
                }),
            )
    }

    async fn call(content_type: Option<&str>, body: &'static str) -> Response {
        let mut request = Request::post("/probe");
        if let Some(content_type) = content_type {
            request = request.header(header::CONTENT_TYPE, content_type);
        }
        let request = request.body(Body::from(body)).expect("request");
        app().oneshot(request).await.expect("infallible")
    }

    async fn error_envelope(response: Response) -> Envelope<()> {
        let bytes = to_bytes(response.into_body(), usize::MAX).await.expect("readable body");
        serde_json::from_slice::<Envelope<()>>(&bytes).expect("envelope")
    }

    #[tokio::test]
    async fn validates_and_populates_structured_error_details() {
        let ok = call(Some("application/json"), r#"{"name":"Ana"}"#).await;
        assert_eq!(ok.status(), StatusCode::OK);

        let invalid = call(Some("application/json"), r#"{"name":"A"}"#).await;
        assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
        let err = error_envelope(invalid).await;
        assert_eq!(err.code.as_deref(), Some("INVALID_INPUT"));
        assert!(err.cause.as_deref().is_some_and(|c| c.contains("failed validation")));
        assert_eq!(
            err.details.and_then(|mut d| d.remove("name")),
            Some(vec!["name too short".to_string()])
        );

        let wrong_type = call(Some("application/json"), r#"{"name":7}"#).await;
        assert_eq!(wrong_type.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(error_envelope(wrong_type).await.code.as_deref(), Some("INVALID_INPUT"));

        let no_ct = call(None, r#"{"name":"Ana"}"#).await;
        assert_eq!(no_ct.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert_eq!(error_envelope(no_ct).await.code.as_deref(), Some("UNSUPPORTED_MEDIA_TYPE"));
    }

    #[tokio::test]
    async fn json_roundtrips_directly_into_validated_entity() {
        let req = Request::post("/entities")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"id":"1001","name":"Teclado"}"#))
            .expect("req");

        let res = app().oneshot(req).await.expect("ok");
        assert_eq!(res.status(), StatusCode::CREATED);
        let bytes = to_bytes(res.into_body(), usize::MAX).await.expect("bytes");
        let decoded: Envelope<DirectEntity> = serde_json::from_slice(&bytes).expect("json res");
        assert!(decoded.code.is_none() && decoded.cause.is_none());
        let entity = decoded.data.expect("entity data");
        assert_eq!((entity.id.as_str(), entity.name.as_str()), ("1001", "Teclado"));

        let res_400 = app()
            .oneshot(
                Request::post("/entities")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"id":"1001","name":"A"}"#))
                    .expect("req"),
            )
            .await
            .expect("ok");
        assert_eq!(res_400.status(), StatusCode::BAD_REQUEST);
        let env_400: Envelope<DirectEntity> =
            serde_json::from_slice(&to_bytes(res_400.into_body(), usize::MAX).await.expect("b"))
                .expect("json err");
        assert_eq!(env_400.code.as_deref(), Some("INVALID_INPUT"));
        assert!(env_400.cause.is_some());
        assert!(env_400.details.is_some_and(|d| d.contains_key("name")));
    }

    #[test]
    fn pagination_clamps_and_avoids_overflow() {
        let q = PaginationQuery { page: None, limit: None };
        assert_eq!((q.page(), q.limit(), q.skip()), (1, 20, 0));

        let huge = PaginationQuery { page: Some(u32::MAX), limit: Some(500) };
        assert_eq!(huge.limit(), 100);
        assert_eq!(huge.skip(), u64::from(u32::MAX - 1) * 100);

        let page = QueryResult::new(vec![1, 2], 21);
        assert_eq!(serde_json::to_string(&page).expect("json"), r#"{"items":[1,2],"total":21}"#);
    }
}
