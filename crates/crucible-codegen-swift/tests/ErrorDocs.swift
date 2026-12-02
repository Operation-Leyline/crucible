import Foundation
import Docs

struct Vector: Decodable {
    let name: String
    let status: Int
    let header: String?
    let docUrl: String?
    let typed: Bool?
}

@main struct DocsConsumer {
    static func main() async throws {
        let cases = try JSONDecoder().decode([Vector].self, from: Data(contentsOf: URL(fileURLWithPath: CommandLine.arguments[2])))
        for (index, vector) in cases.enumerated() {
            let client = try TroubleshootingClient(ClientConfig(endpoint: CommandLine.arguments[1], maxAttempts: 1, headers: ["x-case": String(index)]))
            var retained: (any ServiceError)?
            do {
                let output = try await client.inspect()
                if vector.status == 200 {
                    precondition(output.detail == "from body", "\(vector.name): body detail")
                    precondition(output.reasonPresence.isSet == (vector.header != nil) && output.reason?.rawValue == vector.header, "\(vector.name): output reason")
                    client.close()
                    continue
                }
                preconditionFailure("Expected failure for \(vector.name)")
            } catch let error as any ServiceError {
                if vector.status == 200 { throw error }
                retained = error
                precondition(error.docURL == vector.docUrl, "\(vector.name): \(error.docURL ?? "nil") != \(vector.docUrl ?? "nil")")
                if let typed = vector.typed {
                    precondition(!(error is UnknownServiceError) == typed, "Wrong typed error for \(vector.name)")
                }
                if let modeled = error as? HeaderError {
                    precondition(modeled.reasonPresence.isSet == (vector.header != nil) && modeled.reason?.rawValue == vector.header, "\(vector.name): error reason")
                }
                if ["document-empty", "document-whitespace", "document-null"].contains(vector.name) {
                    let payload = (error as! DocumentPayloadError).dataPresence
                    precondition(payload.isSet == (vector.name == "document-null"), "\(vector.name): document presence")
                    if vector.name == "document-null" {
                        guard case .null = payload else { preconditionFailure("Explicit document null") }
                    }
                }
                if vector.name.hasPrefix("required-document-") {
                    precondition(error.metadata.status == 426 && error.metadata.name == "RequiredDocumentError" &&
                        error.metadata.headers["x-error-reason"] == ["access/needed"], "\(vector.name): lost HTTP metadata")
                    if let error = error as? RequiredDocumentError {
                        let explicitNull = vector.name == "required-document-null"
                        precondition(error.data == (explicitNull ? .null : .object(["sent": .bool(true)])),
                            "\(vector.name): wrong document value")
                        precondition(error.fallback == (explicitNull ? .null : .string("default")) && error.nullDefault == .null,
                            "\(vector.name): wrong document default")
                    }
                }
            }
            client.close()
            precondition(retained?.docURL == vector.docUrl, "URL lifetime")
        }
        let original = Denied(message: "denied", detail: .access)
        var copy = original
        copy.detail = .empty
        precondition(original.docURL == "https://docs.example.test/errors/Denied/reason-access%2Fneeded")
        precondition(copy.docURL == "https://docs.example.test/errors/Denied/reason-")
    }
}
