import SpeechRuntime
import XCTest

final class HostPCMStreamTests: XCTestCase {
    func testRouteChangeAndFault() throws {
        let stream = try HostPCMStream(clock: 1)
        var mono = [Int16](repeating: 0, count: 160)
        let initial = PCMFrame(clock: 1, firstFrame: 0, timestampNs: 0, sampleRate: 16000, channels: 1)
        try mono.withUnsafeBufferPointer { try stream.accept($0, frame: initial) }
        mono[0] = 7
        try stream.suspend(.routeChanged)
        XCTAssertThrowsError(try stream.resume(clock: 1)) {
            XCTAssertEqual($0 as? PCMError, .status(8))
        }
        try stream.resume(clock: 2)
        mono.withUnsafeBufferPointer { samples in
            XCTAssertThrowsError(try stream.accept(samples, frame: initial)) {
                XCTAssertEqual($0 as? PCMError, .status(8))
            }
        }
        let stereo = [Float](repeating: 0, count: 480)
        try stereo.withUnsafeBufferPointer { samples in
            let gap = PCMFrame(clock: 2, firstFrame: 0, timestampNs: 10_000_000,
                               sampleRate: 24000, channels: 2)
            XCTAssertThrowsError(try stream.accept(samples, frame: gap)) {
                XCTAssertEqual($0 as? PCMError, .status(9))
            }
            let resumed = PCMFrame(clock: 2, firstFrame: 0, timestampNs: 10_000_000,
                                   sampleRate: 24000, channels: 2, discontinuity: true)
            try stream.accept(samples, frame: resumed)
        }
        try stream.fault(.permissionDenied)
        XCTAssertThrowsError(try stream.resume(clock: 3)) {
            XCTAssertEqual($0 as? PCMError, .status(6))
        }
        try stream.reset()
        try stream.resume(clock: 3)
        try stream.close()
        try stream.close()
        XCTAssertThrowsError(try stream.reset()) {
            XCTAssertEqual($0 as? PCMError, .closed)
        }
    }
}
