import Foundation

extension ZorpClient {
    public func assistant() async throws -> AssistantState {
        try await json(AssistantState.self, "GET", "api/assistant")
    }

    public func cancelAssistantJob(id: UInt64) async throws {
        try await send("DELETE", "api/assistant/jobs/\(id)")
    }

    public func setAssistantTask(id: UInt64, done: Bool) async throws {
        try await send("PUT", "api/assistant/tasks/\(id)", body: encode(["done": done]))
    }

    public func deleteAssistantTask(id: UInt64) async throws {
        try await send("DELETE", "api/assistant/tasks/\(id)")
    }
}
