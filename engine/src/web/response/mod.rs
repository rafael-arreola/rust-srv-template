pub mod envelope;
pub mod file;

use opentelemetry::trace::TraceContextExt;
use tracing_opentelemetry::OpenTelemetrySpanExt;

pub use self::envelope::ApiResponse;
pub use self::file::FileResponse;

pub(super) fn active_trace_id() -> Option<String> {
    let context = tracing::Span::current().context();
    let span = context.span();
    let span_context = span.span_context();
    span_context.is_valid().then(|| format!("{:032x}", span_context.trace_id()))
}
