public enum ASRLanguage: String, Decodable, Sendable {
    case en
    case zhHans = "zh-Hans"
    case zhHant = "zh-Hant"
}

/// Times are seconds from the first input sample. A joined word has no preceding space.
public struct ASRWord: Decodable, Equatable, Sendable {
    public let text: String
    public let start: Float
    public let end: Float
    public let join: Bool
}

/// One owned recognition snapshot. Keep submitted application text separately.
public struct ASREvent: Decodable, Equatable, Sendable {
    public enum Kind: Equatable, Sendable {
        case partial(open: [ASRWord], tail: [ASRWord])
        case commit(words: [ASRWord])
        case replace(words: [ASRWord])
        case eou(at: Float, probability: Float)
        case final
        case cancelled
    }

    public let schemaVersion: UInt32
    public let sessionID: UInt64
    public let segmentID: UInt64
    public let language: ASRLanguage
    public let sequence: UInt64
    public let revision: UInt64
    public let sourceTimeNs: UInt64
    public let observedTimeNs: UInt64
    public let kind: Kind
    /// Stable text followed by the current provisional suffix.
    public let rawText: String
    /// Committed recognition, subject to an explicit replacement at finish.
    public let stableText: String

    private enum CodingKeys: String, CodingKey {
        case schemaVersion = "schema_version"
        case sessionID = "session_id"
        case segmentID = "segment_id"
        case sourceTimeNs = "source_time_ns"
        case observedTimeNs = "observed_time_ns"
        case rawText = "raw_text"
        case stableText = "stable_text"
        case language, sequence, revision, type, open, tail, words, at, p
    }

    public init(from decoder: Decoder) throws {
        let fields = try decoder.container(keyedBy: CodingKeys.self)
        schemaVersion = try fields.decode(UInt32.self, forKey: .schemaVersion)
        guard schemaVersion == 1 else {
            throw DecodingError.dataCorruptedError(forKey: .schemaVersion, in: fields,
                                                   debugDescription: "Unsupported ASR event schema")
        }
        sessionID = try fields.decode(UInt64.self, forKey: .sessionID)
        segmentID = try fields.decode(UInt64.self, forKey: .segmentID)
        language = try fields.decode(ASRLanguage.self, forKey: .language)
        sequence = try fields.decode(UInt64.self, forKey: .sequence)
        revision = try fields.decode(UInt64.self, forKey: .revision)
        sourceTimeNs = try fields.decode(UInt64.self, forKey: .sourceTimeNs)
        observedTimeNs = try fields.decode(UInt64.self, forKey: .observedTimeNs)
        rawText = try fields.decode(String.self, forKey: .rawText)
        stableText = try fields.decode(String.self, forKey: .stableText)

        switch try fields.decode(String.self, forKey: .type) {
        case "partial":
            kind = .partial(open: try fields.decode([ASRWord].self, forKey: .open),
                            tail: try fields.decode([ASRWord].self, forKey: .tail))
        case "commit":
            kind = .commit(words: try fields.decode([ASRWord].self, forKey: .words))
        case "replace":
            kind = .replace(words: try fields.decode([ASRWord].self, forKey: .words))
        case "eou":
            kind = .eou(at: try fields.decode(Float.self, forKey: .at),
                        probability: try fields.decode(Float.self, forKey: .p))
        case "final":
            kind = .final
        case "cancelled":
            kind = .cancelled
        default:
            throw DecodingError.dataCorruptedError(forKey: .type, in: fields,
                                                   debugDescription: "Unknown ASR event type")
        }
    }
}
