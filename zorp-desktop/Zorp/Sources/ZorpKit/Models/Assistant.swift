import Foundation

/// `GET /api/assistant`: everything the Assistant tab draws besides the
/// thread itself (ADR 0159). Mirrors `zorp-web/src/assistant.rs`.
public struct AssistantState: Decodable, Equatable, Sendable {
    public let sessionId: String
    public let running: Bool
    public let workspace: Bool
    public let now: Int64
    /// The model's running summary of the thread, or nil before the first one.
    public let summary: String?
    public let tasks: [AssistantTask]
    public let jobs: [AssistantJob]
    public let pings: [AssistantPing]

    enum CodingKeys: String, CodingKey {
        case sessionId = "session_id"
        case running, workspace, now, summary, tasks, jobs, pings
    }
}

public struct AssistantTask: Decodable, Equatable, Identifiable, Sendable {
    public let id: UInt64
    public let text: String
    public let done: Bool
    public let created: Int64
}

public struct AssistantJob: Decodable, Equatable, Identifiable, Sendable {
    public let id: UInt64
    public let prompt: String
    /// "once at …", "every 30 min", "daily at 08:00", worded by the server.
    public let describe: String
    public let remind: Bool
    public let nextRun: Int64
    public let lastRun: Int64?

    enum CodingKeys: String, CodingKey {
        case id, prompt, describe, remind
        case nextRun = "next_run"
        case lastRun = "last_run"
    }
}

public struct AssistantPing: Decodable, Equatable, Identifiable, Sendable {
    public let id: UInt64
    public let at: Int64
    public let text: String
    public let jobId: UInt64?

    enum CodingKeys: String, CodingKey {
        case id, at, text
        case jobId = "job_id"
    }
}
