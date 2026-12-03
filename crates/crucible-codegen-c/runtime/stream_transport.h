#ifndef CRUCIBLE_GENERATED_STREAM_TRANSPORT_H
#define CRUCIBLE_GENERATED_STREAM_TRANSPORT_H
#include "http.h"

typedef struct crucible_generated_curl_stream crucible_generated_curl_stream;

/* The response headers and chunks borrow the transfer. A zero-length chunk
 * means clean EOF. Consume each chunk before reading the next one. */
crucible_generated_status crucible_generated_curl_stream_open(
    const crucible_generated_request *, const crucible_generated_scope *,
    crucible_generated_curl_stream **, crucible_generated_response *, crucible_generated_error *);
crucible_generated_status crucible_generated_curl_stream_read(
    crucible_generated_curl_stream *, crucible_generated_blob *, crucible_generated_error *);
void crucible_generated_curl_stream_free(crucible_generated_curl_stream *);
#endif
