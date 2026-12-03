#define R_NO_REMAP
#include <R.h>
#include <Rinternals.h>
#include <curl/curl.h>
#include <stdlib.h>
#include <string.h>

#if LIBCURL_VERSION_NUM < 0x073600
#error "Crucible response streams require libcurl 7.54.0 or later"
#endif

/* One libcurl chunk is enough for a pull iterator. Pause the transfer before
 * retaining a second chunk, including when curl_easy_pause delivers it inline. */
typedef struct {
    CURL *easy;
    CURLM *multi;
    struct curl_slist *request_headers;
    unsigned char chunk[CURL_MAX_WRITE_SIZE];
    size_t chunk_size;
    unsigned char headers[65536];
    size_t header_size;
    int status;
    int headers_ready;
    int headers_read;
    int invalid_headers;
    int paused;
    int done;
    CURLcode result;
} stream;

static size_t receive_body(char *data, size_t size, size_t count, void *context) {
    stream *s = context;
    size_t length = size * count;
    if (length > sizeof(s->chunk)) return 0;
    if (s->chunk_size) {
        s->paused = 1;
        return CURL_WRITEFUNC_PAUSE;
    }
    memcpy(s->chunk, data, length);
    s->chunk_size = length;
    return length;
}

static size_t receive_header(char *line, size_t size, size_t count, void *context) {
    stream *s = context;
    size_t length = size * count;
    if (s->headers_ready) return length; /* trailing headers */
    if (length > 5 && memcmp(line, "HTTP/", 5) == 0) {
        const char *space = memchr(line, ' ', length);
        if (space && line + length - space >= 4 &&
            space[1] >= '0' && space[1] <= '9' && space[2] >= '0' && space[2] <= '9' &&
            space[3] >= '0' && space[3] <= '9') {
            s->status = (space[1] - '0') * 100 + (space[2] - '0') * 10 + (space[3] - '0');
            s->header_size = 0;
        }
    }
    if (length > sizeof(s->headers) - s->header_size) {
        s->invalid_headers = 1;
        return 0;
    }
    memcpy(s->headers + s->header_size, line, length);
    s->header_size += length;
    if (length == 2 && memcmp(line, "\r\n", 2) == 0)
        s->headers_ready = s->status >= 200 || s->status == 101;
    return length;
}

static void release(SEXP pointer) {
    stream *s = R_ExternalPtrAddr(pointer);
    if (!s) return;
    R_ClearExternalPtr(pointer);
    if (s->easy && s->multi) curl_multi_remove_handle(s->multi, s->easy);
    if (s->easy) curl_easy_cleanup(s->easy);
    if (s->multi) curl_multi_cleanup(s->multi);
    curl_slist_free_all(s->request_headers);
    free(s);
}

SEXP crucible_stream_close(SEXP pointer) {
    release(pointer);
    return R_NilValue;
}

SEXP crucible_stream_open(SEXP url, SEXP method, SEXP headers, SEXP body, SEXP timeout) {
    SEXP pointer = PROTECT(R_MakeExternalPtr(NULL, R_NilValue, R_NilValue));
    R_RegisterCFinalizerEx(pointer, release, TRUE);
    stream *s = calloc(1, sizeof(*s));
    if (!s) Rf_error("Cannot allocate response stream");
    R_SetExternalPtrAddr(pointer, s);
    s->easy = curl_easy_init();
    s->multi = curl_multi_init();
    if (!s->easy || !s->multi) goto failed;
    /* A synchronous resolver can block the R thread inside curl_multi_perform
     * and cannot honor its timeout with CURLOPT_NOSIGNAL enabled. */
    if (!(curl_version_info(CURLVERSION_NOW)->features & CURL_VERSION_ASYNCHDNS)) {
        release(pointer);
        Rf_error("Response streams require libcurl with asynchronous DNS support");
    }
    for (R_xlen_t i = 0; i < XLENGTH(headers); ++i) {
        struct curl_slist *next = curl_slist_append(s->request_headers, CHAR(STRING_ELT(headers, i)));
        if (!next) goto failed;
        s->request_headers = next;
    }
#define OPTION(name, value) if (curl_easy_setopt(s->easy, CURLOPT_##name, value) != CURLE_OK) goto failed
    OPTION(URL, CHAR(STRING_ELT(url, 0)));
    OPTION(CUSTOMREQUEST, CHAR(STRING_ELT(method, 0)));
    OPTION(NOBODY, (long) (strcmp(CHAR(STRING_ELT(method, 0)), "HEAD") == 0));
    OPTION(HTTPHEADER, s->request_headers);
    OPTION(HEADERFUNCTION, receive_header);
    OPTION(HEADERDATA, s);
    OPTION(WRITEFUNCTION, receive_body);
    OPTION(WRITEDATA, s);
    OPTION(FOLLOWLOCATION, 0L);
    OPTION(FORBID_REUSE, 1L);
    OPTION(SUPPRESS_CONNECT_HEADERS, 1L);
    OPTION(PATH_AS_IS, 1L);
    OPTION(NOSIGNAL, 1L);
    OPTION(TIMEOUT_MS, (long) Rf_asInteger(timeout));
    if (body != R_NilValue) {
        OPTION(POSTFIELDSIZE_LARGE, (curl_off_t) XLENGTH(body));
        OPTION(COPYPOSTFIELDS, XLENGTH(body) ? (const char *) RAW(body) : "");
    }
#undef OPTION
    if (curl_multi_add_handle(s->multi, s->easy) != CURLM_OK) goto failed;
    UNPROTECT(1);
    return pointer;

failed:
    release(pointer);
    Rf_error("Cannot initialize response stream transport");
}

static SEXP raw_copy(const unsigned char *data, size_t length) {
    SEXP value = Rf_allocVector(RAWSXP, (R_xlen_t) length);
    if (length) memcpy(RAW(value), data, length);
    return value;
}

/* NULL for pending, list for opening headers, raw for body (empty at EOF),
 * a string for transport failure, or FALSE for the header byte limit. */
SEXP crucible_stream_poll(SEXP pointer) {
    stream *s = R_ExternalPtrAddr(pointer);
    if (!s) return Rf_allocVector(RAWSXP, 0);
    if (!s->chunk_size && !s->done) {
        if (s->paused) {
            s->paused = 0;
            s->result = curl_easy_pause(s->easy, CURLPAUSE_CONT);
            if (s->result != CURLE_OK) s->done = 1;
        }
        if (!s->chunk_size && !s->done) {
            int running;
            if (curl_multi_perform(s->multi, &running) != CURLM_OK)
                return Rf_mkString("Response stream transport failed");
            int queued;
            CURLMsg *message = curl_multi_info_read(s->multi, &queued);
            if (message && message->msg == CURLMSG_DONE) {
                s->done = 1;
                s->result = message->data.result;
            }
        }
    }
    if (s->invalid_headers) return Rf_ScalarLogical(FALSE);
    if (s->headers_ready && !s->headers_read) {
        SEXP opening = PROTECT(Rf_allocVector(VECSXP, 2));
        SET_VECTOR_ELT(opening, 0, Rf_ScalarInteger(s->status));
        SET_VECTOR_ELT(opening, 1, raw_copy(s->headers, s->header_size));
        s->headers_read = 1;
        UNPROTECT(1);
        return opening;
    }
    if (s->chunk_size) {
        SEXP body = raw_copy(s->chunk, s->chunk_size);
        s->chunk_size = 0;
        return body;
    }
    if (!s->done) return R_NilValue;
    if (s->result != CURLE_OK) return Rf_mkString(curl_easy_strerror(s->result));
    return Rf_allocVector(RAWSXP, 0);
}
