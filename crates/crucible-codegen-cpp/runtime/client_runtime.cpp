#include "client_runtime.hpp"
#include <openssl/rand.h>
#include <array>
#include <charconv>
#include <random>

static bool sse_utf8(const char* bytes, std::size_t length) {
    try {
        crucible_generated::runtime::validate_utf8(std::string_view(bytes, length));
        return true;
    } catch (const std::invalid_argument&) {
        return false;
    }
}
#include "response_sse.h"

namespace crucible_generated::runtime {
namespace {
bool string(const Json& value) { return std::holds_alternative<std::string>(value.value()); }
std::string escape(const std::string& text) { validate_utf8(text); return uri_encode(text); }
std::string hex(std::string_view bytes) {
    constexpr char digits[] = "0123456789abcdef";
    std::string result;
    result.reserve(bytes.size() * 2);
    for (const unsigned char byte : bytes) { result += digits[byte >> 4]; result += digits[byte & 15]; }
    return result;
}
std::string uuid() {
    std::array<unsigned char, 16> bytes{};
    if (RAND_bytes(bytes.data(), static_cast<int>(bytes.size())) != 1) throw std::runtime_error("Secure random generation failed");
    bytes[6] = static_cast<unsigned char>((bytes[6] & 15) | 64);
    bytes[8] = static_cast<unsigned char>((bytes[8] & 63) | 128);
    const auto text = hex(std::string_view(reinterpret_cast<const char*>(bytes.data()), bytes.size()));
    return text.substr(0, 8) + "-" + text.substr(8, 4) + "-" + text.substr(12, 4) + "-" + text.substr(16, 4) + "-" + text.substr(20);
}
Blob blob(std::string_view text) { Blob result; result.reserve(text.size()); for (const unsigned char byte : text) result.push_back(static_cast<std::byte>(byte)); return result; }
std::string bytes(const Blob& data) { return data.empty() ? std::string{} : std::string(reinterpret_cast<const char*>(data.data()), data.size()); }
Json media(const Json& value, const Json& bindings, std::string_view member, bool encode) {
    const auto* encodings = bindings.find("headerEncodings");
    const auto* encoding = encodings ? encodings->find(member) : nullptr;
    if (!encoding || encoding->string() != "base64") return value;
    if (const auto* list = std::get_if<Json::Array>(&value.value())) { Json::Array result; for (const auto& item : *list) result.push_back(media(item, bindings, member, encode)); return Json(std::move(result)); }
    const auto& text = value.string();
    if (encode) return Json(base64(blob(text)));
    const auto decoded = unbase64(text); const auto result = bytes(decoded); validate_utf8(result); return Json(result);
}
// HTTP bindings may use a different timestamp format than the member's document encoding.
std::string_view binding_format(const Json& bindings, std::string_view member) {
    const auto* formats = bindings.find("timestampFormats");
    const auto* format = formats ? formats->find(member) : nullptr;
    return format ? std::string_view(format->string()) : std::string_view{};
}
Json retime(const Json& value, std::string_view format) {
    if (format.empty() || value.is_null()) return value;
    if (const auto* list = std::get_if<Json::Array>(&value.value())) { Json::Array result; for (const auto& item : *list) result.push_back(retime(item, format)); return Json(std::move(result)); }
    Timestamp time;
    if (std::holds_alternative<Number>(value.value())) time = Timestamp::from_epoch(value.number());
    else { try { time = Timestamp::parse(value.string()); } catch (const std::invalid_argument&) { time = Timestamp::from_http_date(value.string()); } }
    return format == "epoch-seconds" ? Json(time.epoch()) : format == "http-date" ? Json(time.http_date()) : Json(time.date_time());
}
std::string payload_target(const Schema& schema, std::string_view target, const Json& bindings) { return schema.shape(target).at("members").at(bindings.at("payload").array()[0].string()).at("target").string(); }
Json payload_value(const Schema& schema, std::string_view target, const Json& bindings, const std::string& body) {
    const auto* kind = bindings.find("payloadKind");
    if (kind && kind->string() == "string") { validate_utf8(body); return Json(body); }
    if (kind && kind->string() == "document") return body.empty() ? Json() : document(schema, payload_target(schema, target, bindings), Json::parse(body), false);
    return Json(base64(blob(body)));
}
std::optional<std::string> get(const Headers& headers, const std::string& name) { const auto found = headers.find(name); return found == headers.end() ? std::nullopt : std::optional<std::string>(found->second); }
bool iequals(std::string_view left, std::string_view right) { return left.size() == right.size() && lower(std::string(left)) == lower(std::string(right)); }
// A caller-supplied bearer Authorization is honored without invoking the token provider.
bool has_bearer(const HttpRequest& request) {
    const auto value = get(request.headers, "authorization").value_or("");
    return value.size() > 7 && iequals(std::string_view(value).substr(0, 7), "Bearer ");
}
}
ClientRuntime::ClientRuntime(ClientConfig config, const Schema& schema, ErrorFactory errors, std::string endpoint)
    : config_(std::move(config)), schema_(&schema), errors_(std::move(errors)), endpoint_(config_.endpoint.value_or(std::move(endpoint))), transport_(config_.transport ? config_.transport : std::make_shared<CurlTransport>()) {
    if (const auto* carrier = schema.description().find("apiVersionHeader")) api_version_header_ = lower(carrier->string());
    (void)scope();
    if (config_.max_attempts == 0 || !std::isfinite(config_.base_delay) || config_.base_delay < 0 || !std::isfinite(config_.max_delay) || config_.max_delay < 0) throw std::invalid_argument("Invalid retry limits");
    validate_url(endpoint_, true);
    while (endpoint_.ends_with('/')) endpoint_.pop_back();
}
void ClientRuntime::close() { if (!closed_.exchange(true) && !config_.transport) transport_->close(); }
HttpRequest ClientRuntime::prepare(const Json& operation, const Json& input, bool streaming) const {
    auto values = input.object();
    const auto& token = operation.at("token");
    if (!token.is_null()) { const auto found = values.find(token.string()); if (found == values.end() || found->second.is_null()) values.insert_or_assign(token.string(), Json(uuid())); }
    const auto& bindings = operation.at("request");
    auto path = operation.at("uri").string();
    for (const auto& member : bindings.at("labels").array()) {
        const auto found = values.find(member.string());
        if (found == values.end() || found->second.is_null()) throw std::invalid_argument("Missing label: " + member.string());
        const auto text = bound(retime(found->second, binding_format(bindings, member.string())));
        if (text.empty()) throw std::invalid_argument("Empty label: " + member.string());
        bool greedy = false;
        if (const auto* labels = operation.find("greedyLabels")) for (const auto& label : labels->array()) if (label.string() == member.string()) greedy = true;
        const auto placeholder = "{" + member.string() + (greedy ? "+}" : "}");
        std::string encoded;
        std::size_t segment = 0;
        do {
            const auto end = greedy ? text.find('/', segment) : std::string::npos;
            const auto part = text.substr(segment, end == std::string::npos ? end : end - segment);
            if (part == "." || part == "..") throw std::invalid_argument("Dot-segment HTTP label: " + member.string());
            encoded += escape(part);
            if (end == std::string::npos) break;
            encoded += '/'; segment = end + 1;
        } while (true);
        std::size_t start = 0;
        std::size_t pos = path.find(placeholder, start);
        if (pos != std::string::npos) {
            std::string new_path;
            new_path.reserve(path.size());
            do {
                new_path.append(path, start, pos - start);
                new_path.append(encoded);
                start = pos + placeholder.size();
                pos = path.find(placeholder, start);
            } while (pos != std::string::npos);
            new_path.append(path, start, std::string::npos);
            path = std::move(new_path);
        }
    }
    for (const auto& binding : bindings.at("query").array()) {
        const auto& pair = binding.array();
        const auto found = values.find(pair[0].string());
        if (found == values.end() || found->second.is_null()) continue;
        const auto value = retime(found->second, binding_format(bindings, pair[0].string()));
        auto append = [&](const Json& item) { path += path.find('?') == std::string::npos ? '?' : '&'; path += escape(pair[1].string()) + "=" + escape(bound(item)); };
        if (std::holds_alternative<Json::Array>(value.value())) for (const auto& item : value.array()) append(item);
        else append(value);
    }
    HttpRequest request{endpoint_ + path, operation.at("method").string(), {}, std::nullopt};
    for (const auto& [key, value] : config_.headers) request.headers.insert_or_assign(lower(key), value);
    // A present modeled header takes precedence over this streaming default.
    if (streaming) request.headers.insert_or_assign("accept", "text/event-stream");
    // A Content-Type bound to an input member outranks the payload's media
    // type, which outranks client header defaults.
    bool modelled_content_type = false;
    for (const auto& binding : bindings.at("headers").array()) {
        const auto& pair = binding.array();
        const auto found = values.find(pair[0].string());
        if (found == values.end() || found->second.is_null()) continue;
        const auto header_name = lower(pair[1].string());
        request.headers.insert_or_assign(header_name, bound(media(retime(found->second, binding_format(bindings, pair[0].string())), bindings, pair[0].string(), true)));
        if (header_name == "content-type") modelled_content_type = true;
    }
    if (!bindings.at("body").array().empty()) {
        Json::Object object;
        for (const auto& member : bindings.at("body").array()) { const auto found = values.find(member.string()); if (found != values.end()) object.emplace(found->first, found->second); }
        request.body = document(*schema_, operation.at("input").string(), Json(std::move(object)), true).dump();
        request.headers.insert_or_assign("content-type", "application/json");
    }
    const auto& payload = bindings.at("payload");
    if (!payload.is_null()) {
        const auto found = values.find(payload.array()[0].string());
        const auto* clearable = bindings.find("clearablePayload");
        if (found != values.end() && (!found->second.is_null() || (clearable && clearable->boolean()))) {
            const auto* kind = bindings.find("payloadKind");
            if (kind && kind->string() == "string") request.body = found->second.string();
            else if (kind && kind->string() == "document") request.body = document(*schema_, payload_target(*schema_, operation.at("input").string(), bindings), found->second, true).dump();
            else request.body = bytes(unbase64(found->second.string()));
            if (!modelled_content_type) request.headers.insert_or_assign("content-type", payload.array()[1].string());
        }
    }
    // The release this client was generated for (docs/api-versions-clients.md).
    if (const auto* api_version = schema_->description().find("apiVersion"))
        request.headers.insert_or_assign(api_version_header_, api_version->string());
    validate_request(request);
    return request;
}
bool ClientRuntime::authenticate(const Json& operation, HttpRequest& request, const CallScope& scope) const {
    if (!operation.at("bearer").boolean()) return false;
    if (has_bearer(request)) return true;
    if (!config_.token) return false;
    const auto token = config_.token();
    scope.check();
    if (!token || token->empty()) return false;
    request.headers.insert_or_assign("authorization", "Bearer " + *token);
    return true;
}
HttpRequest ClientRuntime::attempt_request(const Json& op, HttpRequest request, const CallScope& scope, bool streaming) const {
    auto stream_accept = streaming ? get(request.headers, "accept") : std::nullopt;
    const bool credentials = authenticate(op, request, scope);
    for (const auto& middleware : config_.middleware) { scope.check(); request = middleware(std::move(request)); }
    scope.check();
    Headers normalized;
    for (const auto& [key, value] : request.headers) normalized.insert_or_assign(lower(key), value);
    if (stream_accept) normalized.insert_or_assign("accept", std::move(*stream_accept));
    request.headers = std::move(normalized);
    validate_request(request);
    if (credentials) validate_url(request.url, false, true);
    return request;
}

Json ClientRuntime::apply_headers(const Schema& schema, const std::string& target, const Json& bindings, const HttpResponse& response, Json body) {
    auto& object = body.mutable_object();
    const auto& members = schema.shape(target).at("members");
    for (const auto& binding : bindings.at("headers").array()) {
        const auto& pair = binding.array();
        const auto& member = pair[0].string();
        const auto found = response.headers.find(lower(pair[1].string()));
        if (found == response.headers.end()) object.erase(member);
        else object.insert_or_assign(member, media(header(schema, members.at(member), found->second, binding_format(bindings, member)), bindings, member, false));
    }
    const auto* payload = bindings.find("payload");
    if (payload && !payload->is_null()) return body;
    return document(schema, target, body, false);
}
Json ClientRuntime::success(const Json& operation, const HttpResponse& response) const {
    const auto& bindings = operation.at("response");
    const auto& payload = bindings.at("payload");
    Json body(Json::Object{});
    if (!payload.is_null()) {
        body = Json(Json::Object{{payload.array()[0].string(), payload_value(*schema_, operation.at("output").string(), bindings, response.body)}});
    } else if (!bindings.at("body").array().empty() && !response.body.empty()) body = Json::parse(response.body);
    (void)body.object();
    const auto& output = operation.at("output");
    if (output.is_null()) return body;
    return apply_headers(*schema_, output.string(), bindings, response, std::move(body));
}
std::pair<ErrorMetadata, std::exception_ptr> ClientRuntime::decode_failure(const Schema& schema, const ErrorFactory& errors,
    const Json& operation, const HttpResponse& response, const Json* fields, std::string_view late_name) {
    const bool late = fields != nullptr;
    Json body(Json::Object{});
    if (late) body = *fields;
    else try { auto decoded = Json::parse(response.body); (void)decoded.object(); body = std::move(decoded); } catch (const std::invalid_argument&) {}
    std::optional<std::string> name;
    if (late) name = late_name;
    else {
        if (const auto* type = body.find("__type"); type && string(*type)) name = type->string();
        if (const auto header_name = get(response.headers, "x-crucible-error"); header_name && !header_name->empty()) name = header_name;
    }
    std::vector<std::string> matches;
    for (const auto& error : operation.at("errors").array()) { const auto& shape = schema.shape(error.string()); if (name ? (shape.at("error").find("wireCode") ? shape.at("error").at("wireCode").string() : shape.at("name").string()) == *name : shape.at("error").at("status").number().integer() == response.status) matches.push_back(error.string()); }
    const Json* shape = matches.size() == 1 ? &schema.shape(matches[0]) : nullptr;
    const Json* traits = shape ? &shape->at("error") : nullptr;
    const auto* message = body.find("message");
    ErrorMetadata metadata;
    metadata.name = name ? *name : shape ? shape->at("name").string() : "UnknownError";
    metadata.message = message && string(*message) ? message->string() : "HTTP " + std::to_string(response.status);
    metadata.status = response.status;
    metadata.headers = response.headers;
    metadata.request_id = get(response.headers, "x-request-id");
    if (!metadata.request_id) { const auto* id = body.find("requestId"); if (id && string(*id)) metadata.request_id = id->string(); }
    metadata.retryable = traits && traits->at("retryable").boolean();
    metadata.throttling = traits && traits->at("throttling").boolean();
    if (shape) {
        try {
            const auto* payload = traits->find("payload");
            Json modeled;
            if (late) {
                modeled = document(schema, matches[0], body, false);
            } else if (payload) {
                Json::Object payload_fields;
                payload_fields.emplace(payload->array()[0].string(), payload_value(schema, matches[0], *traits, response.body));
                modeled = apply_headers(schema, matches[0], *traits, response, Json(std::move(payload_fields)));
            } else {
                modeled = apply_headers(schema, matches[0], *traits, response, std::move(body));
            }
            if (const auto error = errors(matches[0], modeled, metadata)) return {metadata, error};
        }
        catch (const std::invalid_argument&) {
            if (late) throw StreamProtocolError("Invalid modeled stream error");
            // Preserve metadata if an opening error's modeled members are malformed.
        }
    }
    return {metadata, std::make_exception_ptr(ServiceException(metadata))};
}
static bool retryable_response(const ErrorMetadata& metadata, bool safe) {
    const auto status = metadata.status;
    const bool transient = status == 500 || status == 502 || status == 503 || status == 504;
    return metadata.throttling || (safe && (metadata.retryable || transient));
}

double ClientRuntime::retry_delay(unsigned attempt, const std::optional<std::string>& value) const {
    if (value) {
        double seconds = 0;
        const auto parsed = std::from_chars(value->data(), value->data() + value->size(), seconds);
        if (parsed.ec == std::errc() && parsed.ptr == value->data() + value->size() && std::isfinite(seconds) && seconds >= 0) return seconds;
        try { const auto date = Timestamp::from_http_date(*value); const auto now = std::chrono::duration<double>(std::chrono::system_clock::now().time_since_epoch()).count(); return (std::max)(0.0, static_cast<double>(date.seconds()) - now); } catch (const std::invalid_argument&) {}
    }
    thread_local std::mt19937 engine(std::random_device{}());
    return (std::min)(config_.max_delay, std::ldexp(config_.base_delay, static_cast<int>((std::min)(attempt - 1, 30U)))) * std::uniform_real_distribution<double>(0.0, 1.0)(engine);
}
Json ClientRuntime::call(const std::string& name, const Json& input, const CallScope& scope) const {
    scope.check();
    if (closed_) throw std::logic_error("Client is closed");
    const auto& op = operation(name);
    if (const auto* mode = op.find("responseMode"); mode && mode->string() == "server-stream") {
        throw std::invalid_argument("Use open_stream for response streams");
    }
    const auto& response_bindings = op.at("response");
    const auto prepared = prepare(op, input);
    const bool safe = op.at("safe").boolean();
    const bool read_body = !response_bindings.at("body").array().empty() || !response_bindings.at("payload").is_null();
    for (unsigned attempt = 1;; ++attempt) {
        scope.check();
        const auto request = attempt_request(op, prepared, scope);
        HttpResponse response;
        try { response = transport_->send(request, read_body, scope); }
        catch (const NetworkError&) { scope.check(); if (!safe || attempt >= config_.max_attempts) throw; scope.wait(retry_delay(attempt, std::nullopt)); continue; }
        scope.check();
        Headers headers;
        for (const auto& [key, value] : response.headers) headers.insert_or_assign(lower(key), value);
        response.headers = std::move(headers);
        if (response.status >= 200 && response.status < 300) return success(op, response);
        const auto [metadata, error] = decode_failure(*schema_, errors_, op, response);
        if (!retryable_response(metadata, safe) || attempt >= config_.max_attempts) std::rethrow_exception(error);
        scope.wait(retry_delay(attempt, get(response.headers, "retry-after")));
    }
}

struct RawResponseStream::State {
    std::shared_ptr<Transport> transport;
    OpenHttpResponse http;
    CallScope scope;
    const Schema& schema;
    const Json& operation;
    ErrorFactory errors;
    sse_parser parser{};
    std::string_view chunk;
    std::exception_ptr late;
    bool eof = false;

