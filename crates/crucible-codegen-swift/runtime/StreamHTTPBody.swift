import Foundation
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif

/// A single-use SSE response is opened with a dedicated session so it can
/// cancel its own I/O without invalidating a caller's pooled unary transport.
internal final class StreamHTTPBody: NSObject, URLSessionDataDelegate, @unchecked Sendable {
    private let condition = NSCondition()
    private var session: URLSession?
    private var task: URLSessionDataTask?
    private var opening: CheckedContinuation<HTTPResponse, any Error>?
    private var reader: CheckedContinuation<Data?, any Error>?
    private var pending: Data?
    private var outcome: Result<Void, any Error>?
    private var abortReason: (any Error)?
    private var untrack: (@Sendable () -> Void)?
    private var timer: Task<Void, Never>?

    func armDeadline(_ deadline: TimeInterval) {
        let timer = Task { [weak self] in
            do {
                try await sleep(seconds: max(0, deadline - ProcessInfo.processInfo.systemUptime))
                self?.cancel(TimeoutError())
            } catch {}
        }
        condition.lock()
        if outcome == nil {
            self.timer = timer
            condition.unlock()
        } else {
            condition.unlock()
            timer.cancel()
        }
    }

    func track(in transport: URLSessionTransport) throws {
        let untrack = try transport.trackStream { [weak self] in self?.cancel() }
        condition.lock()
        if outcome == nil {
            self.untrack = untrack
            condition.unlock()
        } else {
            condition.unlock()
            untrack()
        }
    }

    func open(_ request: HTTPRequest, timeout: TimeInterval) async throws -> HTTPResponse {
        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                condition.lock()
                defer { condition.unlock() }
                if let outcome {
                    continuation.resume(throwing: outcome.failure ?? CancellationError())
                    return
                }
                let settings = URLSessionConfiguration.ephemeral
                settings.httpShouldSetCookies = false
                settings.urlCache = nil
                settings.requestCachePolicy = .reloadIgnoringLocalCacheData
                settings.timeoutIntervalForRequest = ceil(timeout) + 1
                settings.timeoutIntervalForResource = ceil(timeout) + 1
                let queue = OperationQueue()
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
                condition.lock()
                defer { condition.unlock() }
                if let pending {
                    self.pending = nil
                    condition.signal()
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
        condition.lock()
        defer { condition.unlock() }
        if let abortReason { throw abortReason }
    }

    private func finish(_ result: Result<Void, any Error>, abort: Bool) {
        condition.lock()
        if abort {
            pending = nil
            if abortReason == nil { abortReason = result.failure }
        }
        guard outcome == nil else { condition.unlock(); return }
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
        self.untrack = nil
        self.timer = nil
        condition.broadcast()
        condition.unlock()
        untrack?()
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
        condition.lock()
        let continuation = opening
        opening = nil
        continuation?.resume(returning: HTTPResponse(status: response.statusCode, headers: headers))
        condition.unlock()
        completionHandler(continuation == nil ? .cancel : .allow)
    }

    func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive data: Data) {
        // Hold at most one queued chunk. The per-response delegate queue is
        // woken by consumer demand, cancellation, or the independent deadline.
        condition.lock()
        while pending != nil && outcome == nil { condition.wait() }
        guard outcome == nil else { condition.unlock(); return }
        let continuation = reader
        reader = nil
        if continuation == nil { pending = data }
        condition.unlock()
        continuation?.resume(returning: data)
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
