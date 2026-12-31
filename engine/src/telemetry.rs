use std::collections::hash_map::RandomState;
use std::fmt;
use std::future::Future;
use std::hash::BuildHasher;
use std::num::NonZeroU8;
#[cfg(feature = "gcp-trace")]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(feature = "gcp-trace")]
use opentelemetry::global;
#[cfg(feature = "gcp-trace")]
use opentelemetry::trace::{TraceContextExt as _, TracerProvider as _};
#[cfg(feature = "gcp-trace")]
use opentelemetry_gcloud_trace::GcpCloudTraceExporterBuilder;
#[cfg(feature = "gcp-trace")]
use opentelemetry_sdk::{
    Resource,
    propagation::TraceContextPropagator,
    trace::{SdkTracerProvider, Tracer},
};
use serde_json::{Map, Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::{
    Iso8601,
    iso8601::{Config as Iso8601Config, EncodedConfig, TimePrecision},
};
use tracing::{Event, Level, Subscriber};
#[cfg(feature = "gcp-trace")]
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::{FmtContext, FormatEvent, FormatFields, FormattedFields};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::{EnvFilter, Layer, layer::SubscriberExt};

use crate::error::{AppError, AppResult};

#[derive(Debug, Clone)]
pub(crate) struct TraceContext {
    pub trace_id: String,
    pub span_id: String,
    pub sampled: bool,
}

tokio::task_local! {
    static ACTIVE_TRACE: TraceContext;
}

pub(crate) async fn scope_trace<F: Future>(ctx: TraceContext, fut: F) -> F::Output {
    ACTIVE_TRACE.scope(ctx, fut).await
}

fn random_nonzero_u64() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let value = RandomState::new().hash_one(n);
    if value == 0 { 1 } else { value }
}

pub(crate) fn generate_trace_id() -> String {
    format!("{:016x}{:016x}", random_nonzero_u64(), random_nonzero_u64())
}

pub(crate) fn generate_span_id() -> String {
    format!("{:016x}", random_nonzero_u64())
}

pub(crate) fn current_trace() -> Option<TraceContext> {
    #[cfg(feature = "gcp-trace")]
    {
        let otel_context = opentelemetry::Context::current();
        let otel_span = otel_context.span();
        let span_context = otel_span.span_context();
        if span_context.is_valid() {
            return Some(TraceContext {
                trace_id: format!("{:032x}", span_context.trace_id()),
                span_id: format!("{:016x}", span_context.span_id()),
                sampled: span_context.is_sampled(),
            });
        }
    }

    ACTIVE_TRACE.try_with(Clone::clone).ok()
}

/// Guarda de ciclo de vida de telemetría.
///
/// Con la feature `gcp-trace` ejecuta el cierre ordenado del proveedor OpenTelemetry en `Drop` o al
/// invocar [`TracerGuard::shutdown`]; sin `gcp-trace` actúa como guarda sin costo.
pub struct TracerGuard {
    #[cfg(feature = "gcp-trace")]
    provider: SdkTracerProvider,
    #[cfg(feature = "gcp-trace")]
    closed: AtomicBool,
}

impl TracerGuard {
    /// Vacía y cierra el proveedor de trazas de forma idempotente.
    pub fn shutdown(&self) {
        #[cfg(feature = "gcp-trace")]
        if !self.closed.swap(true, Ordering::SeqCst)
            && let Err(e) = self.provider.shutdown()
        {
            eprintln!("Tracer provider shutdown failed: {e}");
        }
    }
}

impl Drop for TracerGuard {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Fachada fluida para configurar e iniciar telemetría (Cloud Logging / fmt local y, bajo feature
/// `gcp-trace`, exportador OpenTelemetry hacia Google Cloud Trace).
pub struct Telemetry<'a> {
    service_name: &'a str,
    service_version: Option<&'a str>,
    service_env: &'a str,
    project_id: &'a str,
    level: &'a str,
}

impl<'a> Telemetry<'a> {
    /// Crea la configuración base para `service_name` (`env = "DEV"`, `level = "info"`, sin `project_id`).
    pub fn new(service_name: &'a str) -> Self {
        Self {
            service_name,
            service_version: None,
            service_env: "DEV",
            project_id: "",
            level: "info",
        }
    }

    /// Define la versión del servicio reportada en los atributos de recurso (ej. `env!("CARGO_PKG_VERSION")`).
    #[must_use]
    pub fn version(mut self, service_version: &'a str) -> Self {
        self.service_version = Some(service_version);
        self
    }

    /// Define el entorno de despliegue reportado en los atributos del recurso OTEL.
    #[must_use]
    pub fn env(mut self, service_env: &'a str) -> Self {
        self.service_env = service_env;
        self
    }

