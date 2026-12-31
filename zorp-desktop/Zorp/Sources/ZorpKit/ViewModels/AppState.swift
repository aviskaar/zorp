import Foundation
import Observation

/// The whole window's state: the server, the sidebar, the workspace, the
/// model settings and the conversation on screen.
@MainActor
@Observable
public final class AppState: SessionHost {
    public let client: ZorpClient
    public private(set) var sessions: [SessionSummary] = []
    public private(set) var projects: [Project] = []
    public private(set) var workspace: Workspace?
    public private(set) var settings: Settings?
    public private(set) var models: [ModelDetail] = []
    public private(set) var modelsError: String?
    public private(set) var isLoadingModels = false
    public private(set) var serverReachable = true
    /// The last thing that went wrong outside a conversation, for the
    /// banner. Cleared by whatever fixes it.
    public var banner: String?
    /// The conversation on screen. A new chat has no id until it is sent.
    public private(set) var current: SessionViewModel
    public var selectedSessionId: String? {
        didSet {
            guard selectedSessionId != oldValue else { return }
            if let id = selectedSessionId, id != current.sessionId {
                openSession(id)
            }
        }
    }
    /// Raised when the workspace picker should open.
    public var wantsWorkspacePicker = false
    /// Raised when the settings window should open: no model is set up.
    public var wantsSettings = false
    /// The guided first run, over the whole window: a fresh install with
    /// nothing set up, and right after Reset Settings.
    public var showOnboarding = false
    /// The workspace's files as last listed. One copy, for the Files pane,
    /// the links in answers and the check that opens the pane.
    public private(set) var listing = ArtifactListing(files: [], truncated: false)
    private var listingRequest = 0
    /// Whether the Files pane is open, and the file it should show.
    public var showFiles = false
    public var fileToOpen: String?
    /// Every path the workspace listing has, so an answer that names one
    /// can link to it. Nothing else decides what counts as a file.
    public private(set) var knownFiles: Set<String> = []

    // What this build of the server can do. Each is read from the server
    // rather than assumed, so a feature that was compiled out says so.
    public private(set) var voice: VoiceStatus?
    public private(set) var recall: RecallStatus?
    public private(set) var investigate: InvestigateStatus?
    public private(set) var webSearch: ToolAvailability?
    public private(set) var skillListing: SkillListing?
    public private(set) var agentListing: AgentListing?
    /// The agent the next new chat starts under, chosen before it answers.
    public var pendingAgent: String?

    /// Chat, Assistant or RL Studio: the same window, a different pane.
    public enum Mode: String, Sendable, CaseIterable { case chat, assistant, studio }
    public var mode: Mode = .chat {
        didSet { assistant.isVisible = mode == .assistant }
    }
    /// The Assistant tab's thread, tasks, jobs and pings (ADR 0159).
    public let assistant: AssistantModel
    /// The Assistant section the sidebar has picked.
    var assistantSection: AssistantSection = .today
    /// The RL Studio pane on screen, so chat can open it at Fine-tune.
    public var studioSection: StudioSection = .start
    /// RL Studio's state, shared with chat for feedback and the round banner.
    public let studio: DevModeModel

    public convenience init(baseURL: URL) {
        self.init(client: ZorpClient(baseURL: baseURL))
    }

    init(client: ZorpClient) {
        self.client = client
        studio = DevModeModel(client: client)
        assistant = AssistantModel(client: client)
        current = SessionViewModel(client: client)
        current.host = self
        assistant.host = self
    }

    // MARK: launch

