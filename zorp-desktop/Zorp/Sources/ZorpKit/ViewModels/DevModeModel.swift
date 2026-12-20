import Foundation
import Observation

/// RL Studio's state: the training environment, the recipes, the tokenizer,
/// the feedback people gave in chat, a running fine-tune or pretraining job,
/// and the models those runs left.
@MainActor
@Observable
public final class DevModeModel {
    public struct LossPoint: Identifiable, Equatable, Sendable {
        public let step: Int
        public let loss: Double
        public var id: Int { step }
    }


    public let client: ZorpClient
    public private(set) var status: DevStatus?
    public private(set) var unavailable: String?
    public private(set) var recipes: [ArchitectureRecipe] = []
    public private(set) var checkpoints: [CheckpointMetadata] = []
    public private(set) var settingUp = false
    public var message: String?

    public private(set) var training = false
    public private(set) var paused = false
    public private(set) var info: RunInfo?
    public private(set) var losses: [LossPoint] = []
    public private(set) var lastStep: TrainEvent?
    public private(set) var samples: [(step: Int, prompt: String, output: String)] = []
    public private(set) var log: [String] = []
    /// Held-out loss, which fine-tunes report beside their steps.
    public private(set) var valLosses: [LossPoint] = []
    /// `finetune` or `pretrain` for the run on screen, nil before any.
    public private(set) var runKind: String?
    public private(set) var runId: String?
    /// The last run ended cleanly. A run that failed says so in `message`.
    public private(set) var finished = false
    private var stopping = false

    /// Answers rated in chat, newest first, and their counts.
    public private(set) var workLog: [WorkLogRow] = []
    public private(set) var workLogCounts: WorkLogCounts?

    /// How many rated answers a round would train on, and how many of those
    /// are new since the last round started from feedback.
    public var trainable: Int { workLog.filter(\.trainsOn).count }
    public var newExamples: Int { max(0, trainable - defaults.integer(forKey: Self.lastRoundKey)) }
    /// Enough new feedback to make another round worth suggesting. A person
    /// still starts it: nothing here trains on its own (ADR 0157).
    public var suggestsRound: Bool { status != nil && newExamples >= Self.roundThreshold }
    public static let roundThreshold = 10
    static let lastRoundKey = "rlstudio.lastRoundExamples"
    let defaults: UserDefaults

    private var streamTask: Task<Void, Never>?

    public init(client: ZorpClient, defaults: UserDefaults = .standard) {
        self.client = client
        self.defaults = defaults
    }

    /// Whether this server can train at all, and the feedback so far. Cheap
    /// enough for launch, so chat can offer feedback and suggest a round.
    public func refreshAvailability() async {
        status = try? await client.devStatus()
        await loadWorkLog()
    }

    public func loadWorkLog() async {
        guard let listing = try? await client.devWorkLog() else { return }
        workLog = listing.rows
        workLogCounts = listing.counts
    }

    public func load() async {
        do {
            status = try await client.devStatus()
            unavailable = nil
        } catch let error as APIError {
            unavailable = error.localizedDescription
            return
        } catch {
            unavailable = error.localizedDescription
            return
        }
        recipes = (try? await client.devRecipes().recipes) ?? []
        if recipe == nil { recipe = recipes.first }
        checkpoints = (try? await client.devModels()) ?? []
        modelsLoaded = true
        await loadWorkLog()
        listen()
    }

    public func setUpEnvironment() async {
        settingUp = true
        defer { settingUp = false }
        do {
            let result = try await client.devSetupEnvironment()
            message = result.ok ? "The training environment is ready." : (result.error ?? "Setup failed.")
            status = try? await client.devStatus()
        } catch {
            message = error.localizedDescription
        }
    }

    /// The tokenizer and corpus last used, so a tokenizer trained here is the
    /// one Inspect reads and Pretrain trains with, across launches.
    public var tokenizerDir: String {
        get { access(keyPath: \.tokenizerDir); return defaults.string(forKey: "rlstudio.tokenizerDir") ?? "" }
        set { withMutation(keyPath: \.tokenizerDir) { defaults.set(newValue, forKey: "rlstudio.tokenizerDir") } }
    }
    public var corpusPath: String {
        get { access(keyPath: \.corpusPath); return defaults.string(forKey: "rlstudio.corpusPath") ?? "" }
        set { withMutation(keyPath: \.corpusPath) { defaults.set(newValue, forKey: "rlstudio.corpusPath") } }
    }
    /// The architecture Pretrain uses: a built-in recipe, maybe edited in
    /// the Architecture pane. Nil until the recipes load.
    public var recipe: ArchitectureRecipe?
    var pretrain = PretrainSettings()
    /// False until the first listing arrives, so nothing reads "0 models" meanwhile.
    public private(set) var modelsLoaded = false

