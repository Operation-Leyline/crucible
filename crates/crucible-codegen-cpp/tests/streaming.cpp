#include "streams_client/client.hpp"
#include "streams_client/schema.hpp"
#include <chrono>
#include <cstdlib>
#include <iostream>
#include <semaphore>
#include <thread>

namespace sdk = streams;
using namespace std::chrono_literals;
#define CHECK(test) do { if (!(test)) { std::cerr << __FILE__ << ':' << __LINE__ << ": " << #test << '\n'; std::exit(1); } } while (false)

class NotifyingBody final : public sdk::runtime::HttpBody {
    std::unique_ptr<sdk::runtime::HttpBody> body_;
    std::binary_semaphore* reading_;
public:
    NotifyingBody(std::unique_ptr<sdk::runtime::HttpBody> body, std::binary_semaphore& reading)
        : body_(std::move(body)), reading_(&reading) {}
    std::string_view read() override {
        if (auto* reading = std::exchange(reading_, nullptr)) reading->release();
        return body_->read();
    }
};

class NotifyingTransport final : public sdk::runtime::StreamingTransport {
    sdk::runtime::CurlTransport curl_;
    std::binary_semaphore& reading_;
public:
    explicit NotifyingTransport(std::binary_semaphore& reading) : reading_(reading) {}
    sdk::runtime::HttpResponse send(const sdk::runtime::HttpRequest& request, bool read_body, const sdk::runtime::CallScope& scope) override {
        return curl_.send(request, read_body, scope);
    }
    sdk::runtime::OpenHttpResponse open_stream(const sdk::runtime::HttpRequest& request, const sdk::runtime::CallScope& scope) override {
        auto response = curl_.open_stream(request, scope);
        response.body = std::make_unique<NotifyingBody>(std::move(response.body), reading_);
        return response;
    }
};

class BufferedTransport final : public sdk::runtime::Transport {
public:
    sdk::runtime::HttpResponse send(const sdk::runtime::HttpRequest&, bool, const sdk::runtime::CallScope&) override {
        std::abort();
    }
};