    /// Everything the window needs before the first message: the key from
    /// the keychain handed to the server, then the settings, workspace,
    /// sessions and projects.
    public func start() async {
        serverReachable = await client.isReachable()
        guard serverReachable else {
            banner = "The built-in Zorp server is not answering. Quit and reopen Zorp."
            return
        }
        if let key = Keychain.apiKey() {
            _ = try? await client.putSettings(SettingsUpdate(apiKey: key))
        }
        await refreshSettings()
        // A model RL Studio served last launch died with it. Chat goes back
        // to what it used before, rather than to a port nothing answers on.
        if let restore = ServedModel.restoreAfterRelaunch(settings, defaults: studio.defaults) {
            _ = await save(restore)
        }
        await handOverConnectionKeys()
        await refreshWorkspace()
        await refreshSessions()
        await refreshProjects()
        if workspace?.configured != true || settings?.configured != true {
            showOnboarding = true
        }
        if let settings, settings.configured {
            await loadModels(baseURL: settings.baseURL)
        }
        await refreshCapabilities()
        await refreshListing()
        await studio.refreshAvailability()
        await assistant.start()
    }

    /// Open RL Studio at `section`.
    public func openStudio(_ section: StudioSection) {
        studioSection = section
        mode = .studio
    }

    public func refreshCapabilities() async {
        voice = try? await client.voiceStatus()
        recall = try? await client.recallStatus()
        investigate = try? await client.investigateStatus()
        webSearch = (try? await client.capabilities())?.webSearch
        skillListing = try? await client.skills()
        agentListing = try? await client.agents()
    }

    // MARK: agents

    /// Run the current conversation under `agent`, or under the default
    /// with nil. A conversation that has answered keeps the agent it had;
    /// branching is how it changes.
    public func chooseAgent(_ agent: String?) async {
        guard let id = current.sessionId else {
            pendingAgent = agent
            return
        }
        do {
            try await client.setSessionAgent(id: id, agent: agent)
            pendingAgent = agent
        } catch let error as APIError where error.status == 409 {
            banner = "This conversation has already answered under its agent. Branch it to change the agent."
        } catch {
            banner = "Could not change the agent: \(error.localizedDescription)"
        }
    }

    public func trust(agent: AgentSummary) async {
        do {
            try await client.trustAgent(scope: agent.scope, name: agent.name)
            agentListing = try? await client.agents()
        } catch {
            banner = "Could not trust \(agent.name): \(error.localizedDescription)"
        }
    }

    // MARK: data

    public func clearAllConversations() async {
        do {
            try await client.clearAllSessions()
            newChat()
            await refreshSessions()
        } catch {
            banner = "Could not clear conversations: \(error.localizedDescription)"
        }
    }

    public func deleteSearchIndex() async {
        do { try await client.deleteRecallIndex() } catch {
            banner = "Could not delete the search index: \(error.localizedDescription)"
        }
        recall = try? await client.recallStatus()
    }

    public func resetSettings() async {
        do {
            try await client.resetSettings()
            await refreshSettings()
            await refreshWorkspace()
            models = []
            modelsError = nil
            showOnboarding = true
        } catch {
            banner = "Could not reset settings: \(error.localizedDescription)"
        }
    }

    // MARK: sessions

    public func newChat() {
        pendingAgent = nil
        current.close()
        current = SessionViewModel(client: client)
        current.host = self
        selectedSessionId = nil
        applyDefaultConnection()
    }

    /// A new conversation starts on the default connection.
    func applyDefaultConnection() {
        guard current.sessionId == nil, !current.connectionSet else { return }
        current.connection = settings?.defaultConnection
        current.connectionModel = nil
    }

    public func setConnection(_ id: String?, model: String?) {
        current.connection = id
        current.connectionModel = model
        current.connectionSet = true
    }

    public func openSession(_ id: String) {
        guard id != current.sessionId else { return }
        current.close()
        let title = sessions.first { $0.id == id }?.title ?? "Conversation"
        let vm = SessionViewModel(client: client, sessionId: id, title: title)
        vm.host = self
        current = vm
        if selectedSessionId != id { selectedSessionId = id }
        Task { await vm.open() }
    }

