#if canImport(Testing)
import Foundation
import Testing
@testable import ZorpKit

// What `zorp-web/src/tryout.rs` sends for `GET /api/tryout` after a quick
// run that was cancelled during its second task: one pass, one killed, and
// one never reached, which is in `tasks` and not in `runs`.
private let cancelled = #"""
{"available":true,"unavailable_reason":null,"configured":true,"model":"stub-model",
 "catalogue":["a","b","c","d","e","f"],"quick":["a","b","c"],
 "timeout_secs":300,"max_steps":20,"sandbox":"off","running":false,
 "run":{"running":false,"tasks":["a","b","c"],"full":false,"timeout_secs":300,
  "current":null,"cancelled":true,
  "runs":[
   {"task":"a","repetition":0,"status":"pass","reason":"","steps":2,"wall_secs":1.26,"output_tokens":80,"timed_ms":40},
   {"task":"b","repetition":0,"status":"not_run","reason":"cancelled","steps":null,"wall_secs":0.4,"output_tokens":null,"timed_ms":0}],
  "report":{"zorp_version":"0.9.0","model":"stub-model","endpoint":"openai-compatible, loopback",
   "hardware":{"cpu":"Apple M3 Pro","ram_gb":36,"os":"macOS 15.6 (aarch64)"},
   "sandbox":"off","max_steps":20,"timeout_secs":300,"repetitions":1,"total_wall_secs":1.7,
   "summary":{"passed":1,"attempted":1,"not_run":1,"output_tokens_per_sec":2000.0,"median_steps":2.0},
   "runs":[]},
  "text":"zorp tryout (zorp 0.9.0)\nmodel     stub-model\n"}}
"""#

private let nothingYet = #"""
{"available":false,"unavailable_reason":"The zorp-agent program was not found.","configured":true,
 "model":"stub-model","catalogue":["a","b","c","d","e","f"],"quick":["a","b","c"],
 "timeout_secs":300,"max_steps":20,"sandbox":"workspace","running":false,"run":null}
"""#

private func decode(_ json: String) throws -> TryoutStatus {
    try JSONDecoder().decode(TryoutStatus.self, from: Data(json.utf8))
}

@Test func aTaskNeverReachedIsNotRunAndNeverAFail() throws {
    let run = try #require(try decode(cancelled).run)
    #expect(run.rows.map(\.state) == [.pass, .notRun, .notRun])
    #expect(run.rows[1].detail == "0.4s, cancelled")
    #expect(run.rows[2].detail == "not reached")
    // Counted over what was asked for, so the unreached task is in it.
    #expect(run.passRate == "1 of 1 attempted (100%), 2 not run")
    #expect(run.scope(catalogue: 6) == "Quick test: 3 of 6 tasks. Cancelled before it finished.")
    #expect(run.speed == "2000.0 output tokens/sec")
    #expect(run.report?.hardware.line == "Apple M3 Pro, 36 GB RAM, macOS 15.6 (aarch64)")
    #expect(run.text == "zorp tryout (zorp 0.9.0)\nmodel     stub-model\n")
}

@Test func nothingAttemptedIsNotZeroPercent() throws {
    let json = cancelled
        .replacingOccurrences(of: #""status":"pass","reason":"""#, with: #""status":"not_run","reason":"setup failed""#)
        .replacingOccurrences(of: #""passed":1,"attempted":1,"not_run":1,"output_tokens_per_sec":2000.0"#,
                              with: #""passed":0,"attempted":0,"not_run":2,"output_tokens_per_sec":null"#)
    let run = try #require(try decode(json).run)
    #expect(run.passRate == "n/a (0 attempted), 3 not run")
    #expect(!run.passRate.contains("%"))
    #expect(run.speed == "n/a (the provider reported no usage)")
}

@Test func theEstimateSaysHowLongAndThatCommandsRunUnasked() throws {
    let status = try decode(nothingYet)
    let quick = status.estimate(full: false)
    #expect(quick.hasPrefix("Tests the saved model, stub-model."))
    #expect(quick.contains("Runs 3 of 6 small agent tasks"))
    #expect(quick.contains("300 seconds"))
    #expect(quick.contains("at most 15 minutes"))
    #expect(quick.contains("without asking (sandbox: workspace)"))
    #expect(status.estimate(full: true).contains("Runs 6 of 6"))
    // No zorp-agent on this machine: the reason is the status line.
    #expect(status.statusLine == "The zorp-agent program was not found.")
}

@MainActor
@Suite(.serialized) struct TryoutRouteTests {
    @Test func startPostsFullAndCancelPostsNothing() async throws {
        StubProtocol.reset([
            "POST /api/tryout/start": (202, #"{"total":18}"#),
            "POST /api/tryout/cancel": (200, #"{"cancelling":true}"#),
            "GET /api/tryout": (200, nothingYet),
        ])
        let client = stubClient()
        try await client.startTryout(full: true)
        #expect(StubProtocol.bodies(for: "/api/tryout/start").first?["full"] as? Bool == true)
        try await client.cancelTryout()
        #expect(try await client.tryout().available == false)
    }

    @Test func aRefusedStartIsShownAsTheServersSentence() async throws {
        StubProtocol.reset([
            "POST /api/tryout/start": (409, "A test is already running. Wait for it or cancel it."),
            "GET /api/tryout": (200, nothingYet),
        ])
        let model = TryoutModel(client: stubClient())
        await model.start(full: false)
        #expect(model.error?.contains("already running") == true)
        #expect(model.status?.running == false)
    }
}
#endif
