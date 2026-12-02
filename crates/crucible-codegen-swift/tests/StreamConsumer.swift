import Foundation
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif
import Streams

struct CheckFailed: Error, CustomStringConvertible {
    let description: String
    init(_ description: String) { self.description = description }
}

func check(_ condition: Bool, _ message: String) throws {
    if !condition { throw CheckFailed(message) }
}

@MainActor
func fails<E: Error>(_ expected: E.Type, _ call: () async throws -> Void,
                    inspect: (E) throws -> Void = { _ in }) async throws {
    do { try await call() }
    catch let error as E { try inspect(error); return }
    throw CheckFailed("Expected \(expected)")
}

struct Vectors: Decodable {
    struct Case: Decodable {
        let name: String
        let valid: Bool
        let items: Int
        let limit: Int?
    }
    let cases: [Case]
}

@main struct Main {
    static func main() async throws {
        let endpoint = CommandLine.arguments[1]
        try await fails(WireError.self, {
            _ = try StreamsClient(ClientConfig(endpoint: endpoint, maxStreamEventBytes: 255))
        })
        let vectors = try JSONDecoder().decode(Vectors.self,
            from: Data(contentsOf: URL(fileURLWithPath: CommandLine.arguments[2])))
        func waitForDisconnect(_ scenario: String) async throws {
            let control = URL(string: endpoint + "/__closed/" + scenario)!
            let end = ProcessInfo.processInfo.systemUptime + 2
            while ProcessInfo.processInfo.systemUptime < end {
                let (_, response) = try await URLSession.shared.data(from: control)
                if (response as? HTTPURLResponse)?.statusCode == 200 { return }
                try await Task.sleep(nanoseconds: 20_000_000)
            }
            throw CheckFailed("\(scenario) did not release the socket within two seconds")
        }
        func test(_ scenario: String, timeout: TimeInterval = 4, limit: Int = 256,
                  transport: URLSessionTransport? = nil, _ body: (StreamsClient) async throws -> Void) async throws {
            let sdk = try StreamsClient(ClientConfig(endpoint: endpoint, transport: transport, token: { "streaming-test" },
                timeout: timeout, baseDelay: 0, maxDelay: 0, middleware: [{ request in
                    var request = request
                    request.headers["x-scenario"] = scenario
                    return request
                }], maxStreamEventBytes: limit))
            defer { sdk.close() }
            do { try await body(sdk) }
            catch { throw CheckFailed("\(scenario): \(error)") }
        }
        for vector in vectors.cases {
            try await test(vector.name, limit: vector.limit ?? 256) { sdk in
                let stream = try await sdk.watch()
                defer { stream.cancel() }
                try check(stream.metadata.status == 200, vector.name)
                var values: [Streams.Progress] = []
                func consume() async throws {
                    if vector.name == "item" {
                        var iterator = stream.makeAsyncIterator()
                        var duplicate = stream.makeAsyncIterator()
                        try await fails(StreamProtocolError.self, { _ = try await duplicate.next() }) { error in
                            try check(error.message == "A response stream has one consumer", vector.name)
                        }
                        while let value = try await iterator.next() { values.append(value) }
                    } else {
                        for try await value in stream { values.append(value) }
                    }
                }
                if vector.valid { try await consume() }
                else { try await fails(StreamProtocolError.self, consume) }
                try check(values.count == vector.items, vector.name)
                if vector.name == "unknown-union" {
                    guard case .unknownVariant = values[0] else { throw CheckFailed(vector.name) }
                }
                if vector.name == "multiline-cr" {
                    guard case .ready("café") = values[0] else { throw CheckFailed(vector.name) }
                }
            }
        }
        try await test("multi") { sdk in
            let stream = try await sdk.publish(PublishInput(topic: "news", accept: "text/event-stream; crucible-stream=1"))
            var items: [Streams.Progress] = []
            for try await item in stream { items.append(item) }
            guard items.count == 2, case .ready("first") = items[0],
                  case .update(let item) = items[1], item?.text == "done" else { throw CheckFailed("typed POST") }
        }
        try await test("unsafe-opening") { sdk in
            try await fails(WorkFailed.self, { _ = try await sdk.publish(PublishInput(topic: "news")) }) { error in
                try check(error.metadata.status == 503 && error.message == "cannot publish",
                    "non-idempotent POST failure")
            }
        }
        for encoding in ["gzip", "deflate"] {
            try await test(encoding) { sdk in
                try await fails(ValidationError.self, { _ = try await sdk.watch() }) { error in
                    try check(error.message == "bad input" && error.metadata.status == 400 &&
                        error.metadata.name == "ValidationError", encoding)
                }
            }
        }
        try await test("late") { sdk in
            let stream = try await sdk.watch()
            var count = 0
            try await fails(HeaderFailure.self, {
                for try await _ in stream { count += 1 }
            }) { error in
                try check(count == 1 && error.message == "late" &&
                    error.reason == .broken &&
                    error.metadata.docURL == "https://docs.example.test/errors/HeaderFailure",
                    "typed terminal error")
            }
        }
        for scenario in ["unsupported-profile", "large-frame", "large-error", "malformed-late", "body-io"] {
            try await test(scenario) { sdk in
                try await fails(StreamProtocolError.self, {
                    for try await _ in try await sdk.watch() {}
                }) { error in
                    if scenario == "body-io" { try check(error.underlying != nil, scenario) }
                }
            }
        }
        try await test("corrupt-gzip") { sdk in
            do {
                let response = try await sdk.watch()
                response.cancel()
                throw CheckFailed("A corrupt opening error was accepted as a success")
            } catch is StreamProtocolError {
                // Foundation reported a content decoding error.
            } catch let error as ValidationError {
                // Darwin URLSession can expose the decoded body without
                // reporting a corrupt gzip footer.
                #if os(Linux)
                throw error
                #else
                try check(error.metadata.name == "ValidationError" && error.metadata.status == 400,
                    "The opening error kept its HTTP identity")
                #endif
            }
        }
        for scenario in ["retry", "opening-io", "trailing-profile"] {
            try await test(scenario) { sdk in
                for try await _ in try await sdk.watch() { throw CheckFailed(scenario) }
            }
        }
        let defaultConfig = ClientConfig.init(endpoint:transport:token:maxAttempts:timeout:baseDelay:maxDelay:headers:middleware:)
        try check(defaultConfig(nil, nil, nil, 3, 30, 0.1, 20, [:], []).maxStreamEventBytes == 1024 * 1024,
                  "original configuration initializer")
        let shared = URLSessionTransport()
        defer { shared.close() }
        try await test("sdk-close", timeout: 12, transport: shared) { sdk in
            let stream = try await sdk.watch()
            sdk.close()
            try await fails(CancellationError.self, {
                _ = try await sdk.publish(PublishInput(topic: "news"))
            })
            try await waitForDisconnect("sdk-close")
            var iterator = stream.makeAsyncIterator()
            try await fails(CancellationError.self, { _ = try await iterator.next() })
        }
        try await test("shared-transport", transport: shared) { sdk in
            let stream = try await sdk.watch()
            var iterator = stream.makeAsyncIterator()
            let end = try await iterator.next()
            try check(end == nil, "closing an SDK must leave its shared transport open")
        }
        try await test("transport-close", timeout: 12, transport: shared) { sdk in
            let stream = try await sdk.watch()
            shared.close()
            try await waitForDisconnect("transport-close")
            var iterator = stream.makeAsyncIterator()
            try await fails(CancellationError.self, { _ = try await iterator.next() })
        }
        try await test("close-unread") { sdk in
            let stream = try await sdk.watch()
            stream.cancel()
            try await waitForDisconnect("close-unread")
        }
        try await test("close-item") { sdk in
            let stream = try await sdk.watch()
            for try await item in stream {
                guard case .ready("first") = item else { throw CheckFailed("first item before EOF") }
                stream.cancel()
                try await waitForDisconnect("close-item")
                return
            }
            throw CheckFailed("Missing first item")
        }
        try await test("cancel") { sdk in
            let stream = try await sdk.watch()
            let task = Task {
                for try await _ in stream {}
            }
            try await Task.sleep(nanoseconds: 150_000_000)
            task.cancel()
            try await fails(CancellationError.self, { try await task.value })
        }
        try await test("deadline", timeout: 0.5) { sdk in
            let stream = try await sdk.watch()
            try await Task.sleep(nanoseconds: 600_000_000)
            try await fails(TimeoutError.self, {
                for try await _ in stream {}
            })
        }
        print("Swift stream profile, modeled errors, socket release and deadline passed")
    }
}
