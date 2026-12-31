use std::time::{Duration, Instant};

use axum::{
    body::Body,
    extract::{Request, State},
    http::HeaderMap,
    middleware::Next,
    response::IntoResponse,
};
#[cfg(feature = "gcp-trace")]
use opentelemetry::{
    Context as OtelContext,
    propagation::Extractor,
    trace::{
        FutureExt as OtelFutureExt, SpanContext, SpanId, TraceContextExt, TraceFlags, TraceId,
        TraceState,
    },
};
use tracing::Instrument;
#[cfg(feature = "gcp-trace")]
use tracing_opentelemetry::OpenTelemetrySpanExt;

use crate::error::AppError;
use crate::telemetry::{TraceContext, generate_span_id, generate_trace_id, scope_trace};

/// Abre el span `http.request`, propaga contexto remoto (W3C `traceparent` o GCP
/// `x-cloud-trace-context`) y emite access log con `http.status_code` y `latency_ms` salvo en `/healthz`.
pub(super) async fn trace_context(req: Request<Body>, next: Next) -> axum::http::Response<Body> {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let started = Instant::now();
    let fallback_trace = extract_or_generate_trace(req.headers());

    let span = tracing::info_span!(
        "http.request",
        http.method = %method,
        http.target = %path,
    );

    #[cfg(feature = "gcp-trace")]
    let response = {
        if let Some(remote_context) = extract_remote_context(req.headers())
            && let Err(e) = span.set_parent(remote_context)
        {
            tracing::debug!("Failed to attach remote trace context: {e}");
        }

        let otel_context = span.context();
        scope_trace(
            fallback_trace,
            async move {
                let response = next.run(req).await;
                log_request_completed(&method, &path, response.status().as_u16(), started);
                response
            }
            .with_context(otel_context),
        )
        .instrument(span)
        .await
    };

    #[cfg(not(feature = "gcp-trace"))]
    let response = scope_trace(fallback_trace, async move {
        let response = next.run(req).await;
        log_request_completed(&method, &path, response.status().as_u16(), started);
        response
    })
    .instrument(span)
    .await;

    response
}

fn log_request_completed(
    method: &axum::http::Method,
    path: &str,
    status_code: u16,
    started: Instant,
) {
    if path != "/healthz" {
        let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        tracing::info!(
            http.method = %method,
            http.target = %path,
            http.status_code = status_code,
            latency_ms,
            "HTTP request completed"
        );
    }
}

/// Corta la petición con `504 TIMEOUT` cuando supera el presupuesto `budget`.
pub(super) async fn request_timeout(
    State(budget): State<Duration>,
    req: Request<Body>,
    next: Next,
) -> axum::http::Response<Body> {
    let method = req.method().clone();
    let path = req.uri().path().to_string();

    match tokio::time::timeout(budget, next.run(req)).await {
        Ok(response) => response,
        Err(_) => AppError::timeout(format!("{method} {path} exceeded {budget:?} timeout"))
            .into_response(),
    }
}

fn is_valid_nonzero_hex(value: &str, expected_len: usize) -> bool {
    value.len() == expected_len
        && value.bytes().all(|b| b.is_ascii_hexdigit())
        && value.bytes().any(|b| b != b'0')
}

fn parse_traceparent(headers: &HeaderMap) -> Option<TraceContext> {
    let raw = headers.get("traceparent")?.to_str().ok()?.trim();
    let mut parts = raw.split('-');
    let version = parts.next()?;
    let trace_id = parts.next()?;
    let parent_id = parts.next()?;
    let flags = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if version.len() != 2
        || !version.bytes().all(|b| b.is_ascii_hexdigit())
        || version.eq_ignore_ascii_case("ff")
    {
        return None;
    }
    if !is_valid_nonzero_hex(trace_id, 32) || !is_valid_nonzero_hex(parent_id, 16) {
        return None;
    }
    if flags.len() != 2 {
        return None;
    }
    let flags_byte = u8::from_str_radix(flags, 16).ok()?;
    Some(TraceContext {
        trace_id: trace_id.to_ascii_lowercase(),
        span_id: generate_span_id(),
        sampled: (flags_byte & 0x01) != 0,
    })
}

fn parse_cloud_trace_header(headers: &HeaderMap) -> Option<TraceContext> {
    let raw = headers.get("x-cloud-trace-context")?.to_str().ok()?.trim();
    let (trace_id, rest) = raw.split_once('/')?;
    if !is_valid_nonzero_hex(trace_id, 32) {
        return None;
    }
    let mut options = rest.split(';');
    let span_id_decimal: u64 = options.next()?.parse().ok()?;
    if span_id_decimal == 0 {
        return None;
    }
    let sampled = options.any(|opt| opt.trim() == "o=1");
    Some(TraceContext {
        trace_id: trace_id.to_ascii_lowercase(),
        span_id: format!("{span_id_decimal:016x}"),
        sampled,
    })
}

fn extract_or_generate_trace(headers: &HeaderMap) -> TraceContext {
    parse_traceparent(headers).or_else(|| parse_cloud_trace_header(headers)).unwrap_or_else(|| {
        TraceContext { trace_id: generate_trace_id(), span_id: generate_span_id(), sampled: false }
    })
}

#[cfg(feature = "gcp-trace")]
struct HeaderExtractor<'a>(&'a HeaderMap);

#[cfg(feature = "gcp-trace")]
impl Extractor for HeaderExtractor<'_> {
    fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).and_then(|value| value.to_str().ok())
    }

    fn keys(&self) -> Vec<&str> {
        self.0.keys().map(|key| key.as_str()).collect()
    }
}

#[cfg(feature = "gcp-trace")]
fn extract_remote_context(headers: &HeaderMap) -> Option<OtelContext> {
    let context = opentelemetry::global::get_text_map_propagator(|propagator| {
        propagator.extract(&HeaderExtractor(headers))
    });

    if context.span().span_context().is_valid() {
        return Some(context);
    }

    parse_cloud_trace_context(headers)
}

#[cfg(feature = "gcp-trace")]
fn parse_cloud_trace_context(headers: &HeaderMap) -> Option<OtelContext> {
    let value = headers.get("x-cloud-trace-context")?.to_str().ok()?;

    let (trace_id_hex, rest) = value.split_once('/')?;
    let mut options = rest.split(';');
    let span_id_decimal = options.next()?;
    let sampled = options.any(|option| option.trim() == "o=1");

    let trace_id = TraceId::from_hex(trace_id_hex).ok()?;
    let span_id_number: u64 = span_id_decimal.parse().ok()?;
    if trace_id == TraceId::INVALID || span_id_number == 0 {
        return None;
    }

    let flags = if sampled { TraceFlags::SAMPLED } else { TraceFlags::default() };
    let span_context = SpanContext::new(
        trace_id,
        SpanId::from_bytes(span_id_number.to_be_bytes()),
        flags,
        true,
        TraceState::default(),
    );

    Some(OtelContext::new().with_remote_span_context(span_context))
}