    /// Define el ID de proyecto de Google Cloud para Cloud Logging estructurado y (con `gcp-trace`) Cloud Trace.
    #[must_use]
    pub fn project_id(mut self, project_id: &'a str) -> Self {
        self.project_id = project_id;
        self
    }

    /// Ajusta el nivel base de logs (`info`, `debug`, `warn`, `error`) manteniendo ruido bajo en crates HTTP.
    #[must_use]
    pub fn level(mut self, level: &'a str) -> Self {
        self.level = level;
        self
    }

    /// Inicializa el subscriber global de `tracing` y, si `gcp-trace` está habilitado, el exportador GCP.
    ///
    /// Si `project_id` está vacío o falla la conexión con GCP, degrada a logs `fmt` locales para no
    /// impedir el arranque en desarrollo.
    pub async fn init(self) -> AppResult<TracerGuard> {
        init_tracing(self).await
    }
}

fn build_log_layer<S>(
    use_cloud_logging: bool,
    project_id: &str,
    filter: EnvFilter,
) -> Box<dyn Layer<S> + Send + Sync>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    if use_cloud_logging {
        tracing_subscriber::fmt::layer()
            .event_format(CloudLoggingFormat::new(project_id))
            .fmt_fields(tracing_subscriber::fmt::format::JsonFields::new())
            .with_filter(filter)
            .boxed()
    } else {
        tracing_subscriber::fmt::layer().with_filter(filter).boxed()
    }
}

async fn init_tracing(cfg: Telemetry<'_>) -> AppResult<TracerGuard> {
    let noisy_crates = "h2=warn,hyper=warn,tokio_util=warn,tower_http=warn,axum=warn";
    let log_filter = EnvFilter::new(format!("{noisy_crates},{}", cfg.level));

    #[cfg(feature = "gcp-trace")]
    {
        global::set_text_map_propagator(TraceContextPropagator::new());
        let trace_filter = LevelFilter::INFO;

        let (tracer, provider, use_cloud_logging, fallback_reason) = match build_gcp_tracer(
            cfg.service_name,
            cfg.service_version,
            cfg.project_id,
            cfg.service_env,
        )
        .await
        {
            Ok((tracer, provider)) => (tracer, provider, true, None),
            Err(reason) => {
                let provider = SdkTracerProvider::builder().build();
                let tracer = provider.tracer(cfg.service_name.to_string());
                global::set_tracer_provider(provider.clone());
                (tracer, provider, false, Some(reason))
            }
        };

        let log_layer = build_log_layer(use_cloud_logging, cfg.project_id, log_filter);
        let subscriber = tracing_subscriber::registry()
            .with(tracing_opentelemetry::layer().with_tracer(tracer).with_filter(trace_filter))
            .with(log_layer);

        tracing::subscriber::set_global_default(subscriber)
            .map_err(|e| AppError::internal(format!("Setting default subscriber failed: {e}")))?;

        if let Some(reason) = fallback_reason {
            tracing::warn!(
                "GCP trace exporter unavailable ({reason}); falling back to local fmt logging"
            );
        }

        Ok(TracerGuard { provider, closed: AtomicBool::new(false) })
    }

    #[cfg(not(feature = "gcp-trace"))]
    {
        let _ = (cfg.service_name, cfg.service_version, cfg.service_env);
        let use_cloud_logging = !cfg.project_id.trim().is_empty();
        let log_layer = build_log_layer(use_cloud_logging, cfg.project_id, log_filter);
        let subscriber = tracing_subscriber::registry().with(log_layer);

        tracing::subscriber::set_global_default(subscriber)
            .map_err(|e| AppError::internal(format!("Setting default subscriber failed: {e}")))?;

        Ok(TracerGuard {})
    }
}

#[cfg(feature = "gcp-trace")]
async fn build_gcp_tracer(
    service_name: &str,
    service_version: Option<&str>,
    project_id: &str,
    service_env: &str,
) -> Result<(Tracer, SdkTracerProvider), String> {
    if project_id.is_empty() {
        return Err("PROJECT_ID is empty, skipping GCP tracer".to_string());
    }

    let mut attributes = vec![
        opentelemetry::KeyValue::new("service.name", service_name.to_string()),
        opentelemetry::KeyValue::new("deployment.environment", service_env.to_string()),
        opentelemetry::KeyValue::new("project.id", project_id.to_string()),
    ];
    if let Some(version) = service_version.map(str::trim).filter(|v| !v.is_empty()) {
        attributes.push(opentelemetry::KeyValue::new("service.version", version.to_string()));
    }

    let builder = GcpCloudTraceExporterBuilder::new(project_id.to_string())
        .with_resource(Resource::builder().with_attributes(attributes).build());

    let provider = builder
        .create_provider()
        .await
        .map_err(|e| format!("Failed to create tracer provider: {e}"))?;

    let tracer =
        builder.install(&provider).await.map_err(|e| format!("Failed to create tracer: {e}"))?;

    global::set_tracer_provider(provider.clone());
    Ok((tracer, provider))
}

