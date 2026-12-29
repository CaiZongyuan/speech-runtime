import CSpeechRuntime
import Foundation

public enum ASRError: Error, Equatable {
    case mainThread
    case closed
    case status(Int32)
    case invalidEvent
}

public struct ASRReceipt: Equatable, Sendable {
    public enum State: Equatable, Sendable {
        case needsInput
        case done
    }

    public let acceptedSamples: Int
    public let events: [ASREvent]
    public let state: State
}

/// Run the entire scope synchronously on one dedicated worker thread. Serialize all
/// calls there, outside the audio callback. An actor or serial queue can change threads.
public final class ASRStream {
    private let owner = Thread.current
    private var handle: OpaquePointer?
    private var failed = false
    private let decoder = JSONDecoder()

    private init(modelDirectory: String, language: ASRLanguage, threads: UInt32) throws {
        guard !Thread.isMainThread else { throw ASRError.mainThread }
        guard speech_asr_v1_version() == SPEECH_ASR_V1_VERSION else {
            throw ASRError.status(Int32(SPEECH_ASR_V1_VERSION_MISMATCH))
        }
        let tag = language.rawValue
        let status = modelDirectory.withCString { directory in
            tag.withCString { code in
                speech_asr_v1_create(SPEECH_ASR_V1_VERSION, directory, modelDirectory.utf8.count,
                                     code, tag.utf8.count, threads, &handle)
            }
        }
        guard status == 0 else { throw ASRError.status(status) }
    }

    /// Open a verified local model from an absolute path with 1...32 decoder threads.
    /// The handle is released on return or throw, even if the body retains the stream.
    public static func withSession<T>(modelDirectory: String, language: ASRLanguage,
                                      threads: UInt32 = 1, _ body: (ASRStream) throws -> T) throws -> T {
        let stream = try ASRStream(modelDirectory: modelDirectory, language: language, threads: threads)
        let result = Result { try body(stream) }
        let status = speech_asr_v1_release(&stream.handle)
        guard status == 0 else { throw ASRError.status(status) }
        return try result.get()
    }

    /// Borrow one nonempty contiguous block of 16 kHz mono samples in [-1, 1] until return.
    public func push(_ samples: UnsafeBufferPointer<Float>) throws -> ASRReceipt {
        try perform(acceptedSamples: samples.count) {
            speech_asr_v1_push_f32($0, samples.baseAddress, samples.count)
        }
    }

    /// Flush pending recognition through the final event once.
    public func finish() throws -> ASRReceipt {
        try perform(acceptedSamples: 0) { speech_asr_v1_finish($0) }
    }

    /// Cancel between calls, discarding provisional text without flushing the decoder.
    public func cancel() throws -> ASRReceipt {
        try perform(acceptedSamples: 0) { speech_asr_v1_cancel($0) }
    }

    private func perform(acceptedSamples: Int, _ operation: (OpaquePointer) -> Int32) throws -> ASRReceipt {
        // Check the immutable owner before accessing any mutable state, including the slot.
        guard Thread.current === owner else {
            throw ASRError.status(Int32(SPEECH_ASR_V1_WRONG_THREAD))
        }
        guard let handle, !failed else { throw ASRError.closed }
        let status = operation(handle)
        guard status == 0 else {
            failed = status == Int32(SPEECH_ASR_V1_FAULTED) || status == Int32(SPEECH_ASR_V1_PANIC)
            throw ASRError.status(status)
        }

        // After acceptance, a read or decoding error loses an observation. Only release is safe.
        failed = true
        var events: [ASREvent] = []
        while true {
            var line = speech_asr_v1_jsonl()
            let next = speech_asr_v1_next_jsonl(handle, &line)
            switch next {
            case Int32(SPEECH_ASR_V1_OK):
                guard let bytes = line.data, line.len > 0 else { throw ASRError.invalidEvent }
                let data = Data(bytes: bytes, count: line.len)
                guard let event = try? decoder.decode(ASREvent.self, from: data) else {
                    throw ASRError.invalidEvent
                }
                events.append(event)
            case Int32(SPEECH_ASR_V1_EMPTY), Int32(SPEECH_ASR_V1_DONE):
                failed = false
                let state: ASRReceipt.State = next == Int32(SPEECH_ASR_V1_DONE) ? .done : .needsInput
                return ASRReceipt(acceptedSamples: acceptedSamples, events: events, state: state)
            default:
                throw ASRError.status(next)
            }
        }
    }
}
