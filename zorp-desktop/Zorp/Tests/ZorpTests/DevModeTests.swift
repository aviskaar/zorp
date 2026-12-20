#if canImport(Testing)
import Foundation
import Testing
@testable import ZorpKit

@Test func trainEventsParse() {
    let initial = TrainEvent.parse(Data(#"{"type":"init","parameters":250000000,"device":"gpu","memory_total_gb":36,"data":"corpus","corpus_tokens":1000,"dropped_tokens":3}"#.utf8))
    #expect(initial == .initial(RunInfo(parameters: 250_000_000, device: "gpu", memoryTotalGB: 36, data: "corpus", corpusTokens: 1000, droppedTokens: 3)))
    // A run that said nothing about its data is "not reported", never synthetic.
    let silent = TrainEvent.parse(Data(#"{"type":"init","parameters":1,"device":"gpu","memory_total_gb":1}"#.utf8))
    if case .initial(let info)? = silent { #expect(info.data == nil && info.resumedFromStep == nil) } else { Issue.record("expected init") }
    // A resumed run says so, and a held-out loss rides on the steps that evaluated.
    let resumed = TrainEvent.parse(Data(#"{"type":"init","parameters":1,"device":"gpu","memory_total_gb":1,"val_tokens":512,"resumed_from_step":2000,"resumed_from":"/m/r/step_2000"}"#.utf8))
    if case .initial(let info)? = resumed { #expect(info.resumedFromStep == 2000 && info.valTokens == 512) } else { Issue.record("expected init") }
    let evaluated = TrainEvent.parse(Data(#"{"type":"step","step":20,"loss":3,"lr":0,"tokens":1,"tok_per_sec":1,"memory_gb":1,"eta_seconds":1,"val_loss":3.3,"peak_memory_gb":9.5}"#.utf8))
    if case .step(_, _, _, _, _, _, _, let val, let peak)? = evaluated { #expect(val == 3.3 && peak == 9.5) } else { Issue.record("expected step") }
    let step = TrainEvent.parse(Data(#"{"type":"step","step":10,"loss":3.5,"lr":0.0003,"tokens":4096,"tok_per_sec":900.5,"memory_gb":4.2,"eta_seconds":60}"#.utf8))
    #expect(step == .step(step: 10, loss: 3.5, lr: 0.0003, tokens: 4096, tokPerSec: 900.5, memoryGB: 4.2, etaSeconds: 60))
    #expect(TrainEvent.parse(Data(#"{"type":"error","message":"no MLX"}"#.utf8)) == .error(message: "no MLX"))
}

@Test func aTrainingConfigLeavesAbsentPathsOut() throws {
    let config = TrainingJobConfig(runId: "r", recipeName: "zorp-dense-250m")
    let object = try JSONSerialization.jsonObject(with: JSONEncoder().encode(config)) as? [String: Any]
    #expect(object?["recipe_name"] as? String == "zorp-dense-250m")
    #expect(object?["tokenizer_dir"] == nil)
    #expect(object?["dataset_path"] == nil)
    #expect(object?["sample_every_steps"] as? Int == 50)
}

@Test func aRecipeCountsItsParameters() {
    let recipe = ArchitectureRecipe(
        name: "tiny", family: "qwen", vocabSize: 100, maxPositionEmbeddings: 128, hiddenSize: 8,
        intermediateSize: 16, numHiddenLayers: 2, numAttentionHeads: 2, numKeyValueHeads: 1,
        rmsNormEps: 1e-6, ropeTheta: 10000, qkNorm: false, tieWordEmbeddings: true)
    let p = recipe.parameters
    #expect(p.embeddingParams == 800)
    #expect(p.totalParams == p.embeddingParams + p.attentionParams + p.mlpParams + p.normParams)
}

@MainActor
@Test func aCheckpointPathTravelsAsOneSegment() async throws {
    StubProtocol.reset(["POST /api/dev/models//tmp/runs/r1/step-100/serve": (200, #"{"status":"ok","port":9000,"base_url":"http://127.0.0.1:9000/v1"}"#)])
    let served = try await stubClient().devServe(checkpointDir: "/tmp/runs/r1/step-100")
    #expect(served.baseURL == "http://127.0.0.1:9000/v1")
}

@Test func aSegmentEncodesSlashes() {
    #expect(ZorpClient.segment("/tmp/a b") == "%2Ftmp%2Fa%20b")
    let url = stubClient().url(encodedPath: "/api/dev/models/\(ZorpClient.segment("/tmp/r"))/serve")
    #expect(url.absoluteString == "http://127.0.0.1:7777/api/dev/models/%2Ftmp%2Fr/serve")
}
#endif

#if canImport(Testing)
@Test func aKnownFileInAnAnswerBecomesALink() {
    let files: Set<String> = ["scratch/report.md"]
    let text = inline("See `scratch/report.md` and `missing.md`, [the report](./scratch/report.md), [x](file:///etc/passwd).", files: files)
    let links = text.runs.compactMap { $0.link }
    #expect(links.count == 2)
    #expect(links.allSatisfy { FileLink.path(of: $0) == "scratch/report.md" })
}

@Test func anUnknownRelativeLinkIsPlainText() {
    let text = inline("[gone](notes/old.md)", files: [])
    #expect(text.runs.allSatisfy { $0.link == nil })
}
#endif
