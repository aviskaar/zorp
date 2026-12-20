import Foundation

// RL Studio's fine-tune and feedback routes: `/api/dev/finetune/start` and
// `/api/dev/worklog*` in `zorp-web/src/train.rs`. A person's thumbs and
// better answers are the only training signal (ADR 0063, 0143).

/// A fine-tune round, as `zorp_train::manifest::FineTuneJobConfig` reads it.
/// The dataset path is sent empty: the server writes the dataset and fills
/// it in, but the config does not parse without the field.
public struct FineTuneJobConfig: Encodable, Sendable {
    public var runId: String
    /// `lora` (adapters) or `sft` (every weight). DPO is refused by the trainer.
    public var method = "lora"
    /// A Hugging Face id or a local model folder.
    public var baseModel: String
    public var learningRate = 1e-5
    public var batchSize = 2
    public var iters = 100
    public var loraLayers = 16
    public var checkpointEverySteps = 50

    public init(runId: String, baseModel: String) {
        self.runId = runId
        self.baseModel = baseModel
    }

    enum CodingKeys: String, CodingKey {
        case method
        case runId = "run_id"
        case datasetPath = "dataset_path"
        case baseModel = "base_model"
        case learningRate = "learning_rate"
        case batchSize = "batch_size"
        case iters
        case loraLayers = "lora_layers"
        case checkpointEverySteps = "checkpoint_every_steps"
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(runId, forKey: .runId)
        try c.encode(method, forKey: .method)
        try c.encode(baseModel, forKey: .baseModel)
        try c.encode("", forKey: .datasetPath)
        try c.encode(learningRate, forKey: .learningRate)
        try c.encode(batchSize, forKey: .batchSize)
        try c.encode(iters, forKey: .iters)
        try c.encode(loraLayers, forKey: .loraLayers)
        try c.encode(checkpointEverySteps, forKey: .checkpointEverySteps)
    }
}

public struct FineTuneStart: Decodable, Sendable {
    public let status: String
    public let error: String?
    public let examples: Int?
    public var ok: Bool { status == "ok" }
}

/// One answer a person rated in chat.
public struct WorkLogRow: Decodable, Identifiable, Hashable, Sendable {
    public let id: String
    public let model: String
    public let prompt: String
    public let answer: String
    public let feedback: String?
    public let editedAnswer: String?

    enum CodingKeys: String, CodingKey {
        case id, model, prompt, answer, feedback
        case editedAnswer = "edited_answer"
    }

    /// Whether the next round trains on it: a thumbs-up or a better answer.
    public var trainsOn: Bool {
        feedback == "up" || !(editedAnswer?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ?? true)
    }
}

public struct WorkLogCounts: Decodable, Hashable, Sendable {
    public let total: Int
    public let thumbsUp: Int
    public let thumbsDown: Int
    public let edited: Int

    enum CodingKeys: String, CodingKey {
        case total, edited
        case thumbsUp = "thumbs_up"
        case thumbsDown = "thumbs_down"
    }
}

struct WorkLogListing: Decodable {
    let counts: WorkLogCounts?
    let rows: [WorkLogRow]?
    let error: String?
}

struct WorkLogRecorded: Decodable {
    let id: String?
    let error: String?
}

extension ZorpClient {
    public func devStartFineTune(_ config: FineTuneJobConfig, externalDataset: String?, externalValidation: String?) async throws -> FineTuneStart {
        let configObject = try JSONSerialization.jsonObject(with: JSONEncoder().encode(config))
        var body: [String: Any] = ["config": configObject]
        if let externalDataset { body["external_dataset"] = externalDataset }
        if let externalValidation { body["external_val_dataset"] = externalValidation }
        return try await json(FineTuneStart.self, "POST", "api/dev/finetune/start", body: encode(body))
    }

    public func devWorkLog() async throws -> (counts: WorkLogCounts?, rows: [WorkLogRow]) {
        let listing = try await json(WorkLogListing.self, "GET", "api/dev/worklog")
        if let error = listing.error { throw APIError.http(status: 500, body: error) }
        return (listing.counts, listing.rows ?? [])
    }

    /// Record one answer, returning its id for the feedback that follows.
    public func devRecordWorkLog(sessionId: String?, model: String, prompt: String, answer: String) async throws -> String {
        let body: [String: Any] = [
            "session_id": sessionId ?? "", "model": model, "prompt": prompt, "answer": answer, "tool_calls": [Any](),
        ]
        let recorded = try await json(WorkLogRecorded.self, "POST", "api/dev/worklog", body: encode(body))
        guard let id = recorded.id else { throw APIError.http(status: 500, body: recorded.error ?? "not recorded") }
        return id
    }

    public func devSetFeedback(id: String, feedback: String?, editedAnswer: String?) async throws {
        var body: [String: Any] = [:]
        if let feedback { body["feedback"] = feedback }
        if let editedAnswer { body["edited_answer"] = editedAnswer }
        let path = "/api/dev/worklog/\(Self.segment(id))/feedback"
        _ = try await send("POST", path, body: encode(body), encodedPath: path)
    }
}
