import Foundation

// Specialize (ADR 0158): a file and a goal in, a model shown to beat the base
// model on held-out rows (or the base model, kept) out. The server decides
// what may run next; these types only carry what it says.

public struct SpecView: Decodable, Sendable {
    public let status: String
    public let error: String?
    public let missing: [String]?
    public let problems: [String]?
    public let session: SpecSession?
    public let stage: String?
    public let trainingRunning: Bool?
    public let eda: SpecEDA?
    public let plan: SpecPlan?
    public let split: SpecSplit?
    public let baseline: SpecScore?
    public let final: SpecFinal?
    public let training: SpecTraining?
    public let gates: [SpecGate]?

    enum CodingKeys: String, CodingKey {
        case status, error, missing, problems, session, stage, eda, plan, split, baseline, final, training, gates
        case trainingRunning = "training_running"
    }
}

public struct SpecGate: Decodable, Sendable {
    public let stage: String
    public let missing: [String]
}

public struct SpecSession: Decodable, Sendable {
    public let id: String
    public let goal: String
    public let dataPath: String
    public let approvals: [String]
    public let running: String?
    public let error: String?
    public let runId: String?
    public let agentNote: String?

    enum CodingKeys: String, CodingKey {
        case id, goal, approvals, running, error
        case dataPath = "data_path"
        case runId = "run_id"
        case agentNote = "agent_note"
    }
}

public struct SpecColumn: Decodable, Sendable {
    public let missing: Int
    public let distinct: Int
    public let lengthP50: Int
    public let labelCounts: [String: Int]?

    enum CodingKeys: String, CodingKey {
        case missing, distinct
        case lengthP50 = "length_p50"
        case labelCounts = "label_counts"
    }
}

public struct SpecEDA: Decodable, Sendable {
    public let rows: Int
    public let columns: [String: SpecColumn]
    public let duplicateRows: Int
    public let candidateGroupKeys: [String]
    public let candidateLabels: [String]

    enum CodingKeys: String, CodingKey {
        case rows, columns
        case duplicateRows = "duplicate_rows"
        case candidateGroupKeys = "candidate_group_keys"
        case candidateLabels = "candidate_labels"
    }
}

public struct SpecPlan: Codable, Sendable, Equatable {
    public var task: String
    public var textColumn: String
    public var targetColumn: String
    public var groupColumn: String?
    public var labels: [String]
    public var metric: String
    public var baseModel: String
    public var instruction: String

    enum CodingKeys: String, CodingKey {
        case task, labels, metric, instruction
        case textColumn = "text_column"
        case targetColumn = "target_column"
        case groupColumn = "group_column"
        case baseModel = "base_model"
    }
}

public struct SpecSplit: Decodable, Sendable {
    public let rows: [String: Int]
    public let groups: [String: Int]
    public let overlap: [String: Int]
    public let warnings: [String]
    public let droppedDuplicatesOrEmpty: Int?
    public let droppedConflictingTexts: Int?

    enum CodingKeys: String, CodingKey {
        case rows, groups, overlap, warnings
        case droppedDuplicatesOrEmpty = "dropped_duplicates_or_empty"
        case droppedConflictingTexts = "dropped_conflicting_texts"
    }
}

public struct SpecScore: Decodable, Sendable {
    public let metric: String
    public let value: Double
    public let accuracy: Double?
    public let unparseable: Int?
    public let majorityClassMacroF1: Double?
    public let rows: Int

    enum CodingKeys: String, CodingKey {
        case metric, value, accuracy, unparseable, rows
        case majorityClassMacroF1 = "majority_class_macro_f1"
    }
}

public struct SpecFinal: Decodable, Sendable {
    public let metric: String
    public let base: Double
    public let tuned: Double
    public let gain: Double
    public let kept: String
    public let runId: String

    enum CodingKeys: String, CodingKey {
        case metric, base, tuned, gain, kept
        case runId = "run_id"
    }
}

public struct SpecTraining: Decodable, Sendable {
    public let batchSize: Int
    public let iters: Int
    public let learningRate: Double

    enum CodingKeys: String, CodingKey {
        case iters
        case batchSize = "batch_size"
        case learningRate = "learning_rate"
    }
}

public struct SpecSummary: Decodable, Sendable, Identifiable {
    public let id: String
    public let goal: String
    public let stage: String
}

struct SpecList: Decodable, Sendable {
    let sessions: [SpecSummary]
}

struct SpecModels: Decodable, Sendable {
    let models: [String]
}

extension ZorpClient {
    public func specList() async throws -> [SpecSummary] {
        try await json(SpecList.self, "GET", "api/dev/specialize").sessions
    }

    public func specBaseModels() async throws -> [String] {
        try await json(SpecModels.self, "GET", "api/dev/specialize/base-models").models
    }

    public func specShow(_ id: String) async throws -> SpecView {
        try await json(SpecView.self, "GET", "api/dev/specialize/\(id)")
    }

    public func specCreate(dataPath: String, goal: String) async throws -> SpecView {
        try await json(SpecView.self, "POST", "api/dev/specialize",
                       body: encode(["data_path": dataPath, "goal": goal]))
    }

    /// `plan` nil asks the chat model for one.
    public func specPlan(_ id: String, plan: SpecPlan?) async throws -> SpecView {
        var body: [String: Any] = [:]
        if let plan { body["plan"] = try JSONSerialization.jsonObject(with: JSONEncoder().encode(plan)) }
        return try await json(SpecView.self, "POST", "api/dev/specialize/\(id)/plan", body: encode(body))
    }

    public func specApprove(_ id: String, what: String) async throws -> SpecView {
        try await json(SpecView.self, "POST", "api/dev/specialize/\(id)/approve", body: encode(["what": what]))
    }

    /// `split`, `baseline`, `train` or `evaluate`.
    public func specStep(_ id: String, _ step: String) async throws -> SpecView {
        try await json(SpecView.self, "POST", "api/dev/specialize/\(id)/\(step)", body: encode([String: Any]()))
    }
}
