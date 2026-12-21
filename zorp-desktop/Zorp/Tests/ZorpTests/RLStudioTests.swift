#if canImport(Testing)
import Foundation
import Testing
@testable import ZorpKit

@Test func fineTuneEventsParse() {
    #expect(TrainEvent.parse(Data(#"{"type":"val","step":9,"loss":0.97}"#.utf8)) == .val(step: 9, loss: 0.97))
    #expect(TrainEvent.parse(Data(#"{"type":"done"}"#.utf8)) == .done)
}

@Test func aFineTuneIsListedWithItsBaseModel() throws {
    let listed = try JSONDecoder().decode(CheckpointMetadata.self, from: Data(
        #"{"run_id":"ft-1","step":20,"loss":0.7,"checkpoint_dir":"/m/ft-1/adapters","created_at_iso":"t","kind":"finetune","base_model":"org/base"}"#.utf8))
    #expect(listed.isFineTune && listed.baseModel == "org/base")
    // A server from before fine-tunes were listed sends no kind.
    let old = try JSONDecoder().decode(CheckpointMetadata.self, from: Data(
        #"{"run_id":"r","step":1,"loss":1,"checkpoint_dir":"/m/r/step_1","created_at_iso":"t"}"#.utf8))
    #expect(!old.isFineTune)
}

@Test func aFineTuneConfigSendsAnEmptyDatasetPath() throws {
    var config = FineTuneJobConfig(runId: "ft", baseModel: "org/base")
    config.iters = 40
    let object = try JSONSerialization.jsonObject(with: JSONEncoder().encode(config)) as? [String: Any]
    #expect(object?["run_id"] as? String == "ft")
    #expect(object?["method"] as? String == "lora")
    #expect(object?["iters"] as? Int == 40)
    // The server writes the dataset and fills the path in, but will not
    // parse a config without the field.
    #expect(object?["dataset_path"] as? String == "")
}

@Test func onlyAThumbsUpOrARewriteIsTrainedOn() throws {
    func row(_ feedback: String?, _ edited: String?) throws -> WorkLogRow {
        var json: [String: Any] = ["id": "w", "model": "m", "prompt": "p", "answer": "a"]
        json["feedback"] = feedback
        json["edited_answer"] = edited
        return try JSONDecoder().decode(WorkLogRow.self, from: JSONSerialization.data(withJSONObject: json))
    }
    #expect(try row("up", nil).trainsOn)
    #expect(try row(nil, "better").trainsOn)
    #expect(try !row("down", nil).trainsOn)
    #expect(try !row(nil, "  ").trainsOn)
    #expect(try !row(nil, nil).trainsOn)
}

private func settings(baseURL: String, model: String, defaultConnection: String? = nil) throws -> Settings {
    let connection = defaultConnection.map { #","default_connection":"\#($0)""# } ?? ""
    return try JSONDecoder().decode(Settings.self, from: Data("""
    {"provider":"openai","provider_source":"ui","base_url":"\(baseURL)","base_url_source":"ui",
     "model":"\(model)","model_source":"ui","max_tokens":null,"max_tokens_source":"default",
     "has_api_key":false,"api_key_source":"default","configured":true\(connection)}
    """.utf8))
}

/// A default connection steps aside for the served model and comes back with
/// the rest, or new conversations would never reach what was trained.
@Test func aDefaultConnectionComesBackAfterRelaunch() throws {
    let defaults = UserDefaults(suiteName: "rlstudio-test-\(UUID().uuidString)")!
    let before = try settings(baseURL: "https://api.example.com/v1", model: "big", defaultConnection: "work")
    ServedModel.rememberPrevious(before, servedBaseURL: "http://127.0.0.1:5000/v1", defaults: defaults)
    let stale = try settings(baseURL: "http://127.0.0.1:5000/v1", model: "ft")
    let restore = try #require(ServedModel.restoreAfterRelaunch(stale, defaults: defaults))
    #expect(restore.defaultConnection == "work" && restore.model == "big")
}

/// "Use in Chat" points chat at a port that dies with the app. A relaunch
/// that finds chat still pointed there puts the earlier model back, and only
/// then: a model the person chose since is left alone.
@Test func aRelaunchRestoresTheModelChatUsedBeforeUseInChat() throws {
    let defaults = UserDefaults(suiteName: "rlstudio-test-\(UUID().uuidString)")!
    let before = try settings(baseURL: "http://localhost:11434/v1", model: "mine")
    ServedModel.rememberPrevious(before, servedBaseURL: "http://127.0.0.1:5000/v1", defaults: defaults)
    // Serving a second fine-tune keeps "mine" as the one to go back to.
    let serving = try settings(baseURL: "http://127.0.0.1:5000/v1", model: "ft-1")
    ServedModel.rememberPrevious(serving, servedBaseURL: "http://127.0.0.1:6000/v1", defaults: defaults)

    let chosenSince = try settings(baseURL: "https://api.example.com/v1", model: "other")
    #expect(ServedModel.restoreAfterRelaunch(chosenSince, defaults: defaults) == nil)

    let stale = try settings(baseURL: "http://127.0.0.1:6000/v1", model: "ft-2")
    let restore = try #require(ServedModel.restoreAfterRelaunch(stale, defaults: defaults))
    #expect(restore.baseURL == "http://localhost:11434/v1" && restore.model == "mine" && restore.provider == .openai)
    // Once restored, the next launch leaves things as they are.
    #expect(ServedModel.restoreAfterRelaunch(stale, defaults: defaults) == nil)
}

@MainActor
@Test func aRoundIsSuggestedOnlyAfterEnoughNewExamples() async throws {
    let defaults = UserDefaults(suiteName: "rlstudio-test-\(UUID().uuidString)")!
    let rows = (0..<12).map { #"{"id":"w\#($0)","model":"m","prompt":"p","answer":"a","feedback":"up","edited_answer":null}"# }
    StubProtocol.reset([
        "GET /api/dev/status": (200, #"{"environment_status":"ready","python_path":"/p"}"#),
        "GET /api/dev/worklog": (200, #"{"status":"ok","counts":{"total":12,"thumbs_up":12,"thumbs_down":0,"edited":0},"rows":[\#(rows.joined(separator: ","))]}"#),
    ])
    let model = DevModeModel(client: stubClient(), defaults: defaults)
    await model.refreshAvailability()
    #expect(model.trainable == 12 && model.newExamples == 12 && model.suggestsRound)
    defaults.set(5, forKey: DevModeModel.lastRoundKey)
    #expect(model.newExamples == 7 && !model.suggestsRound)
}


/// A Specialize session as the server returned it after a real run: every
/// part the pane draws decodes, and the gates are read by stage.
@Test func specializeViewDecodes() throws {
    let json = #"{"status":"ok","session":{"id":"spec-1797794792468","goal":"[Specialize QA] Tell me whether a text message is a scam","data_path":"/private/tmp/claude-501/s/616464629627/scratchpad/spec-smoke/messages-qa.csv","created_at_unix":1797794792,"approvals":["data","plan","train"],"running":null,"error":null,"run_id":"spec-1797794792468","agent_note":null},"stage":"evaluated","training_running":false,"eda":{"rows":300,"columns":{"sender":{"missing":0,"distinct":150,"length_p50":9,"length_p95":9,"repeated_values":150},"message":{"missing":0,"distinct":134,"length_p50":42,"length_p95":93,"repeated_values":52},"label":{"missing":0,"distinct":2,"length_p50":2,"length_p95":4,"repeated_values":2,"label_counts":{"ok":202,"scam":98}}},"duplicate_rows":7,"candidate_group_keys":["sender","message"],"candidate_labels":["label"]},"plan":{"task":"classify","text_column":"message","target_column":"label","group_column":"sender","labels":["ok","scam"],"metric":"macro_f1","base_model":"mlx-community/Qwen3-0.6B-4bit","instruction":"Classify this text message as either \"ok\" or \"scam\". Reply with exactly one of these two labels and nothing else: ok, scam."},"split":{"warnings":[],"dropped_duplicates_or_empty":7,"dropped_conflicting_texts":0,"overlap":{"train_test":0,"train_val":0,"val_test":0},"rows":{"train":234,"val":29,"test":30},"groups":{"train":120,"val":15,"test":15},"label_counts":{"train":{"ok":156,"scam":78},"val":{"ok":20,"scam":9},"test":{"ok":20,"scam":10}},"test_sha256":"358481c3a3fadd866bcb97dbe86f148482a56375bc0f582a7edd3060cfcff532"},"baseline":{"metric":"macro_f1","value":0.304029304029304,"accuracy":0.36666666666666664,"unparseable":0,"majority_class_macro_f1":0.4,"rows":30,"model":"mlx-community/Qwen3-0.6B-4bit","adapter_path":null,"test_sha256":"358481c3a3fadd866bcb97dbe86f148482a56375bc0f582a7edd3060cfcff532","seconds":0.6},"final":{"metric":"macro_f1","base":0.304029304029304,"tuned":1.0,"gain":0.6959706959706959,"kept":"tuned","run_id":"spec-1797794792468","test_sha256":"358481c3a3fadd866bcb97dbe86f148482a56375bc0f582a7edd3060cfcff532"},"gates":[{"stage":"planned","missing":[]},{"stage":"split","missing":[]},{"stage":"baselined","missing":[]},{"stage":"trained","missing":[]},{"stage":"evaluated","missing":[]}],"training":{"batch_size":4,"iters":177,"learning_rate":0.0001,"checkpoint_every_steps":29}}"#
    let view = try JSONDecoder().decode(SpecView.self, from: Data(json.utf8))
    #expect(view.session?.approvals == ["data", "plan", "train"])
    #expect(view.plan?.groupColumn == "sender")
    #expect(view.split?.overlap.values.reduce(0, +) == 0)
    #expect(view.eda?.columns["label"]?.labelCounts?["scam"] == 98)
    #expect(view.final?.kept == "tuned")
    #expect(view.gatesMissing("evaluated") == [])
    #expect(view.gatesMissing("nonsense") == nil)
}

#endif