int main(int argc, char** argv) {
    CHECK(argc == 6);
    const std::string mode = argv[2], topic = argv[5];
    const unsigned long expected = std::stoul(argv[3]);
    const bool deadline = mode == "deadline" || mode == "idle-deadline";
    std::stop_source stop;
    std::binary_semaphore reading(0);
    if (mode == "pre-cancel") stop.request_stop();
    unsigned tokens = 0;
    sdk::runtime::ClientConfig config;
    config.endpoint = argv[1];
    config.timeout = deadline || mode == "unique" ? 3.0 : 2.0;
    config.base_delay = 0;
    if (mode == "cancel-read") {
        config.timeout = 5;
        config.transport = std::make_shared<NotifyingTransport>(reading);
    }
    if (mode == "unsupported-transport") config.transport = std::make_shared<BufferedTransport>();
    const sdk::runtime::StreamOptions options{std::stoul(argv[4])};
    config.token = [&]() { ++tokens; return "token"; };
    config.headers.emplace("accept", "application/xml");
    config.middleware.push_back([](sdk::runtime::HttpRequest request) {
        request.headers.insert_or_assign("accept", "application/json");
        request.headers.insert_or_assign("x-test", "middleware");
        return request;
    });
    const sdk::StreamsClient client(config);
    bool opened = false;
    unsigned long count = 0;
    try {
        if (mode == "buffered-call") {
            const sdk::runtime::ClientRuntime runtime(config, sdk::schema(), {}, "");
            (void)runtime.call("Watch", sdk::runtime::Json(sdk::runtime::Json::Object{}), runtime.scope());
            CHECK(false);
        }
        sdk::models::PublishInput input(topic);
        if (mode == "modeled-accept") input.accept = std::string("text/event-stream, application/json;q=0.5");
        auto events = topic == "-" ? client.watch(stop.get_token(), options) : client.publish(input, stop.get_token(), options);
        opened = true;
        CHECK(events.metadata().status == 200 && !events.metadata().headers.at("x-request-id").empty());
        if (mode == "repeated-headers") {
            const auto& joined = events.metadata().headers.at("x-repeat");
            CHECK(joined.size() == 60 * 1024 + 3 * 240 && joined.ends_with(", x, x"));
        }
        if (mode == "retry") CHECK(tokens == 2);
        if (mode == "cancel-before") stop.request_stop();
        std::jthread interrupter;
        if (mode == "cancel-read") {
            interrupter = std::jthread([&] {
                if (reading.try_acquire_for(5s)) {
                    std::this_thread::sleep_for(80ms);
                    stop.request_stop();
                }
            });
        }
        if (mode == "idle-deadline") std::this_thread::sleep_for(3150ms);
        while (mode != "drop") {
            auto item = events.next();
            if (!item) break;
            ++count;
            if (mode == "unknown-union") {
                const auto& unknown = std::get<sdk::models::ProgressUnknown>(item->value);
                CHECK(unknown.name == "future" && unknown.value.at("x").string() == "y");
            } else if (mode == "unique") {
                const auto& values = std::get<sdk::models::ProgressValuesVariant>(item->value);
                CHECK(values.value && values.value->size() == 100000);
            } else {
                const auto& ready = std::get<sdk::models::ProgressReadyVariant>(item->value);
                CHECK(ready.value && !ready.value->empty());
                if (mode == "hold" || mode == "midstream") CHECK(ready.value == "first");
            }
            if (mode == "hold") {
                CHECK(client.read().value == "unary");
                events.cancel();
                CHECK(!events.next());
                break;
            }
            if (mode == "midstream") stop.request_stop();
        }
        CHECK(mode == "ok" || mode == "unknown-union" || mode == "hold" || mode == "retry" ||
            mode == "modeled-accept" || mode == "drop" || mode == "exhausted" || mode == "unique" || mode == "repeated-headers");
    } catch (const sdk::models::WorkFailed& failure) {
        CHECK((mode == "open-error" && !opened) || (mode == "late" && opened));
        CHECK(failure.metadata().status == 503 && failure.metadata().request_id);
        CHECK(failure.message == (opened ? "step failed" : "opening failed"));
    } catch (const sdk::models::HeaderFailure& failure) {
        CHECK(mode == "late-header" && opened && failure.metadata().status == 409);
        CHECK(failure.reason == sdk::models::FailureReason::known_broken());
        CHECK(failure.doc_url() && failure.doc_url()->ends_with("/reason-broken"));
    } catch (const sdk::models::PayloadFailure& failure) {
        CHECK(mode == "late-payload" && opened && failure.metadata().status == 422);
        CHECK(failure.reason == sdk::models::FailureReason::known_broken());
    } catch (const sdk::runtime::StreamProtocolError& failure) {
        CHECK((mode == "protocol" && opened) || (mode == "open-protocol" && !opened));
        CHECK(std::string_view(failure.what()).find("private") == std::string_view::npos);
    } catch (const sdk::runtime::NetworkError&) {
        CHECK(mode == "network" && opened);
    } catch (const sdk::runtime::CancelledError&) {
        if (mode == "pre-cancel") CHECK(!opened && tokens == 0);
        else CHECK(opened && (mode == "cancel-before" || mode == "cancel-read" || mode == "midstream"));
    } catch (const sdk::runtime::DeadlineError&) {
        if (mode == "retry-budget") CHECK(!opened && tokens == 1);
        else CHECK(opened && deadline);
    } catch (const std::invalid_argument& failure) {
        CHECK(!opened && tokens == 0);
        const std::string_view message = failure.what();
        CHECK((mode == "invalid-limit" && message == "Stream byte limit must be at least 256") ||
            (mode == "buffered-call" && message == "Use open_stream for response streams"));
    } catch (const std::logic_error& failure) {
        CHECK(mode == "unsupported-transport" && !opened && tokens == 0);
        CHECK(std::string_view(failure.what()) == "Transport does not support response streams");
    }
    CHECK(count == expected);
    if (std::getenv("CRUCIBLE_VERIFY_STREAM_RELEASE")) {
        std::cout << "released" << std::endl;
        CHECK(std::cin.get() == '\n');
    }
}