    public func refreshSessions() async {
        do {
            sessions = try await client.listSessions()
            if let id = current.sessionId, let row = sessions.first(where: { $0.id == id }),
               current.title != row.title, !row.title.isEmpty, row.title != "New chat" {
                current.title = row.title
            }
        } catch {
            banner = "Could not list conversations: \(error.localizedDescription)"
        }
    }

    public func deleteSession(_ id: String) async {
        do {
            try await client.deleteSession(id: id)
            if current.sessionId == id { newChat() }
            await refreshSessions()
        } catch let error as APIError where error.status == 409 {
            banner = "That conversation is still running. Stop it before deleting it."
        } catch {
            banner = "Could not delete: \(error.localizedDescription)"
        }
    }

    public func branch(at ordinal: Int) async {
        await branch(from: current, at: ordinal)
    }

    /// Branch `session`, which may be the Assistant thread, into a new
    /// chat and open it in Chat.
    public func branch(from session: SessionViewModel, at ordinal: Int) async {
        guard let newId = await session.branch(at: ordinal) else { return }
        await refreshSessions()
        mode = .chat
        openSession(newId)
    }

    // MARK: projects

    public func refreshProjects() async {
        if let list = try? await client.listProjects() { projects = list }
    }

    public func createProject(name: String) async -> Project? {
        do {
            let project = try await client.createProject(name: name)
            await refreshProjects()
            return project
        } catch {
            banner = "Could not create the project: \(error.localizedDescription)"
            return nil
        }
    }

    /// Delete a project. Its conversations are unfiled, never deleted.
    public func deleteProject(_ id: String) async {
        do {
            try await client.deleteProject(id: id)
            await refreshProjects()
            await refreshSessions()
        } catch {
            banner = "Could not delete the project: \(error.localizedDescription)"
        }
    }

    public func file(session id: String, under projectId: String?) async {
        do {
            try await client.setSessionProject(id: id, projectId: projectId)
            await refreshSessions()
        } catch let error as APIError where error.status == 404 {
            banner = "Send a message first. A conversation can be filed once it has one."
        } catch {
            banner = "Could not move the conversation: \(error.localizedDescription)"
        }
    }

    // MARK: workspace

    public func refreshWorkspace() async {
        if let ws = try? await client.getWorkspace() { workspace = ws }
    }

    /// Point the agent at `path`. The server checks it and says why it
    /// refused one.
    @discardableResult
    public func chooseWorkspace(_ path: String) async -> Bool {
        do {
            workspace = try await client.setWorkspace(path: path)
            banner = nil
            await reloadFiles()
            if settings?.configured != true, !showOnboarding { wantsSettings = true }
            return true
        } catch {
            banner = error.localizedDescription
            return false
        }
    }

    // MARK: settings

    public func refreshSettings() async {
        if let s = try? await client.getSettings() { settings = s }
        applyDefaultConnection()
    }

    /// Save model settings. A key goes to the keychain and to the server's
    /// memory, never to the settings file.
    @discardableResult
    public func save(_ update: SettingsUpdate) async -> String? {
        if let key = update.apiKey {
            Keychain.setAPIKey(key)
        }
        do {
            settings = try await client.putSettings(update)
            return nil
        } catch {
            return error.localizedDescription
        }
    }

    /// Each saved connection's key, from its own keychain item to the
    /// server's memory. Never written anywhere else.
    func handOverConnectionKeys() async {
        var keys: [String: String] = [:]
        for c in settings?.connections ?? [] {
            if let key = Keychain.connectionKey(c.id) { keys[c.id] = key }
        }
        guard !keys.isEmpty else { return }
        var update = SettingsUpdate()
        update.connectionKeys = keys
        if let s = try? await client.putSettings(update) { settings = s }
    }

