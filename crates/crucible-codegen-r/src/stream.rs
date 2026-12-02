use crucible_ir::ir::{ResponseMode, Service};

use crate::File;

pub(crate) const NATIVE_SYMBOLS: [&str; 3] = [
    "C_crucible_stream_open",
    "C_crucible_stream_poll",
    "C_crucible_stream_close",
];

pub(crate) const CONTRACT: &str = "Streaming methods return a stream with opening HTTP metadata in `stream$metadata`. Call `stream$next_item()` for each typed event. After body EOF, it returns `NULL` for a successful terminal or raises the decoded late error. Use `stream$close()` when you stop reading. The total timeout and cancellation apply throughout the stream. Set `max_stream_event_bytes` in `client_config()` to bound each frame and opening error body (default 1 MiB, minimum 256 bytes). Streams use the default HTTP transport and never replay after successful opening.";

pub(crate) fn supported(service: &Service) -> bool {
    service
        .operations
        .iter()
        .any(|op| op.response_mode == ResponseMode::ServerStream)
}

pub(crate) fn files() -> [File; 3] {
    [
        ("R/stream.R", include_str!("../runtime/stream.R")),
        ("src/stream.c", include_str!("../runtime/stream.c")),
        ("src/Makevars", include_str!("../runtime/Makevars")),
    ]
    .map(|(path, contents)| File {
        path: path.into(),
        contents: contents.into(),
    })
}

pub(crate) fn clock(source: &str) -> String {
    source.replace(
        "static const R_CallMethodDef methods[] = {",
        "extern SEXP crucible_stream_open(SEXP, SEXP, SEXP, SEXP, SEXP);\nextern SEXP crucible_stream_poll(SEXP);\nextern SEXP crucible_stream_close(SEXP);\n\nstatic const R_CallMethodDef methods[] = {",
    ).replace(
        "    {NULL, NULL, 0}",
        "    {\"crucible_stream_open\", (DL_FUNC) &crucible_stream_open, 5},\n    {\"crucible_stream_poll\", (DL_FUNC) &crucible_stream_poll, 1},\n    {\"crucible_stream_close\", (DL_FUNC) &crucible_stream_close, 1},\n    {NULL, NULL, 0}",
    )
}

pub(crate) fn config(source: &str) -> String {
    source.replace(
        "#' @return A validated settings list",
        "#' @param max_stream_event_bytes Maximum bytes per stream frame or opening error body (default 1 MiB).\n#' @return A validated settings list",
    ).replace(
        "middleware = list()) {",
        "middleware = list(), max_stream_event_bytes = 1048576L) {",
    ).replace(
        "  list(endpoint = endpoint",
        "  if (!is.numeric(max_stream_event_bytes) || length(max_stream_event_bytes) != 1L || !is.finite(max_stream_event_bytes) || max_stream_event_bytes < 256 || max_stream_event_bytes != trunc(max_stream_event_bytes)) stop('Invalid response stream byte limit', call. = FALSE)\n  list(max_stream_event_bytes = max_stream_event_bytes, endpoint = endpoint",
    )
}
