import Foundation
import XCTest
@testable import Streams

final class StreamFrameTests: XCTestCase {
    func testDelayedLFCountsAgainstPhysicalFrameLimit() throws {
        var frames = StreamFrames(limit: 256)
        let comment = ": " + String(repeating: "x", count: 251) + "\r\n\r"
        XCTAssertEqual(comment.utf8.count, 256)
        for byte in comment.utf8 {
            XCTAssertNil(try frames.push(byte))
        }
        XCTAssertThrowsError(try frames.push(10)) {
            XCTAssertTrue($0 is StreamProtocolError)
        }
    }

    func testCompressedOpeningErrorDistinguishesTransportAndDecoderFailures() {
        XCTAssertTrue(openingBodyFailure(URLError(.networkConnectionLost), encoded: true) is NetworkError)
        XCTAssertTrue(openingBodyFailure(URLError(.cannotDecodeContentData), encoded: true) is StreamProtocolError)
    }
}