/// Formateador JSON de `tracing` compatible con Google Cloud Logging y correlación de Cloud Trace.
pub struct CloudLoggingFormat {
    project_id: String,
}

const RFC3339_MICROS_CONFIG: EncodedConfig = Iso8601Config::DEFAULT
    .set_time_precision(TimePrecision::Second { decimal_digits: NonZeroU8::new(6) })
    .encode();
const RFC3339_MICROS: Iso8601<RFC3339_MICROS_CONFIG> = Iso8601;

impl CloudLoggingFormat {
    /// Crea el formateador asociando los logs al proyecto `project_id`.
    pub fn new(project_id: impl Into<String>) -> Self {
        Self { project_id: project_id.into() }
    }
}

impl<S, N> FormatEvent<S, N> for CloudLoggingFormat
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        context: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let metadata = event.metadata();
        let mut entry = Map::new();

        if let Some(scope) = context.event_scope() {
            for span in scope.from_root() {
                if let Some(formatted) = span.extensions().get::<FormattedFields<N>>()
                    && let Ok(Value::Object(fields)) = serde_json::from_str(formatted)
                {
                    entry.extend(fields);
                }
            }
        }

        event.record(&mut JsonVisitor(&mut entry));

        let timestamp =
            OffsetDateTime::now_utc().format(&RFC3339_MICROS).map_err(|_| fmt::Error)?;
        entry.insert("time".to_string(), Value::String(timestamp));
        entry.insert("severity".to_string(), Value::String(severity(metadata.level()).into()));
        entry.insert("target".to_string(), Value::String(metadata.target().to_string()));

        if let (Some(file), Some(line)) = (metadata.file(), metadata.line()) {
            entry.insert(
                "logging.googleapis.com/sourceLocation".to_string(),
                json!({ "file": file, "line": line.to_string() }),
            );
        }

        if let Some(trace) = current_trace() {
            if !self.project_id.is_empty() {
                entry.insert(
                    "logging.googleapis.com/trace".to_string(),
                    Value::String(format!(
                        "projects/{}/traces/{}",
                        self.project_id, trace.trace_id
                    )),
                );
            }
            entry.insert("logging.googleapis.com/trace_sampled".to_string(), trace.sampled.into());
            entry.insert("logging.googleapis.com/spanId".to_string(), Value::String(trace.span_id));
        }

        let line = serde_json::to_string(&Value::Object(entry)).map_err(|_| fmt::Error)?;
        writeln!(writer, "{line}")
    }
}

fn severity(level: &Level) -> &'static str {
    match *level {
        Level::TRACE | Level::DEBUG => "DEBUG",
        Level::INFO => "INFO",
        Level::WARN => "WARNING",
        Level::ERROR => "ERROR",
    }
}

struct JsonVisitor<'a>(&'a mut Map<String, Value>);

impl tracing::field::Visit for JsonVisitor<'_> {
    fn record_f64(&mut self, field: &tracing::field::Field, value: f64) {
        self.0.insert(field.name().to_string(), value.into());
    }

    fn record_i64(&mut self, field: &tracing::field::Field, value: i64) {
        self.0.insert(field.name().to_string(), value.into());
    }

    fn record_u64(&mut self, field: &tracing::field::Field, value: u64) {
        self.0.insert(field.name().to_string(), value.into());
    }

    fn record_bool(&mut self, field: &tracing::field::Field, value: bool) {
        self.0.insert(field.name().to_string(), value.into());
    }

    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        let parsed = if (value.starts_with('{') && value.ends_with('}'))
            || (value.starts_with('[') && value.ends_with(']'))
        {
            serde_json::from_str::<Value>(value).ok()
        } else {
            None
        };

        if let Some(json_value) = parsed {
            self.0.insert(field.name().to_string(), json_value);
            return;
        }

        self.0.insert(field.name().to_string(), value.into());
    }

    fn record_error(
        &mut self,
        field: &tracing::field::Field,
        value: &(dyn std::error::Error + 'static),
    ) {
        self.0.insert(field.name().to_string(), value.to_string().into());
    }

    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn fmt::Debug) {
        self.0.insert(field.name().to_string(), format!("{value:?}").into());
    }
}
