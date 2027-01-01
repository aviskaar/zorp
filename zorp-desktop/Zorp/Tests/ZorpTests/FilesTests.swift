#if canImport(Testing)
import Foundation
import Observation
import Testing
@testable import ZorpKit

/// The one suite that lists `/api/artifacts`, so it can count the requests.
@MainActor
@Suite(.serialized) struct FilesTests {
    private static func listing(_ size: Int) -> [String: (Int, String)] {
        ["GET /api/artifacts": (200, #"{"files":[{"path":"a.md","bytes":\#(size),"modified_ms":1}],"truncated":false}"#)]
    }

    private var requests: Int { StubProtocol.bodies(for: "/api/artifacts").count }

    @Test func oneChangeListsTheWorkspaceOnceAndOpensThePane() async throws {
        StubProtocol.reset(Self.listing(1))
        let app = AppState(client: stubClient())
        app.current.apply(ServerEvent(seq: 1, kind: .toolStarted(name: "write_file", phrase: nil)))
        let before = requests
        app.current.apply(ServerEvent(seq: 2, kind: .tool(name: "write_file", summary: "wrote a.md", phrase: nil)))
        for _ in 0..<200 where !app.showFiles { try await Task.sleep(nanoseconds: 10_000_000) }
        #expect(app.showFiles)
        #expect(app.listing.files.map(\.path) == ["a.md"])
        #expect(app.knownFiles == ["a.md"])
        #expect(requests == before + 1)
    }

    @Test func aFileThatOnlyGrewLeavesTheKnownFilesAlone() async {
        final class Flag: @unchecked Sendable { var raised = false }
        StubProtocol.reset(Self.listing(1))
        let app = AppState(client: stubClient())
        await app.refreshListing()
        let known = Flag(), listing = Flag()
        withObservationTracking { _ = app.knownFiles } onChange: { known.raised = true }
        withObservationTracking { _ = app.listing } onChange: { listing.raised = true }
        await app.refreshListing()
        #expect(!known.raised)
        #expect(!listing.raised)
        StubProtocol.reset(Self.listing(2))
        await app.refreshListing()
        #expect(!known.raised)
        #expect(listing.raised)
        #expect(app.listing.files.first?.bytes == 2)
    }

    @Test func aPreviewIsReadAgainOnlyWhenItsFileChanged() {
        let read = Artifact(path: "a.html", bytes: 10, modifiedMs: 5)
        #expect(!FilesPane.isStale(read, listed: read))
        #expect(!FilesPane.isStale(read, listed: nil))
        #expect(FilesPane.isStale(read, listed: Artifact(path: "a.html", bytes: 11, modifiedMs: 5)))
        #expect(FilesPane.isStale(read, listed: Artifact(path: "a.html", bytes: 10, modifiedMs: 6)))
        #expect(FilesPane.isStale(nil, listed: read))
    }
}
#endif
