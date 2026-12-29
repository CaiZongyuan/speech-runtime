import CSpeechRuntime
import Foundation

public struct PCMFrame {
    fileprivate let raw: speech_pcm_v1_frame

    public init(clock: UInt64, firstFrame: UInt64, timestampNs: UInt64,
                sampleRate: UInt32, channels: UInt16, discontinuity: Bool = false) {
        raw = speech_pcm_v1_frame(
            clock: clock, first_frame: firstFrame, timestamp_ns: timestampNs,
            sample_rate: sampleRate, channels: channels, discontinuity: discontinuity ? 1 : 0
        )
    }
}

public enum PCMError: Error, Equatable {
    case closed
    case status(Int32)
}

/// One capture or render direction. Call from a worker, outside the audio callback.
public final class HostPCMStream {
    public enum Suspension: UInt32 {
        case interruption = 1
        case routeChanged = 2
        case background = 3
    }

    public enum Fault: UInt32 {
        case permissionDenied = 4
        case deviceLost = 5
        case deviceFailure = 6
    }

    private let lock = NSLock()
    private var stream: OpaquePointer?

    public init(clock: UInt64) throws {
        let status = speech_pcm_v1_create(SPEECH_PCM_V1_VERSION, clock, &stream)
        guard status == 0 else { throw PCMError.status(status) }
    }

    deinit {
        _ = speech_pcm_v1_release(&stream)
    }

    private func perform(_ operation: (OpaquePointer) -> Int32) throws {
        lock.lock()
        defer { lock.unlock() }
        guard let handle = stream else { throw PCMError.closed }
        let status = operation(handle)
        if status == Int32(SPEECH_PCM_V1_PANIC) {
            _ = speech_pcm_v1_release(&stream)
        }
        guard status == 0 else { throw PCMError.status(status) }
    }

    /// Borrow the entire interleaved block until return. Rejection accepts zero frames.
    public func accept(_ samples: UnsafeBufferPointer<Int16>, frame: PCMFrame) throws {
        try perform { speech_pcm_v1_accept_i16($0, frame.raw, samples.baseAddress, samples.count) }
    }

    public func accept(_ samples: UnsafeBufferPointer<Float>, frame: PCMFrame) throws {
        try perform { speech_pcm_v1_accept_f32($0, frame.raw, samples.baseAddress, samples.count) }
    }

    public func suspend(_ reason: Suspension) throws {
        try perform { speech_pcm_v1_suspend($0, reason.rawValue) }
    }

    public func fault(_ cause: Fault) throws {
        try perform { speech_pcm_v1_fault($0, cause.rawValue) }
    }

    public func reset() throws {
        try perform { speech_pcm_v1_reset($0) }
    }

    public func resume(clock: UInt64) throws {
        try perform { speech_pcm_v1_resume($0, clock) }
    }

    public func close() throws {
        lock.lock()
        defer { lock.unlock() }
        let status = speech_pcm_v1_release(&stream)
        guard status == 0 else { throw PCMError.status(status) }
    }
}
