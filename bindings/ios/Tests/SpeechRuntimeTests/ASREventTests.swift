import Foundation
import SpeechRuntime
import XCTest

final class ASREventTests: XCTestCase {
    func testPartialKeepsTimingWordsAndBothTextSnapshots() throws {
        let line = #"""
        {"schema_version":1,"session_id":7,"segment_id":2,"language":"zh-Hans","sequence":5,
         "revision":4,"source_time_ns":80000000,"observed_time_ns":1234,"type":"partial",
         "open":[{"text":"Rust","start":0.04,"end":0.06,"join":false}],
         "tail":[{"text":"lang","start":0.06,"end":0.08,"join":true}],
         "raw_text":"您好 Rustlang","stable_text":"您好"}
        """#
        let event = try JSONDecoder().decode(ASREvent.self, from: Data(line.utf8))
        XCTAssertEqual(event.schemaVersion, 1)
        XCTAssertEqual(event.sessionID, 7)
        XCTAssertEqual(event.segmentID, 2)
        XCTAssertEqual(event.language, .zhHans)
        XCTAssertEqual(event.sequence, 5)
        XCTAssertEqual(event.revision, 4)
        XCTAssertEqual(event.sourceTimeNs, 80_000_000)
        XCTAssertEqual(event.observedTimeNs, 1234)
        XCTAssertEqual(event.rawText, "您好 Rustlang")
        XCTAssertEqual(event.stableText, "您好")
        guard case let .partial(open, tail) = event.kind else {
            return XCTFail("Expected a partial")
        }
        XCTAssertEqual(open.map(\.text), ["Rust"])
        XCTAssertEqual(open.first?.start, 0.04)
        XCTAssertEqual(open.first?.join, false)
        XCTAssertEqual(tail.map(\.text), ["lang"])
        XCTAssertEqual(tail.first?.end, 0.08)
        XCTAssertEqual(tail.first?.join, true)
    }

    private func decode(_ payload: String, schema: Int = 1) throws -> ASREvent {
        let line = #"""
        {"schema_version":\#(schema),"session_id":9,"segment_id":1,"language":"en","sequence":1,
         "revision":1,"source_time_ns":62500,"observed_time_ns":100,
         "raw_text":"one\ntwo","stable_text":"one\ntwo",\#(payload)}
        """#
        return try JSONDecoder().decode(ASREvent.self, from: Data((line + "\n").utf8))
    }

    func testCommitReplacementPauseAndTerminalTypes() throws {
        let words = #""words":[{"text":"one\ntwo","start":0,"end":0,"join":false}]"#
        let commit = try decode(#""type":"commit",\#(words)"#)
        guard case let .commit(committed) = commit.kind else { return XCTFail("Expected a commit") }
        XCTAssertEqual(committed.map(\.text), ["one\ntwo"])
        let replacement = try decode(#""type":"replace",\#(words)"#)
        XCTAssertEqual(replacement.kind, .replace(words: committed))
        XCTAssertEqual(replacement.rawText, "one\ntwo")
        let pause = try decode(#""type":"eou","at":0,"p":0.75"#)
        XCTAssertEqual(pause.kind, .eou(at: 0, probability: 0.75))
        XCTAssertEqual(try decode(#""type":"final""#).kind, .final)
        XCTAssertEqual(try decode(#""type":"cancelled""#).kind, .cancelled)
    }

    func testRejectsIncompatibleOrIncompleteEvents() {
        XCTAssertThrowsError(try decode(#""type":"final""#, schema: 2))
        XCTAssertThrowsError(try decode(#""type":"future""#))
        XCTAssertThrowsError(try decode(#""type":"partial","open":[]"#))
        XCTAssertThrowsError(try decode(#""type":"replace""#))
    }
}