    /// How many tokens the tokenizer at `tokenizerDir` has, read from its
    /// tokenizer.json on this Mac; nil when there is none.
    public var tokenizerVocab: Int? {
        let path = (tokenizerDir as NSString).appendingPathComponent("tokenizer.json")
        guard let data = FileManager.default.contents(atPath: path),
              let o = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
              let vocab = (o["model"] as? [String: Any])?["vocab"] as? [String: Any] else { return nil }
        let added = (o["added_tokens"] as? [[String: Any]])?.compactMap { $0["id"] as? Int } ?? []
        return max(vocab.count, (added.max() ?? -1) + 1)
    }

    @discardableResult
    public func trainTokenizer(dataset: String, output: String, vocabSize: Int, specialTokens: [String]?,
                               keepCombiningMarks: Bool) async -> Bool {
        do {
            let result = try await client.devTrainTokenizer(datasetPath: dataset, outputDir: output, vocabSize: vocabSize,
                                                            specialTokens: specialTokens, keepCombiningMarks: keepCombiningMarks)
            if result.ok {
                tokenizerDir = output
                corpusPath = dataset
                message = "Tokenizer written to \(output). Pretrain will use it."
            } else {
                message = result.error ?? "Tokenizer training failed."
            }
            return result.ok
        } catch {
            message = error.localizedDescription
            return false
        }
    }

    public func inspect(tokenizer: String, text: String) async -> TokenInspection? {
        do {
            return try await client.devInspectTokens(tokenizerDir: tokenizer, text: text)
        } catch {
            message = error.localizedDescription
            return nil
        }
    }

    private func resetRun(kind: String, id: String) {
        stopping = false
        losses = []
        valLosses = []
        samples = []
        info = nil
        lastStep = nil
        finished = false
        runKind = kind
        runId = id
    }

    /// Start a fine-tune round on the rated answers, or on files the person
    /// chose. Returns whether it started.
    @discardableResult
    public func startFineTune(_ config: FineTuneJobConfig, dataset: String?, validation: String?) async -> Bool {
        resetRun(kind: "finetune", id: config.runId)
        do {
            let result = try await client.devStartFineTune(config, externalDataset: dataset, externalValidation: validation)
            guard result.ok else {
                runId = nil
                message = result.error ?? "The fine-tune did not start."
                return false
            }
            training = true
            paused = false
            if dataset == nil { defaults.set(trainable, forKey: Self.lastRoundKey) }
            let n = result.examples ?? 0
            message = "Fine-tuning \(config.runId) on \(n) \(n == 1 ? "example" : "examples")."
            listen()
            return true
        } catch {
            runId = nil
            message = error.localizedDescription
            return false
        }
    }

    public func start(config: TrainingJobConfig, recipe: ArchitectureRecipe?) async {
        resetRun(kind: "pretrain", id: config.runId)
        do {
            let result = try await client.devStartTraining(config: config, recipe: recipe)
            if result.ok {
                training = true
                paused = false
                message = "Run \(config.runId) started."
                listen()
            } else {
                message = result.error ?? "The run did not start."
            }
        } catch {
            message = error.localizedDescription
        }
    }

    public func pause() async {
        if let r = try? await client.devPause(), r.ok { paused = true } else { message = "Could not pause." }
    }

    public func resume() async {
        if let r = try? await client.devResume(), r.ok { paused = false } else { message = "Could not resume." }
    }

    public func stop() async {
        stopping = true
        _ = try? await client.devStop()
        training = false
        paused = false
        checkpoints = (try? await client.devModels()) ?? checkpoints
    }

    /// Serve a model on loopback and send the next chat message to it. The
    /// model chat used before is remembered: the served one lives only as
    /// long as this app, so a relaunch puts the old one back.
    /// The model chat used before Use in Chat, while chat is on a served one.
    public func previousModel(in app: AppState) -> String? {
        ServedModel.previousModelName(app.settings, defaults: defaults)
    }

    public func backToPreviousModel(in app: AppState) async {
        guard let update = ServedModel.restoreAfterRelaunch(app.settings, defaults: defaults) else { return }
        if let error = await app.save(update) { message = error } else { message = "Chat is back on \(update.model ?? "your model")." }
    }

    public func useInChat(_ checkpoint: CheckpointMetadata, in app: AppState) async -> Bool {
        message = "Starting \(checkpoint.runId)…"
        do {
            let served = try await client.devServe(checkpointDir: checkpoint.checkpointDir)
            guard served.status == "ok", let base = served.baseURL else {
                message = served.error ?? "The model could not be served."
                return false
            }
            let name = served.model ?? "\(checkpoint.runId)-step\(checkpoint.step)"
            ServedModel.rememberPrevious(app.settings, servedBaseURL: base, defaults: defaults)
            var update = SettingsUpdate(provider: .openai, baseURL: base, model: name)
            // A default connection would win over the main model for a new
            // conversation, so it steps aside until the previous model is back.
            if app.settings?.defaultConnection != nil { update.defaultConnection = "" }
            if let error = await app.save(update) {
                message = error
                return false
            }
            message = "Chat now goes to \(name). The first answer loads the model."
            await app.loadModels(baseURL: base)
            // A conversation already pinned to a connection would stay on it.
            app.newChat()
            return true
        } catch {
            message = error.localizedDescription
            return false
        }
    }

