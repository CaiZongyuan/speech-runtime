import SpeechRuntime
import XCTest

final class HostPCMStreamTests: XCTestCase {
    private func expectError(_ expected: PCMError, file: StaticString = #filePath, line: UInt = #line,
                             _ operation: () throws -> Void) {
        do {
            try operation()
            XCTFail("Expected \(expected)", file: file, line: line)
        } catch let error as PCMError {
            XCTAssertEqual(error, expected, file: file, line: line)
        } catch {
            XCTFail("Unexpected error: \(error)", file: file, line: line)
        }
    }

    func testRouteChangeAndFault() throws {
        let stream = try HostPCMStream(clock: 1)
        var mono = [Int16](repeating: 0, count: 160)
        let initial = PCMFrame(clock: 1, firstFrame: 0, timestampNs: 0, sampleRate: 16000, channels: 1)
        try mono.withUnsafeBufferPointer { try stream.accept($0, frame: initial) }
        mono[0] = 7
        try stream.suspend(.routeChanged)
        expectError(.status(8)) { try stream.resume(clock: 1) }
        try stream.resume(clock: 2)
        expectError(.status(8)) {
            try mono.withUnsafeBufferPointer { try stream.accept($0, frame: initial) }
        }
        let stereo = [Float](repeating: 0, count: 480)
        try stereo.withUnsafeBufferPointer { samples in
            let gap = PCMFrame(clock: 2, firstFrame: 0, timestampNs: 10_000_000,
                               sampleRate: 24000, channels: 2)
            expectError(.status(9)) { try stream.accept(samples, frame: gap) }
            let resumed = PCMFrame(clock: 2, firstFrame: 0, timestampNs: 10_000_000,
                                   sampleRate: 24000, channels: 2, discontinuity: true)
            try stream.accept(samples, frame: resumed)
        }
        try stream.fault(.permissionDenied)
        expectError(.status(6)) { try stream.resume(clock: 3) }
        try stream.reset()
        try stream.resume(clock: 3)
        try stream.close()
        try stream.close()
        expectError(.closed) { try stream.reset() }
    }
}
