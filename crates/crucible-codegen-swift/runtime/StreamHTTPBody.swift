import Foundation
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif

/// A single-use SSE response is opened with a dedicated session so it can
/// cancel its own I/O without invalidating a caller's pooled unary transport.
internal final class StreamHTTPBody: Foundation.NSObject, URLSessionDataDelegate, @unchecked Sendable {
    private let lock = Foundation.NSLock()
    private let limit: Int
    private var readAheadLimit: Int
    private var session: URLSession?
    private var task: URLSessionDataTask?
    private var opening: CheckedContinuation<HTTPResponse, any Error>?
    private var reader: CheckedContinuation<Data?, any Error>?
    private var pending = Data()
    private var outcome: Result<Void, any Error>?
    private var abortReason: (any Error)?
    private var untrack: [@Sendable () -> Void] = []
    private var timer: Task<Void, Never>?

    init(limit: Int) {
        self.limit = limit
        // URLSession enqueues callbacks independently of consumer demand.
        // Stop the transfer if an idle consumer falls this far behind.
        readAheadLimit = Swift.max(limit, 4 * 1024 * 1024)
    }

    func armDeadline(_ deadline: TimeInterval) {
        let timer = Task { [weak self] in
            do {
                try await sleep(seconds: max(0, deadline - ProcessInfo.processInfo.systemUptime))
                self?.cancel(TimeoutError())
            } catch {}
        }
        lock.lock()
        if outcome == nil {
            self.timer = timer
            lock.unlock()
        } else {
            lock.unlock()
            timer.cancel()
        }
    }

    func track(in registrations: StreamRegistrations) throws {
        let untrack = try registrations.register { [weak self] in self?.cancel() }
        lock.lock()
        if outcome == nil {
            self.untrack.append(untrack)
            lock.unlock()
        } else {
            lock.unlock()
            untrack()
        }
    }

    func open(_ request: HTTPRequest, timeout: TimeInterval) async throws -> HTTPResponse {
        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                lock.lock()
                defer { lock.unlock() }
                if let outcome {
                    continuation.resume(throwing: outcome.failure ?? CancellationError())
                    return
                }
                let settings = URLSessionConfiguration.ephemeral
                settings.httpShouldSetCookies = false
                settings.urlCache = nil
                settings.requestCachePolicy = .reloadIgnoringLocalCacheData
                settings.timeoutIntervalForRequest = timeout
                settings.timeoutIntervalForResource = timeout
                let queue = Foundation.OperationQueue()
                queue.maxConcurrentOperationCount = 1
                let session = URLSession(configuration: settings, delegate: self, delegateQueue: queue)
                var native = URLRequest(url: request.url)
                native.httpMethod = request.method
                native.httpBody = request.body
                for (key, value) in request.headers { native.setValue(value, forHTTPHeaderField: key) }
                let task = session.dataTask(with: native)
                self.opening = continuation
                self.session = session
                self.task = task
                task.resume()
            }
        } onCancel: { self.cancel() }
    }

    func next() async throws -> Data? {
        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                lock.lock()
                defer { lock.unlock() }
                if !pending.isEmpty {
                    let pending = pending
                    self.pending = Data()
                    continuation.resume(returning: pending)
                } else if let outcome {
                    continuation.resume(with: outcome.map { nil })
                } else {
                    precondition(reader == nil)
                    reader = continuation
                }
            }
        } onCancel: { self.cancel() }
    }

    func cancel(_ error: any Error = CancellationError()) {
        finish(.failure(error), abort: true)
    }

    func checkCancellation() throws {
        lock.lock()
        defer { lock.unlock() }
        if let abortReason { throw abortReason }
    }

    private func finish(_ result: Result<Void, any Error>, abort: Bool) {
        lock.lock()
        if abort {
            pending = Data()
            if abortReason == nil { abortReason = result.failure }
        }
        guard outcome == nil else { lock.unlock(); return }
        outcome = result
        let open = opening
        let read = reader
        let session = session
        let task = task
        let untrack = untrack
        let timer = timer
        opening = nil
        reader = nil
        self.session = nil
        self.task = nil
        self.untrack.removeAll()
        self.timer = nil
        lock.unlock()
        untrack.forEach { $0() }
        timer?.cancel()
        if abort { task?.cancel(); session?.invalidateAndCancel() }
        else { session?.finishTasksAndInvalidate() }
        open?.resume(throwing: result.failure ?? StreamProtocolError("Missing HTTP response"))
        read?.resume(with: result.map { nil })
    }

    func urlSession(_ session: URLSession, dataTask: URLSessionDataTask,
                    didReceive response: URLResponse,
                    completionHandler: @escaping @Sendable (URLSession.ResponseDisposition) -> Void) {
        guard let response = response as? HTTPURLResponse else { completionHandler(.cancel); return }
        var headers: [String: [String]] = [:]
        for (name, value) in response.allHeaderFields {
            headers[String(describing: name).lowercased()] = [String(describing: value)]
        }
        lock.lock()
        if !(200..<300).contains(response.statusCode) { readAheadLimit = limit }
        let continuation = opening
        opening = nil
        continuation?.resume(returning: HTTPResponse(status: response.statusCode, headers: headers))
        lock.unlock()
        completionHandler(continuation == nil ? .cancel : .allow)
    }

    func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive data: Data) {
        receive(data)
    }

    func receive(_ data: Data) {
        lock.lock()
        guard outcome == nil else { lock.unlock(); return }
        guard data.count <= readAheadLimit - pending.count else {
            lock.unlock()
            cancel(StreamProtocolError("Unread response data exceeds buffer limit"))
            return
        }
        let continuation = reader
        reader = nil
        if let continuation {
            lock.unlock()
            continuation.resume(returning: data)
        } else {
            pending.append(data)
            lock.unlock()
        }
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: (any Error)?) {
        finish(error.map { .failure($0) } ?? .success(()), abort: false)
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest, completionHandler: @escaping @Sendable (URLRequest?) -> Void) {
        completionHandler(nil)
    }
}

private extension Result {
    var failure: Failure? {
        if case let .failure(error) = self { return error }
        return nil
    }
}