    State(std::shared_ptr<Transport> owner, OpenHttpResponse response, CallScope call_scope, const Schema& model,
        const Json& op, ErrorFactory factory, std::size_t limit)
        : transport(std::move(owner)), http(std::move(response)), scope(call_scope), schema(model), operation(op), errors(std::move(factory)) {
        parser.limit = limit;
        parser.first_line = true;
    }
    ~State() { close(); }
    void close() noexcept {
        http.body.reset();
        sse_dispose(&parser);
        parser = {};
        chunk = {};
        late = {};
    }
    void read_error(const Json& envelope) {
        try {
            const auto& name = envelope.at("type").string();
            const auto code = envelope.at("status").number().integer(400, 599);
            const auto& fields = envelope.at("error");
            (void)fields.object();
            if (name.empty()) throw std::invalid_argument("Expected error type");
            HttpResponse response(static_cast<int>(code), http.response.headers);
            late = ClientRuntime::decode_failure(schema, errors, operation, response, &fields, name).second;
        } catch (const std::invalid_argument&) {
            throw StreamProtocolError("Invalid stream error envelope");
        }
    }
    std::optional<Json> next() {
        scope.check();
        for (;;) {
            if (chunk.empty() && !eof) {
                chunk = http.body->read();
                scope.check();
                eof = chunk.empty();
            }
            sse_step step;
            if (!eof) {
                bool consumed = false;
                step = sse_feed(&parser, chunk.front(), &consumed);
                if (consumed) chunk.remove_prefix(1);
            } else if (parser.pending != SSE_MORE) {
                step = sse_finish_cr(&parser, false);
            } else {
                if (!parser.terminal) throw StreamProtocolError("Stream ended without a terminal event");
                const auto failure = std::move(late);
                close();
                if (failure) std::rethrow_exception(failure);
                return std::nullopt;
            }
            switch (step) {
                case SSE_MORE: continue;
                case SSE_MEMORY: throw std::bad_alloc();
                case SSE_LIMIT: throw StreamProtocolError("Stream frame exceeds byte limit");
                case SSE_INVALID: throw StreamProtocolError("Invalid SSE framing or UTF-8");
                default: break;
            }
            Json value;
            try {
                value = Json::parse(std::string_view(parser.data.bytes, parser.data.length));
                (void)value.object();
            } catch (const std::invalid_argument&) {
                throw StreamProtocolError("Expected a JSON object in stream frame");
            }
            scope.check();
            if (step == SSE_ITEM) return value;
            if (step == SSE_ERROR) read_error(value);
            else if (!value.object().empty()) throw StreamProtocolError("Invalid stream completion");
        }
    }
};

RawResponseStream::RawResponseStream(std::unique_ptr<State> state) : state_(std::move(state)) {}
RawResponseStream::~RawResponseStream() = default;
RawResponseStream::RawResponseStream(RawResponseStream&&) noexcept = default;
RawResponseStream& RawResponseStream::operator=(RawResponseStream&&) noexcept = default;
const HttpResponse& RawResponseStream::metadata() const {
    if (!state_) throw std::logic_error("Stream has been moved");
    return state_->http.response;
}
const CallScope& RawResponseStream::scope() const {
    if (!state_) throw std::logic_error("Stream has been moved");
    return state_->scope;
}
void RawResponseStream::check() const { scope().check(); }
void RawResponseStream::cancel() noexcept { if (state_) state_->close(); }
std::optional<Json> RawResponseStream::next() {
    if (!state_ || !state_->http.body) return std::nullopt;
    try {
        return state_->next();
    } catch (...) {
        state_->close();
        state_->scope.check();
        throw;
    }
}

RawResponseStream ClientRuntime::open_stream(const std::string& name, const Json& input, const CallScope& scope, StreamOptions options) const {
    scope.check();
    if (closed_) throw std::logic_error("Client is closed");
    const auto& op = operation(name);
    const auto* mode = op.find("responseMode");
    if (!mode || mode->string() != "server-stream") throw std::invalid_argument("Operation is not a response stream");
    auto* stream_transport = dynamic_cast<StreamingTransport*>(transport_.get());
    if (!stream_transport) throw std::logic_error("Transport does not support response streams");
    const auto limit = options.max_event_bytes ? options.max_event_bytes : 1024 * 1024;
    if (limit < 256) throw std::invalid_argument("Stream byte limit must be at least 256");
    const auto prepared = prepare(op, input, true);
    const bool safe = op.at("safe").boolean();
    for (unsigned attempt = 1;; ++attempt) {
        scope.check();
        const auto request = attempt_request(op, prepared, scope, true);
        OpenHttpResponse http;
        try {
            http = stream_transport->open_stream(request, scope);
            scope.check();
            if (!http.body || http.response.status < 200 || http.response.status > 599 || !http.response.body.empty()) {
                throw StreamProtocolError("Invalid stream transport response");
            }
            if (http.response.status >= 300) {
                for (auto chunk = http.body->read(); !chunk.empty(); chunk = http.body->read()) {
                    scope.check();
                    if (chunk.size() > limit - http.response.body.size()) {
                        throw StreamProtocolError("Stream opening error body exceeds byte limit");
                    }
                    http.response.body.append(chunk);
                }
                http.body.reset();
            }
        } catch (const NetworkError&) {
            scope.check();
            if (!safe || attempt >= config_.max_attempts || (http.response.status >= 200 && http.response.status < 300)) throw;
            http.body.reset();
            scope.wait(retry_delay(attempt, get(http.response.headers, "retry-after")));
            continue;
        }
        scope.check();
        Headers normalized;
        for (const auto& [key, value] : http.response.headers) normalized.insert_or_assign(lower(key), value);
        http.response.headers = std::move(normalized);
        if (http.response.status < 300) {
            const auto media = get(http.response.headers, "content-type");
            const auto encoding = get(http.response.headers, "content-encoding");
            if (!media || !sse_profile(media->data(), media->size()) || (encoding && !iequals(*encoding, "identity"))) {
                throw StreamProtocolError("Unsupported stream media type, profile, or content encoding");
            }
            scope.check();
            return RawResponseStream(std::make_unique<RawResponseStream::State>(transport_, std::move(http), scope, *schema_, op, errors_, limit));
        }
        const auto [metadata, failure] = decode_failure(*schema_, errors_, op, http.response);
        scope.check();
        if (!retryable_response(metadata, safe) || attempt >= config_.max_attempts) std::rethrow_exception(failure);
        scope.wait(retry_delay(attempt, get(http.response.headers, "retry-after")));
    }
}
}
