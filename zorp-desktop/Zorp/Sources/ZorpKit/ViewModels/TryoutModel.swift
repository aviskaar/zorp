import Foundation
import Observation

/// "Test this model": the one run the server allows, as the settings pane
/// and the first-run guide both see it (ADR 0168).
@MainActor
@Observable
public final class TryoutModel {
    let client: ZorpClient
    public private(set) var status: TryoutStatus?
    public private(set) var error: String?
    public private(set) var busy = false
    private var watcher: Task<Void, Never>?

    public init(client: ZorpClient) {
        self.client = client
    }

    public func refresh() async {
        do {
            status = try await client.tryout()
            if status?.running == true { watch() }
        } catch {
            self.error = error.localizedDescription
        }
    }

    public func start(full: Bool) async {
        busy = true
        defer { busy = false }
        error = nil
        do {
            try await client.startTryout(full: full)
        } catch {
            self.error = error.localizedDescription
        }
        await refresh()
    }

    public func cancel() async {
        do {
            try await client.cancelTryout()
        } catch {
            self.error = error.localizedDescription
            await refresh()
        }
    }

    /// Follow the run until it ends. The stream nudges; if it drops, a slow
    /// poll carries on, so a lost connection never leaves a run drawn as
    /// running forever.
    private func watch() {
        guard watcher == nil else { return }
        watcher = Task { @MainActor [weak self] in
            while let self, self.status?.running == true, !Task.isCancelled {
                try? await self.client.watchTryout { [weak self] in await self?.reload() }
                await self.reload()
                if self.status?.running == true {
                    try? await Task.sleep(nanoseconds: 1_000_000_000)
                }
            }
            self?.watcher = nil
        }
    }

    private func reload() async {
        if let next = try? await client.tryout() { status = next }
    }
}
