#if canImport(Testing)
import Foundation
import Testing
@testable import ZorpKit

// The JSON is what `zorp-web/src/assistant.rs` sends for `GET /api/assistant`.
private let body = #"""
{"session_id":"assistant","running":false,"workspace":true,"now":1800000000,"summary":"The build is green.",
 "tasks":[{"id":1,"text":"write the ADR","done":false,"created":1800000000}],
 "jobs":[{"id":2,"prompt":"check CI","schedule":{"kind":"every","minutes":30},"describe":"every 30 min","remind":false,"next_run":1800001800,"last_run":null}],
 "pings":[{"id":3,"at":1800000100,"text":"Reminder: stand up","job_id":4},{"id":5,"at":1800000200,"text":"Job #2 finished: check CI","job_id":null}]}
"""#

@Test func theAssistantStateDecodes() throws {
    let state = try JSONDecoder().decode(AssistantState.self, from: Data(body.utf8))
    #expect(state.sessionId == "assistant")
    #expect(state.tasks.first?.text == "write the ADR")
    #expect(state.jobs.first?.describe == "every 30 min")
    #expect(state.jobs.first?.nextRun == 1800001800)
    #expect(state.jobs.first?.lastRun == nil)
    #expect(state.pings.map(\.id) == [3, 5])
    #expect(state.pings.first?.jobId == 4)
    #expect(state.summary == "The build is green.")
}

@Test func aThreadWithNoSummaryYetDecodes() throws {
    for summary in [#""summary":null,"#, ""] {
        let json = body.replacingOccurrences(of: #""summary":"The build is green.","#, with: summary)
        #expect(try JSONDecoder().decode(AssistantState.self, from: Data(json.utf8)).summary == nil)
    }
}

@Test func localMeansLoopback() {
    #expect(LocalModel.isLocal("http://localhost:11434/v1"))
    #expect(LocalModel.isLocal("http://127.0.0.1:8080"))
    #expect(!LocalModel.isLocal("https://api.openai.com/v1"))
    #expect(!LocalModel.isLocal("not a url"))
}

@MainActor
@Suite(.serialized) struct AssistantRouteTests {
    @Test func tickingATaskPutsDone() async throws {
        StubProtocol.reset(["PUT /api/assistant/tasks/7": (204, "")])
        try await stubClient().setAssistantTask(id: 7, done: true)
        #expect(StubProtocol.bodies(for: "/api/assistant/tasks/7").first?["done"] as? Bool == true)
    }

    @Test func cancellingAJobIsADelete() async throws {
        StubProtocol.reset(["DELETE /api/assistant/jobs/9": (204, "")])
        try await stubClient().cancelAssistantJob(id: 9)
        let sent = StubProtocol.lock.withLock { StubProtocol.sent.contains { $0.method == "DELETE" && $0.path == "/api/assistant/jobs/9" } }
        #expect(sent)
    }

    @Test func oldPingsAreHistoryAndNewOnesCount() throws {
        let defaults = UserDefaults(suiteName: "assistant-test-\(UUID())")!
        let model = AssistantModel(client: stubClient(), defaults: defaults)
        let state = try JSONDecoder().decode(AssistantState.self, from: Data(body.utf8))
        model.handlePings(state.pings)
        #expect(model.unseen == 0, "pings that were there on first launch are not news")
        let later = state.pings + [AssistantPing(id: 8, at: 1800000300, text: "Reminder: call", jobId: nil)]
        model.handlePings(later)
        #expect(model.unseen == 1)
        model.isVisible = true
        #expect(model.unseen == 0)
    }

    private static let transcript = #"{"messages":[{"role":"user","content":"check CI"},{"role":"assistant","content":"It is green."}]}"#

    @Test func theTabIsAConversationOnceTheThreadHasARow() async {
        StubProtocol.reset(["POST /api/sessions/assistant/turn": (202, "")])
        let model = AssistantModel(client: stubClient())
        #expect(!model.isConversation)
        await model.thread.send("check CI")
        #expect(model.isConversation)
    }

    @Test func reopeningNeverFallsBackToTheGreetingPage() async throws {
        StubProtocol.reset(["GET /api/sessions/assistant": (200, Self.transcript)])
        let model = AssistantModel(client: stubClient())
        await model.reopen()
        #expect(model.isConversation, "history already there opens as a chat")
        let before = model.thread
        // Sample while the reload is in flight, not only after it.
        let reload = Task { await model.reopen() }
        for _ in 0..<5_000 where model.thread === before {
            #expect(model.isConversation)
            try await Task.sleep(nanoseconds: 200_000)
        }
        await reload.value
        #expect(model.thread !== before, "the reloaded thread was swapped in")
        #expect(model.isConversation)
        model.thread.close()
    }

    @Test func aMessageSentDuringAReloadKeepsItsThread() async {
        StubProtocol.reset(["GET /api/sessions/assistant": (200, Self.transcript),
                            "POST /api/sessions/assistant/turn": (202, "")])
        let model = AssistantModel(client: stubClient())
        await model.reopen()
        let before = model.thread
        let reload = Task { await model.reopen() }
        await Task.yield()
        await before.send("and the docs build?")
        await reload.value
        #expect(model.thread === before)
        #expect(before.items.count == 3)
        before.close()
    }

    @Test func thePaneGoesBesideTheChatOnlyWhereBothFit() {
        #expect(!AssistantMain.paneFits(360), "the page's own minimum")
        #expect(!AssistantMain.paneFits(820 - 264), "the smallest window with the usual sidebar")
        #expect(AssistantMain.paneFits(1100 - 264))
    }
}
#endif
