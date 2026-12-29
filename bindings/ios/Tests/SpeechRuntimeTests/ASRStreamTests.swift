import Foundation
import SpeechRuntime
import XCTest

final class ASRStreamTests: XCTestCase {
    private func onWorker(_ work: @escaping @Sendable () throws -> Void) {
        let completed = expectation(description: "ASR worker returned")
        Thread.detachNewThread {
            defer { completed.fulfill() }
            do {
                try work()
            } catch {
                XCTFail("Unexpected worker error: \(error)")
            }
        }
        wait(for: [completed], timeout: 60)
    }

    func testRejectsMainThreadBeforeOpening() {
        let completed = expectation(description: "Main thread rejected")
        DispatchQueue.main.async {
            XCTAssertThrowsError(try ASRStream.withSession(modelDirectory: ".", language: .en) { _ in
                XCTFail("Unexpected session")
            }) { error in
                XCTAssertEqual(error as? ASRError, .mainThread)
            }
            completed.fulfill()
        }
        wait(for: [completed], timeout: 5)
    }

    func testInvalidOptionsAndMissingModelOnWorker() {
        onWorker {
            let missing = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString).path
            let cases: [(String, UInt32, Int32)] = [(".", 1, 2), (missing, 33, 2), (missing, 1, 26)]
            for (path, threads, status) in cases {
                XCTAssertThrowsError(try ASRStream.withSession(modelDirectory: path, language: .zhHant,
                                                               threads: threads) { _ in
                    XCTFail("Unexpected session")
                }) { error in
                    XCTAssertEqual(error as? ASRError, .status(status))
                }
            }
        }
    }

    func testLocalDecoderLifecycleWhenConfigured() throws {
        guard let path = ProcessInfo.processInfo.environment["SPEECH_TINYASR_MODELS"] else {
            throw XCTSkip("Supply a verified English model directory and matching engine for this test")
        }
        onWorker {
            var samples = [Float](repeating: 0, count: 639)
            let escaped = try ASRStream.withSession(modelDirectory: path, language: .en) { stream in
                DispatchQueue.main.sync {
                    XCTAssertThrowsError(try stream.cancel()) { error in
                        XCTAssertEqual(error as? ASRError, .status(25))
                    }
                }
                let pushed = try samples.withUnsafeBufferPointer { try stream.push($0) }
                samples[0] = .nan
                XCTAssertEqual(pushed.acceptedSamples, 639)
                XCTAssertEqual(pushed.state, .needsInput)
                XCTAssertTrue(pushed.events.isEmpty)
                XCTAssertThrowsError(try samples.withUnsafeBufferPointer { try stream.push($0) }) { error in
                    XCTAssertEqual(error as? ASRError, .status(2))
                }
                let cancelled = try stream.cancel()
                XCTAssertEqual(cancelled.acceptedSamples, 0)
                XCTAssertEqual(cancelled.state, .done)
                XCTAssertEqual(cancelled.events.map(\.kind), [.cancelled])
                XCTAssertEqual(cancelled.events.first?.sourceTimeNs, UInt64(639) * 62_500)
                XCTAssertTrue(try stream.cancel().events.isEmpty)
                XCTAssertThrowsError(try stream.finish()) { error in
                    XCTAssertEqual(error as? ASRError, .status(21))
                }
                return stream
            }
            XCTAssertThrowsError(try escaped.cancel()) { error in
                XCTAssertEqual(error as? ASRError, .closed)
            }

            enum Stop: Error { case requested }
            var retained: ASRStream?
            do {
                try ASRStream.withSession(modelDirectory: path, language: .en) { stream -> Void in
                    retained = stream
                    let silence = [Float](repeating: 0, count: 16_037)
                    let pushed = try silence.withUnsafeBufferPointer { try stream.push($0) }
                    let end = try stream.finish()
                    XCTAssertEqual(end.state, .done)
                    XCTAssertEqual(end.events.last?.kind, .final)
                    XCTAssertEqual(end.events.last?.sourceTimeNs, UInt64(silence.count) * 62_500)
                    for (index, event) in (pushed.events + end.events).enumerated() {
                        XCTAssertEqual(event.sequence, UInt64(index + 1))
                    }
                    XCTAssertTrue(try stream.finish().events.isEmpty)
                    throw Stop.requested
                }
                XCTFail("Expected the body error to propagate")
            } catch Stop.requested {
                let closed = try XCTUnwrap(retained)
                XCTAssertThrowsError(try closed.finish()) { error in
                    XCTAssertEqual(error as? ASRError, .closed)
                }
            }
        }
    }
}
