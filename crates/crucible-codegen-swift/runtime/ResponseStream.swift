import Foundation

/// One open, single-consumer response. Cancel it if you keep a reference
/// after leaving the loop, or if you abandon it before iteration.
public final class ResponseStream<Element: Sendable>: AsyncSequence, Sendable {
    public struct Iterator: AsyncIteratorProtocol, Sendable {
        fileprivate let stream: ResponseStream<Element>?
        public mutating func next() async throws -> Element? {
            guard let stream else { throw StreamProtocolError("A response stream has one consumer") }
            return try await stream.cursor.next()
        }
    }

    public let metadata: HTTPResponse
    private let cursor: StreamCursor<Element>
    private let body: StreamHTTPBody
    private let state = StreamClaim()
    private let timer: Task<Void, Never>

    internal init(metadata: HTTPResponse, body: StreamHTTPBody, deadline: TimeInterval,
                  limit: Int, decode: @escaping @Sendable (JSONValue) throws -> Element,
                  lateError: @escaping @Sendable (JSONValue) throws -> any ServiceError) {
        self.metadata = metadata
        self.body = body
        cursor = StreamCursor(body: body, deadline: deadline, limit: limit, decode: decode, lateError: lateError)
        timer = Task { [weak body] in
            do {
                try await sleep(seconds: Swift.max(0, deadline - ProcessInfo.processInfo.systemUptime))
                body?.cancel(TimeoutError())
            } catch {}
        }
    }

    public func makeAsyncIterator() -> Iterator {
        Iterator(stream: state.claim() ? self : nil)
    }

    /// Stops the request and releases its resources, including before consumption.
    public func cancel() {
        timer.cancel()
        body.cancel()
    }

    deinit { cancel() }
}

private final class StreamClaim: @unchecked Sendable {
    private let lock = NSLock()
    private var claimed = false
    func claim() -> Bool {
        lock.lock()
        defer { lock.unlock() }
        if claimed { return false }
        claimed = true
        return true
    }
}

fileprivate actor StreamCursor<Element: Sendable> {
    let body: StreamHTTPBody
    let deadline: TimeInterval
    let decode: @Sendable (JSONValue) throws -> Element
    let lateError: @Sendable (JSONValue) throws -> any ServiceError
    var frames: StreamFrames
    var data = Data()
    var terminalError: (any ServiceError)?
    var reading = false
    var finished = false

    init(body: StreamHTTPBody, deadline: TimeInterval, limit: Int,
         decode: @escaping @Sendable (JSONValue) throws -> Element,
         lateError: @escaping @Sendable (JSONValue) throws -> any ServiceError) {
        self.body = body
        self.deadline = deadline
        self.decode = decode
        self.lateError = lateError
        frames = StreamFrames(limit: limit)
    }

    func next() async throws -> Element? {
        if finished { return nil }
        if reading {
            let error = StreamProtocolError("Concurrent stream reads")
            body.cancel(error)
            throw error
        }
        reading = true
        defer { reading = false }
        do {
            while true {
                try check()
                if data.isEmpty {
                    guard let next = try await body.next() else {
                        try check()
                        try frames.finish()
                        finished = true
                        if let terminalError { throw terminalError }
                        return nil
                    }
                    data = next
                    continue
                }
                var consumed = 0
                var item: Element?
                for byte in data {
                    consumed += 1
                    guard let (event, raw) = try frames.push(byte) else { continue }
                    let json = try JSONValue(data: raw)
                    switch event {
                    case "", "message":
                        _ = try json.object
                        item = try decode(json)
                    case "crucible.complete":
                        guard try json.object.isEmpty else { throw StreamProtocolError("Invalid completion") }
                        frames.terminal = true
                    case "crucible.error":
                        terminalError = try lateError(json)
                        frames.terminal = true
                    default: throw StreamProtocolError("Unknown event")
                    }
                    if item != nil { break }
                }
                data = data.dropFirst(consumed)
                try check()
                if let item { return item }
            }
        } catch {
            finished = true
            do { try check() }
            catch {
                body.cancel(error)
                throw error
            }
            if let error = error as? any ServiceError { throw error }
            let protocolError = error as? StreamProtocolError ?? StreamProtocolError("Invalid or interrupted response stream")
            body.cancel(protocolError)
            throw protocolError
        }
    }

    private func check() throws {
        if ProcessInfo.processInfo.systemUptime >= deadline { throw TimeoutError() }
        try Task.checkCancellation()
        try body.checkCancellation()
    }
}
