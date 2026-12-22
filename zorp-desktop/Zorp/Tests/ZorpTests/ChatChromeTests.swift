import Foundation
import Testing
@testable import ZorpKit

private func settings(provider: String, baseURL: String) throws -> Settings {
    let json = """
    {"provider":"\(provider)","provider_source":"ui","base_url":"\(baseURL)","base_url_source":"ui",
     "model":"m","model_source":"ui","max_tokens_source":"default","has_api_key":false,
     "api_key_source":"default","configured":true}
    """
    return try JSONDecoder().decode(Settings.self, from: Data(json.utf8))
}

@Test func modelPillSaysLocalOrWhoServesIt() throws {
    #expect(ModelMenu.location(of: try settings(provider: "openai", baseURL: "http://localhost:11434/v1")) == "local")
    #expect(ModelMenu.location(of: try settings(provider: "openai", baseURL: "http://127.0.0.1:8080")) == "local")
    #expect(ModelMenu.location(of: try settings(provider: "openai", baseURL: "https://openrouter.ai/api/v1")) == "openrouter")
    #expect(ModelMenu.location(of: try settings(provider: "openai", baseURL: "https://api.openai.com/v1")) == "openai")
    #expect(ModelMenu.location(of: try settings(provider: "anthropic", baseURL: "https://api.anthropic.com")) == "anthropic")
}

@Test func approvalCardNamesWhatTheCallWouldDo() {
    #expect(ApprovalCard.summary(tool: "edit_file", arguments: #"{"path":"tests/turns.rs"}"#).title == "Edit tests/turns.rs")
    let run = ApprovalCard.summary(tool: "run_command", arguments: #"{"command":"rm -rf build"}"#)
    #expect(run.title == "Run a command" && run.detail == "rm -rf build")
    #expect(ApprovalCard.summary(tool: "fetch", arguments: "not json").detail == "not json")
}
