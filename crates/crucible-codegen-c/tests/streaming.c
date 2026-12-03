#include "streams_client/client.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CHECK(test) do { if (!(test)) { fprintf(stderr, "%s:%d: %s\n", __FILE__, __LINE__, #test); exit(1); } } while (0)

static streams_string view(const char *text) { return streams_string_view(text); }
static bool equals(streams_string text, const char *expected) { return streams_string_equal(text, view(expected)); }

typedef struct {
    unsigned tokens;
    unsigned remaining_checks;
    bool cancelled;
} callbacks;

static bool cancelled(void *user) {
    callbacks *state = user;
    if (state->remaining_checks && --state->remaining_checks == 0) state->cancelled = true;
    return state->cancelled;
}

static streams_status token(void *user, const streams_scope *scope, streams_arena *arena,
    bool *present, streams_string *value, streams_error *error) {
    (void)scope; (void)arena; (void)error;
    ++((callbacks *)user)->tokens;
    *present = true;
    *value = view("token");
    return streams_ok;
}

static streams_status middleware(void *user, const streams_scope *scope, streams_arena *arena,
    streams_request *request, streams_error *error) {
    (void)user; (void)scope;
    streams_status status = streams_header_set(arena, &request->headers, view("accept"), view("application/json"), error);
    if (status) return status;
    return streams_header_set(arena, &request->headers, view("x-test"), view("middleware"), error);
}

static streams_status unexpected_send(void *user, const streams_request *request, bool read_body,
    const streams_scope *scope, streams_arena *arena, streams_response *response, streams_error *error) {
    (void)user; (void)request; (void)read_body; (void)scope;
    (void)arena; (void)response; (void)error;
    abort();
}

static void work_failed(const streams_result *result, const char *message) {
    const streams_models_work_failed *modeled = streams_error_as_work_failed(result);
    CHECK(modeled && result->response.status == 503);
    CHECK(equals(streams_models_work_failed_get_message(modeled), message));
    CHECK(result->request_id.length != 0);
}

