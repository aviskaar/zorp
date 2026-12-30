import Foundation
import Observation
import UserNotifications

/// The Assistant tab (ADR 0159): one pinned thread, its task list and
/// scheduled jobs, and the pings that become notifications.
///
/// The thread is an ordinary `SessionViewModel` on the server's fixed
/// session id, so it streams, stops and approves like any chat. What is
/// added is a slow poll of `GET /api/assistant`, because a scheduled job
/// starts a run the app did not ask for and finishes it while the person
/// may be in Chat or RL Studio.
@MainActor
@Observable
public final class AssistantModel {
    public static let sessionId = "assistant"
    static let pollSeconds: UInt64 = 10

    let client: ZorpClient
    let defaults: UserDefaults
    public private(set) var state: AssistantState?
    public private(set) var thread: SessionViewModel
    public private(set) var error: String?
    /// Pings that arrived since the tab was last on screen.
    public private(set) var unseen = 0
    /// Set by the window: whether the tab is the one showing.
    public var isVisible = false {
        didSet { if isVisible { markSeen() } }
    }
    weak var host: SessionHost?
    private var poller: Task<Void, Never>?

    private let notifiedKey = "assistant.lastNotifiedPing"
    private let seenKey = "assistant.lastSeenPing"

    public init(client: ZorpClient, defaults: UserDefaults = .standard) {
        self.client = client
        self.defaults = defaults
        thread = SessionViewModel(client: client, sessionId: Self.sessionId, title: "Assistant")
    }

    /// Load once, open the thread, and start polling.
    public func start() async {
        await refresh()
        thread.host = host
        await thread.open()
        guard poller == nil else { return }
        poller = Task { @MainActor [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(nanoseconds: Self.pollSeconds * 1_000_000_000)
                await self?.refresh()
            }
        }
    }

    public func refresh() async {
        let before = state
        do {
            let next = try await client.assistant()
            state = next
            error = nil
            handlePings(next.pings)
            // A run the app did not start: a scheduled job. Draw it by
            // reopening the thread, which replays the store and joins the
            // stream the same way opening a running chat does.
            let jobStarted = next.running && !thread.isRunning
            let jobEnded = before?.running == true && !next.running && !thread.isRunning
            if jobStarted || jobEnded { await reopen() }
        } catch {
            self.error = error.localizedDescription
        }
    }

    /// Whether the tab reads as a chat, with the tasks and jobs beside it,
    /// rather than the greeting page: the thread has something to show.
    public var isConversation: Bool { !thread.items.isEmpty }

    /// Load the thread again and swap it in once it has its rows, so the tab
    /// never falls back to the greeting page in between.
    func reopen() async {
        let old = thread
        let asked = old.lastUserItem
        let vm = SessionViewModel(client: client, sessionId: Self.sessionId, title: "Assistant")
        vm.host = host
        await vm.open()
        // A message sent or queued while this loaded belongs to the thread
        // it was typed into.
        guard old.lastUserItem == asked, old.queue.isEmpty else {
            vm.close()
            return
        }
        old.close()
        thread = vm
    }

    func handlePings(_ pings: [AssistantPing]) {
        let newest = pings.map(\.id).max() ?? 0
        // First run: what is already there is history, not news.
        if defaults.object(forKey: notifiedKey) == nil {
            defaults.set(Int(newest), forKey: notifiedKey)
            defaults.set(Int(newest), forKey: seenKey)
        }
        let notified = UInt64(defaults.integer(forKey: notifiedKey))
        let fresh = pings.filter { $0.id > notified }
        if !fresh.isEmpty {
            defaults.set(Int(newest), forKey: notifiedKey)
            if !isVisible { fresh.forEach(Self.notify) }
        }
        if isVisible {
            markSeen()
        } else {
            let seen = UInt64(defaults.integer(forKey: seenKey))
            unseen = pings.filter { $0.id > seen }.count
        }
    }

    func markSeen() {
        let newest = state?.pings.map(\.id).max() ?? 0
        defaults.set(Int(newest), forKey: seenKey)
        unseen = 0
    }

    // MARK: actions

    public func setTask(_ task: AssistantTask, done: Bool) async {
        await act { try await self.client.setAssistantTask(id: task.id, done: done) }
    }

    public func deleteTask(_ task: AssistantTask) async {
        await act { try await self.client.deleteAssistantTask(id: task.id) }
    }

    public func cancelJob(_ job: AssistantJob) async {
        await act { try await self.client.cancelAssistantJob(id: job.id) }
    }

    private func act(_ body: @escaping () async throws -> Void) async {
        do {
            try await body()
        } catch {
            self.error = error.localizedDescription
        }
        await refresh()
    }

    // MARK: notifications

    /// Notifications need a bundled app; `swift test` and a bare binary
    /// have no bundle id and would crash asking.
    static var canNotify: Bool { Bundle.main.bundleIdentifier != nil }

    public static func requestPermission() {
        guard canNotify else { return }
        UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound, .badge]) { _, _ in }
    }

    static func notify(_ ping: AssistantPing) {
        guard canNotify else { return }
        let content = UNMutableNotificationContent()
        content.title = "Zorp Assistant"
        content.body = ping.text
        content.sound = .default
        let request = UNNotificationRequest(identifier: "zorp.assistant.\(ping.id)", content: content, trigger: nil)
        UNUserNotificationCenter.current().add(request)
    }
}