    /// Save the connection list and the default. `keys` holds keys typed
    /// in this save, by id; an empty one forgets that connection's key.
    @discardableResult
    public func saveConnections(_ list: [ModelConnection], defaultId: String?, keys: [String: String]) async -> String? {
        let removed = (settings?.connections ?? []).map(\.id).filter { id in !list.contains { $0.id == id } }
        var update = SettingsUpdate()
        update.connections = list
        update.defaultConnection = defaultId ?? ""
        update.connectionKeys = keys.isEmpty ? nil : keys
        do {
            settings = try await client.putSettings(update)
        } catch {
            return error.localizedDescription
        }
        for id in removed { Keychain.setConnectionKey(id, nil) }
        for (id, key) in keys { Keychain.setConnectionKey(id, key) }
        return nil
    }

    public func clearAPIKey() async {
        Keychain.setAPIKey(nil)
        _ = try? await client.putSettings(SettingsUpdate(apiKey: ""))
        await refreshSettings()
    }

    public func loadModels(baseURL: String, apiKey: String? = nil) async {
        isLoadingModels = true
        defer { isLoadingModels = false }
        do {
            let list = try await client.listModels(baseURL: baseURL, apiKey: apiKey)
            models = list.entries.filter(\.answersWithText)
            modelsError = list.error
        } catch {
            models = []
            modelsError = error.localizedDescription
        }
    }

    /// Switch the model the next turn uses.
    public func selectModel(_ id: String) async {
        if let error = await save(SettingsUpdate(model: id)) {
            banner = "Could not switch model: \(error)"
        }
    }

    // MARK: SessionHost

    public func sessionCreated(_ id: String) {
        selectedSessionId = id
        let agent = pendingAgent
        Task {
            if let agent { try? await client.setSessionAgent(id: id, agent: agent) }
            await refreshSessions()
        }
    }

    public func openFile(_ path: String) {
        fileToOpen = path
        showFiles = true
        filesChanged()
    }

    public func sessionsChanged() {
        Task { await refreshSessions() }
    }

    public func needsWorkspace() {
        wantsWorkspacePicker = true
    }

    public func filesChanged() {
        Task { await reloadFiles() }
    }

    func reloadFiles() async {
        await refreshListing()
        // A turn that wrote files is worth a look, so open the pane on them.
        if mode == .chat, !showFiles, !listing.files.isEmpty, current.items.contains(where: \.isTool) {
            showFiles = true
        }
    }

    /// List the workspace again. Assigns only what changed, because every
    /// answer on screen redraws when `knownFiles` is set.
    public func refreshListing() async {
        listingRequest += 1
        let request = listingRequest
        let fresh = try? await client.listArtifacts()
        // Tool calls come in bursts. Only the newest answer counts, whatever
        // order they arrive in.
        guard request == listingRequest else { return }
        let next = fresh ?? ArtifactListing(files: [], truncated: false)
        if next != listing { listing = next }
        guard fresh != nil else { return }
        let paths = Set(next.files.map(\.path))
        if paths != knownFiles { knownFiles = paths }
    }
}

/// The panes of RL Studio's sidebar, in the order a person works through them.
public enum StudioSection: String, CaseIterable, Identifiable, Sendable {
    case start, specialize, feedback, finetune, models, pretrain, tokenizer, architecture

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .start: return "Start Here"
        case .specialize: return "Specialize"
        case .feedback: return "Feedback"
        case .finetune: return "Fine-tune"
        case .models: return "Models"
        case .pretrain: return "Pretrain"
        case .tokenizer: return "Tokenizer"
        case .architecture: return "Architecture"
        }
    }

    public var systemImage: String {
        switch self {
        case .start: return "flag.checkered"
        case .specialize: return "wand.and.stars"
        case .feedback: return "hand.thumbsup"
        case .finetune: return "slider.horizontal.3"
        case .models: return "shippingbox"
        case .pretrain: return "chart.xyaxis.line"
        case .tokenizer: return "textformat.abc"
        case .architecture: return "square.stack.3d.up"
        }
    }
}