int main(int argc, char **argv) {
    CHECK(argc == 6);
    const char *mode = argv[2], *topic = argv[5];
    const bool post = strcmp(topic, "-") != 0;
    const bool deadline = strcmp(mode, "deadline") == 0 || strcmp(mode, "idle-deadline") == 0;
    const bool buffered_call = strcmp(mode, "buffered-call") == 0;
    callbacks state = {0};
    state.cancelled = !strcmp(mode, "pre-cancel");
    const streams_middleware hooks[] = {{middleware, NULL}};
    const streams_header headers[] = {{view("accept"), view("application/xml")}};
    streams_client_config config = streams_client_defaults();
    config.endpoint = view(argv[1]);
    config.timeout = deadline || !strcmp(mode, "unique") ? 3.0 : 2.0;
    config.base_delay = 0;
    config.token = token;
    config.token_user = &state;
    config.middleware = hooks;
    config.middleware_count = sizeof(hooks) / sizeof(hooks[0]);
    config.headers = (streams_headers){headers, sizeof(headers) / sizeof(headers[0])};
    if (!strcmp(mode, "unsupported-transport")) config.send = unexpected_send;
    streams_error error = {0};
    streams_client *client = NULL;
    CHECK(streams_client_new(&config, &client, &error) == streams_ok);
    streams_stream *stream = NULL;
    streams_result opening = {0};
    const streams_stream_options options = {(size_t)strtoul(argv[4], NULL, 10)};
    streams_models_publish_input input = {0};
    streams_models_publish_input_set_topic(&input, view(topic));
    if (!strcmp(mode, "modeled-accept")) {
        streams_models_publish_input_set_accept(&input, view("text/event-stream, application/json;q=0.5"));
    }
    streams_status status;
    if (buffered_call) {
        status = streams_client_call(client, view("Watch"), NULL, cancelled, &state, &opening, &error);
    } else {
        status = post
            ? streams_operations_publish(client, &input, &options, cancelled, &state, &stream, &opening, &error)
            : streams_operations_watch(client, &options, cancelled, &state, &stream, &opening, &error);
    }
    if (buffered_call) {
        CHECK(status == streams_invalid && !stream && state.tokens == 0);
        CHECK(!strcmp(error.message, "Use stream_open for response streams"));
    } else if (!strcmp(mode, "unsupported-transport")) {
        CHECK(status == streams_invalid && !stream && state.tokens == 0);
        CHECK(!strcmp(error.message, "Response streams require the built-in HTTP transport"));
    } else if (!strcmp(mode, "invalid-limit")) {
        CHECK(status == streams_invalid && !stream && state.tokens == 0);
        CHECK(!strcmp(error.message, "Stream byte limit must be at least 256"));
    } else if (!strcmp(mode, "pre-cancel")) {
        CHECK(status == streams_cancelled && !stream && state.tokens == 0);
    } else if (!strcmp(mode, "open-error")) {
        CHECK(status == streams_service_error && !stream);
        work_failed(&opening, "opening failed");
    } else if (!strcmp(mode, "open-protocol")) {
        CHECK(status == streams_stream_protocol && !stream);
    } else if (!strcmp(mode, "retry-budget")) {
        CHECK(status == streams_deadline && !stream && state.tokens == 1);
    } else {
        if (status != streams_ok) fprintf(stderr, "opening %s failed: %s\n", mode, error.message);
        CHECK(status == streams_ok && stream && opening.response.status == 200 && opening.request_id.length != 0);
        if (!strcmp(mode, "repeated-headers")) {
            streams_string joined = {0};
            CHECK(streams_header_get(opening.response.headers, view("x-repeat"), &joined));
            CHECK(joined.length == 60 * 1024 + 3 * 240);
            CHECK(!memcmp(joined.data + joined.length - 6, ", x, x", 6));
        }
        streams_result_free(&opening);
        if (!post) {
            streams_operations_publish_result wrong = {0};
            bool has_item = true;
            CHECK(streams_operations_publish_next(stream, &has_item, &wrong, &error) == streams_invalid);
            CHECK(!has_item && !wrong.value);
            streams_operations_publish_result_free(&wrong);
        }
        if (!strcmp(mode, "retry")) CHECK(state.tokens == 2);
        if (!strcmp(mode, "cancel-before")) state.cancelled = true;
        if (!strcmp(mode, "cancel-read")) {
            /* A pending Rust producer provides no body bytes. Check enough
             * times to reach the transport polling loop before cancelling. */
            state.remaining_checks = 8;
        }
        if (!strcmp(mode, "idle-deadline")) {
            streams_scope sleeper = {0};
            CHECK(streams_scope_begin(6, NULL, NULL, &sleeper, &error) == streams_ok);
            CHECK(streams_scope_wait(&sleeper, 3.15, &error) == streams_ok);
        }
        unsigned count = 0;
        if (strcmp(mode, "drop") != 0) for (;;) {
            bool has_item = false;
            streams_operations_watch_result watch = {0};
            streams_operations_publish_result publish = {0};
            status = post ? streams_operations_publish_next(stream, &has_item, &publish, &error)
                          : streams_operations_watch_next(stream, &has_item, &watch, &error);
            const streams_result *base = post ? &publish.base : &watch.base;
            const streams_models_progress *item = post ? publish.value : watch.value;
            if (status == streams_ok && has_item) {
                ++count;
                CHECK(item);
                if (!strcmp(mode, "unknown-union")) {
                    CHECK(item->tag == streams_models_progress_unknown);
                    CHECK(equals(item->unknown_name, "future"));
                    streams_string value = {0};
                    CHECK(streams_json_text(streams_json_get(item->unknown_value, view("x")), &value, &error) == streams_ok);
                    CHECK(equals(value, "y"));
                } else if (!strcmp(mode, "unique")) {
                    CHECK(item->tag == streams_models_progress_tag_values && item->value.values);
                    CHECK(item->value.values->length == 100000);
                } else {
                    CHECK(item->tag == streams_models_progress_tag_ready && item->value.ready.length != 0);
                }
                if (!strcmp(mode, "hold") || !strcmp(mode, "midstream")) {
                    CHECK(equals(item->value.ready, "first"));
                    if (!strcmp(mode, "hold")) {
                        streams_operations_read_result unary = {0};
                        CHECK(streams_operations_read(client, NULL, NULL, &unary, &error) == streams_ok);
                        CHECK(equals(streams_models_read_output_get_value(unary.value), "unary"));
                        streams_operations_read_result_free(&unary);
                        streams_stream_free(stream);
                        stream = NULL;
                        CHECK(equals(item->value.ready, "first"));
                    } else {
                        state.cancelled = true;
                    }
                }
            } else {
                const bool stopped = !strcmp(mode, "cancel-before") || !strcmp(mode, "cancel-read") || !strcmp(mode, "midstream");
                if (!strcmp(mode, "late")) {
                    CHECK(status == streams_service_error);
                    work_failed(base, "step failed");
                } else if (!strcmp(mode, "late-header")) {
                    CHECK(status == streams_service_error && base->response.status == 409);
                    const streams_models_header_failure *failure = streams_error_as_header_failure(base);
                    CHECK(failure && equals(streams_models_header_failure_get_reason(failure), "broken"));
                    CHECK(equals(base->doc_url, "https://docs.example.test/errors/HeaderFailure/reason-broken"));
                } else if (!strcmp(mode, "late-payload")) {
                    CHECK(status == streams_service_error && base->response.status == 422);
                    const streams_models_payload_failure *failure = streams_error_as_payload_failure(base);
                    CHECK(failure && equals(streams_models_payload_failure_get_reason(failure), "broken"));
                } else if (!strcmp(mode, "protocol")) CHECK(status == streams_stream_protocol);
                else if (!strcmp(mode, "network")) CHECK(status == streams_network);
                else if (stopped) CHECK(status == streams_cancelled);
                else if (deadline) CHECK(status == streams_deadline);
                else CHECK(status == streams_ok);
            }
            streams_operations_publish_result_free(&publish);
            streams_operations_watch_result_free(&watch);
            if (!has_item || !stream) break;
        }
        CHECK(count == strtoul(argv[3], NULL, 10));
        if (!strcmp(mode, "exhausted")) {
            streams_client_free(client);
            client = NULL;
            streams_operations_watch_result finished = {0};
            bool has_item = true;
            CHECK(streams_operations_watch_next(stream, &has_item, &finished, &error) == streams_ok);
            CHECK(!has_item && !finished.value);
            streams_operations_watch_result_free(&finished);
        }
    }
    streams_result_free(&opening);
    streams_stream_free(stream);
    streams_client_free(client);
    if (getenv("CRUCIBLE_VERIFY_STREAM_RELEASE")) {
        puts("released");
        fflush(stdout);
        CHECK(getchar() == '\n');
    }
    return 0;
}
