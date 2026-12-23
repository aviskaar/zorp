import Foundation

/// "Test this model" (ADR 0168). Mirrors the four `/api/tryout` routes in
/// `web/src/api.ts`.
extension ZorpClient {
    public func tryout() async throws -> TryoutStatus {
        try await json(TryoutStatus.self, "GET", "api/tryout")
    }

    /// Start a run: the quick subset, or every task when `full`. The server
    /// answers 409 when one is running and 503 when it has no `zorp-agent`.
    public func startTryout(full: Bool) async throws {
        try await send("POST", "api/tryout/start", body: encode(["full": full]))
    }

    public func cancelTryout() async throws {
        try await send("POST", "api/tryout/cancel")
    }

    /// Call `onChange` whenever the server says the run moved, and return
    /// when it says the run ended. A frame is only a nudge: the caller reads
    /// `tryout()`, which is the whole state.
    public func watchTryout(onChange: @escaping @Sendable () async -> Void) async throws {
        var request = URLRequest(url: url("api/tryout/events"))
        request.timeoutInterval = 3600
        let (bytes, response): (URLSession.AsyncBytes, URLResponse)
        do {
            (bytes, response) = try await session.bytes(for: request)
        } catch {
            throw APIError.transport(error.localizedDescription)
        }
        guard let http = response as? HTTPURLResponse, (200...299).contains(http.statusCode) else {
            throw APIError.transport("the tryout stream did not open")
        }
        // A run can move between the caller's last read and this connection.
        await onChange()
        for try await line in bytes.lines {
            guard let payload = SSEStream.dataField(line) else { continue }
            await onChange()
            if payload.contains("\"tryout_done\"") { return }
        }
    }
}