    func apply(_ event: TrainEvent) {
        switch event {
        case .initial(let started):
            training = true
            info = started
        case .step(let step, let loss, _, _, _, _, _, let valLoss, _):
            training = true
            losses.append(LossPoint(step: step, loss: loss))
            if let valLoss { valLosses.append(LossPoint(step: step, loss: valLoss)) }
            if losses.count > 5000 { losses.removeFirst(losses.count - 5000) }
            lastStep = event
        case .sample(let step, let prompt, let output):
            samples.insert((step, prompt, output), at: 0)
            if samples.count > 20 { samples.removeLast() }
        case .val(let step, let loss):
            valLosses.append(LossPoint(step: step, loss: loss))
        case .done:
            training = false
            paused = false
            finished = true
            message = runKind == "finetune" ? "Fine-tune finished. Use it in chat from Models." : "Run finished."
            Task { checkpoints = (try? await client.devModels()) ?? checkpoints }
        case .checkpoint(let step, let loss, let path):
            log.insert("Checkpoint at step \(step), loss \(String(format: "%.4f", loss)): \(path)", at: 0)
            Task { checkpoints = (try? await client.devModels()) ?? checkpoints }
        case .error(let message) where stopping:
            // The trainer ending because the person pressed Stop is not an error.
            stopping = false
            training = false
            log.insert("Stopped: \(message)", at: 0)
            self.message = "Stopped. Checkpoints saved so far are in Models."
        case .error(let message):
            training = false
            log.insert("Error: \(message)", at: 0)
            self.message = message
        }
    }

    private func listen() {
        guard streamTask == nil else { return }
        let url = client.devStreamURL
        streamTask = Task { [weak self] in
            let config = URLSessionConfiguration.default
            config.timeoutIntervalForRequest = 120
            config.timeoutIntervalForResource = 7 * 24 * 3600
            let session = URLSession(configuration: config)
            while !Task.isCancelled {
                do {
                    let (bytes, _) = try await session.bytes(from: url)
                    for try await line in bytes.lines {
                        guard let payload = SSEStream.dataField(line),
                              let event = TrainEvent.parse(Data(payload.utf8)) else { continue }
                        self?.apply(event)
                    }
                } catch {
                    if Task.isCancelled { break }
                }
                try? await Task.sleep(nanoseconds: 2_000_000_000)
            }
        }
    }

    public func close() {
        streamTask?.cancel()
        streamTask = nil
    }
}

/// The model chat used before "Use in Chat", kept so a relaunch, when the
/// served model is gone, can put it back.
enum ServedModel {
    static let servedKey = "rlstudio.servedBaseURL"
    static let previousKey = "rlstudio.previousModel"

    struct Previous: Codable, Equatable {
        var provider: String
        var baseURL: String
        var model: String
        var defaultConnection: String?
    }

    static func rememberPrevious(_ settings: Settings?, servedBaseURL: String, defaults: UserDefaults) {
        // Serving a second model keeps the original as the one to go back to.
        if let settings, settings.baseURL != defaults.string(forKey: servedKey) {
            let previous = Previous(provider: settings.provider.rawValue, baseURL: settings.baseURL,
                                    model: settings.model, defaultConnection: settings.defaultConnection)
            defaults.set(try? JSONEncoder().encode(previous), forKey: previousKey)
        }
        defaults.set(servedBaseURL, forKey: servedKey)
    }

    /// The model chat used before, while it still points at a served one.
    static func previousModelName(_ settings: Settings?, defaults: UserDefaults) -> String? {
        guard let settings, settings.baseURL == defaults.string(forKey: servedKey),
              let data = defaults.data(forKey: previousKey),
              let previous = try? JSONDecoder().decode(Previous.self, from: data) else { return nil }
        return previous.model
    }

    /// The settings to restore while chat points at a served model: after a
    /// relaunch, when it is gone, or when the person asks. Nil otherwise.
    static func restoreAfterRelaunch(_ settings: Settings?, defaults: UserDefaults) -> SettingsUpdate? {
        guard let settings, let served = defaults.string(forKey: servedKey), settings.baseURL == served else { return nil }
        defaults.removeObject(forKey: servedKey)
        guard let data = defaults.data(forKey: previousKey),
              let previous = try? JSONDecoder().decode(Previous.self, from: data),
              let provider = ModelProvider(rawValue: previous.provider) else { return nil }
        var update = SettingsUpdate(provider: provider, baseURL: previous.baseURL, model: previous.model)
        update.defaultConnection = previous.defaultConnection
        return update
    }
}
