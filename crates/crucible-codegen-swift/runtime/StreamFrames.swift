import Foundation

/// The response did not follow the Crucible JSON-over-SSE profile.
public struct StreamProtocolError: Error, Sendable, CustomStringConvertible {
    public let message: String
    /// The transport error, when a network interruption invalidated the stream.
    public let underlying: (any Error)?
    public var description: String { "StreamProtocolError: " + message }
    public init(_ message: String, underlying: (any Error)? = nil) {
        self.message = message
        self.underlying = underlying
    }
}

internal func validateStreamProfile(_ response: HTTPResponse) throws {
    let parts = (response.header("content-type") ?? "").split(separator: ";", omittingEmptySubsequences: false)
    guard parts.first?.trimmingCharacters(in: .whitespaces).lowercased() == "text/event-stream",
          response.header("content-encoding").map({ $0.trimmingCharacters(in: .whitespaces).lowercased() == "identity" }) ?? true else {
        throw StreamProtocolError("Unsupported response media type or encoding")
    }
    var parameters: [String: String] = [:]
    for part in parts.dropFirst() {
        if part.trimmingCharacters(in: .whitespaces).isEmpty { continue }
        let entry = part.split(separator: "=", maxSplits: 1, omittingEmptySubsequences: false)
        guard entry.count == 2 else { throw StreamProtocolError("Invalid media type parameter") }
        let name = entry[0].trimmingCharacters(in: .whitespaces).lowercased()
        let text = entry[1].trimmingCharacters(in: .whitespaces)
        let token = text.first == "\"" && text.last == "\"" && text.count >= 2
            ? String(text.dropFirst().dropLast()) : text
        guard !name.isEmpty, !token.isEmpty, !token.contains("\""), parameters.updateValue(token, forKey: name) == nil else {
            throw StreamProtocolError("Invalid or duplicate media type parameter")
        }
    }
    guard parameters["crucible-stream"] == "1",
          parameters["charset"]?.lowercased() ?? "utf-8" == "utf-8" else {
        throw StreamProtocolError("Unsupported stream profile")
    }
}

internal struct StreamFrames {
    let limit: Int
    private var size = 0
    private var crSize = 0
    private var cr = false
    private var first = true
    private var line: [UInt8] = []
    private var event = ""
    private var fields: [String] = []
    var terminal = false

    init(limit: Int) { self.limit = limit }

    mutating func push(_ byte: UInt8) throws -> (String, Data)? {
        if cr {
            cr = false
            if byte == 10 {
                if crSize >= limit { throw StreamProtocolError("SSE frame exceeds byte limit") }
                if size != 0 { size += 1 }
                return nil
            }
        }
        guard !terminal else { throw StreamProtocolError("Bytes after terminal event") }
        size += 1
        guard size <= limit else { throw StreamProtocolError("SSE frame exceeds byte limit") }
        guard byte == 10 || byte == 13 else { line.append(byte); return nil }
        cr = byte == 13
        crSize = size
        let hasBOM = first && line.starts(with: [0xef, 0xbb, 0xbf])
        first = false
        guard let decoded = String(bytes: line.dropFirst(hasBOM ? 3 : 0), encoding: .utf8) else {
            throw StreamProtocolError("Invalid SSE UTF-8")
        }
        line.removeAll(keepingCapacity: true)
        if decoded.isEmpty {
            let name = event
            let values = fields
            event = ""
            fields = []
            size = 0
            if !values.isEmpty { return (name, Data(values.joined(separator: "\n").utf8)) }
            if !name.isEmpty && name != "message" { throw StreamProtocolError("Control event has no data") }
            return nil
        }
        if decoded.first == ":" { return nil }
        let parts = decoded.split(separator: ":", maxSplits: 1, omittingEmptySubsequences: false)
        var value = parts.count == 2 ? parts[1] : ""
        if value.first == " " { value = value.dropFirst() }
        switch parts[0] {
        case "event": event = String(value)
        case "data": fields.append(String(value))
        default: break
        }
        return nil
    }

    func finish() throws {
        guard size == 0 else { throw StreamProtocolError("Incomplete SSE frame") }
        guard terminal else { throw StreamProtocolError("EOF without terminal event") }
    }
}
