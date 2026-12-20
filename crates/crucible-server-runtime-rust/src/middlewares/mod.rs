//! Native transport middleware and completion observers.
mod metrics;
mod service_log;
pub use metrics::{Metrics, Recorder, RequestRecord};
pub use service_log::{Fields, LogPolicy, LogRecord, LogSink, ServiceLog, TracingSink};

// JSON-RPC can carry a framework fault in a successful HTTP envelope.
fn response_class(response: &crate::Response) -> &'static str {
    if response
        .extensions()
        .get::<crate::protocol::SerializationFailure>()
        .is_some()
    {
        return "fault";
    }
    match response.status().as_u16() {
        0..400 => "success",
        400..500 => "error",
        _ => "fault",
    }
}
