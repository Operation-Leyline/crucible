import Foundation

extension ClientRuntime {
    func openStream<Input: WireCodable, Output: WireCodable>(_ name: String, input: Input,
        as: Output.Type) async throws -> ResponseStream<Output> {
        let deadline = ProcessInfo.processInfo.systemUptime + config.timeout
        let op = try operation(name)
        let values = try op["input"]?.text.map { try codec.encode($0, input) } ?? .object([:])
        let prepared = try prepare(name, op, input: values)
        guard let transport = transport as? URLSessionTransport else {
            throw WireError("Configured transport does not support response streaming")
        }
        let limit = config.maxStreamEventBytes
        let target = try op["output"]!.string
        let remaining = deadline - ProcessInfo.processInfo.systemUptime
        guard remaining > 0 else { throw TimeoutError() }
        return try await withDeadline(remaining) { [self] in
            let safe = op["safe"]?.flag == true
            for attempt in 1...config.maxAttempts {
                var request = try await request(for: prepared)
                if request.headers["accept"] == nil { request.headers["accept"] = "text/event-stream" }
                request.headers["accept-encoding"] = "identity"
                let body = StreamHTTPBody(limit: limit)
                let metadata: HTTPResponse
                do {
                    try body.track(in: streams)
                    try body.track(in: transport.streams)
                    metadata = try await body.open(request, timeout: transport.timeout)
                } catch {
                    body.cancel()
                    try Task.checkCancellation()
                    if error is CancellationError { throw error }
                    guard safe && attempt < config.maxAttempts else { throw NetworkError(underlying: error) }
                    try await sleep(seconds: retryDelay(attempt, header: nil))
                    continue
                }
                do {
                    try Task.checkCancellation()
                    try body.checkCancellation()
                    if (200..<300).contains(metadata.status) {
                        try validateStreamProfile(metadata)
                        return ResponseStream(metadata: metadata, body: body, deadline: deadline, limit: limit,
                            decode: { [codec] value in
                                try codec.decode(target, codec.document(target, value, encode: false), as: Output.self)
                            }, lateError: { [self] value in
                                try streamError(op, metadata, value)
                            })
                    }
                    let response: HTTPResponse
                    do {
                        response = try await readOpeningError(metadata, body: body, limit: limit)
                    } catch let error as NetworkError {
                        body.cancel()
                        guard safe && attempt < config.maxAttempts else { throw error }
                        try await sleep(seconds: retryDelay(attempt, header: metadata.header("retry-after")))
                        continue
                    }
                    let error = failure(op, response)
                    let classification = error.metadata
                    let retry = classification.throttling || safe && (classification.retryable || [500, 502, 503, 504].contains(response.status))
                    guard retry && attempt < config.maxAttempts else { throw error }
                    try await sleep(seconds: retryDelay(attempt, header: response.header("retry-after")))
                } catch {
                    body.cancel()
                    throw error
                }
            }
            throw WireError("No request attempt")
        }
    }

    private func readOpeningError(_ metadata: HTTPResponse, body: StreamHTTPBody, limit: Int) async throws -> HTTPResponse {
        let encoding = metadata.header("content-encoding")?.trimmingCharacters(in: .whitespaces).lowercased() ?? "identity"
        guard ["identity", "gzip", "deflate"].contains(encoding) else {
            throw StreamProtocolError("Unsupported opening error encoding")
        }
        if let length = metadata.header("content-length").flatMap(Int.init), length > limit {
            throw StreamProtocolError("Opening error exceeds byte limit")
        }
        var data = Data()
        do {
            // URLSession decodes gzip and deflate as it receives them.
            while let chunk = try await body.next() {
                try Task.checkCancellation()
                guard chunk.count <= limit - data.count else {
                    throw StreamProtocolError("Opening error exceeds byte limit")
                }
                data.append(chunk)
            }
        } catch {
            try Task.checkCancellation()
            try body.checkCancellation()
            if let error = error as? StreamProtocolError { throw error }
            throw openingBodyFailure(error, encoded: encoding != "identity")
        }
        return HTTPResponse(status: metadata.status, headers: metadata.headers, body: data)
    }

    private func streamError(_ op: JSONValue, _ response: HTTPResponse, _ envelope: JSONValue) throws -> any ServiceError {
        guard let name = envelope["type"]?.text, !name.isEmpty,
              let number = envelope["status"], let text = try? number.number,
              let code = Int(text), (400...599).contains(code),
              let fields = envelope["error"] else {
            throw StreamProtocolError("Invalid terminal error identity or status")
        }
        _ = try fields.object
        let targets = ((try? op["errors"]?.array) ?? []).compactMap(\.text)
        let target = targets.first { id in
            guard let shape = try? codec.shape(id) else { return false }
            return (shape["error"]?["wireCode"]?.text ?? shape["name"]?.text) == name
        }
        let traits = target.flatMap { try? codec.shape($0)["error"] }
        let metadata = ErrorMetadata(name: name, message: fields["message"]?.text ?? "HTTP \(code)",
            status: code, requestID: response.header("x-request-id"), headers: response.headers,
            retryable: traits?["retryable"]?.flag == true, throttling: traits?["throttling"]?.flag == true)
        if let target {
            return try ModeledErrors.decode(target, value: codec.document(target, fields, encode: false),
                codec: codec, metadata: metadata)
        }
        return UnknownServiceError(metadata: metadata)
    }
}

// Foundation can perform content decoding before delivering body data. Keep
// transport errors retryable when Foundation identifies them as such.
internal func openingBodyFailure(_ error: any Error, encoded: Bool) -> any Error {
    let transportCodes: Set<URLError.Code> = [
        .networkConnectionLost, .notConnectedToInternet, .cannotConnectToHost, .timedOut,
    ]
    if !encoded || (error as? URLError).map({ transportCodes.contains($0.code) }) == true {
        return NetworkError(underlying: error)
    }
    return StreamProtocolError("Invalid or interrupted compressed opening error", underlying: error)
}
