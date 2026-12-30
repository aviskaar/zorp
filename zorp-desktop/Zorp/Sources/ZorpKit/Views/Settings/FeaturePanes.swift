import AppKit
import SwiftUI

/// The agent the conversation runs under. A flavor with a description,
/// chosen by a person; locked once the conversation has answered.
///
/// Under the agents are the runs a person starts: an investigation and a
/// review panel. They are not agents. Nothing here selects one for the
/// conversation or stores one on it, and no model can start one.
struct AgentMenu: View {
    @Bindable var app: AppState
    @Bindable var session: SessionViewModel
    let onInvestigate: () -> Void
    let onPanel: () -> Void

    /// The Assistant's thread has no agent to pick, so there the menu holds
    /// only the runs.
    private var picksAgent: Bool { session === app.current }

    private var current: String {
        app.pendingAgent ?? app.current.agent ?? app.agentListing?.defaultName ?? "Default"
    }

    var body: some View {
        Menu {
            if picksAgent { agents }
            Section("Runs You Start") {
                Button("Investigator…", action: onInvestigate)
                    .disabled(session.isRunning || app.investigate?.available != true)
                Button("Review Panel…", action: onPanel)
                    .disabled(session.isRunning)
            }
        } label: {
            HStack(spacing: 6) {
                Text(verbatim: picksAgent ? "Agent: \(current.prefix(1).uppercased() + current.dropFirst())" : "Runs")
                Image(systemName: "chevron.down").font(.system(size: 8, weight: .semibold))
            }
            .zorpPill()
            .contentShape(Capsule())
        }
        .menuStyle(.button)
        .buttonStyle(.plain)
        .menuIndicator(.hidden)
        .fixedSize()
        .help(picksAgent
            ? "The agent this conversation runs under, fixed once it has answered; branch to change it. Also starts an investigation or a review panel."
            : "Start an investigation or a review panel")
    }

    @ViewBuilder
    private var agents: some View {
        Section("Agents") {
            Button("Default agent") { Task { await app.chooseAgent(nil) } }
            if let agents = app.agentListing?.agents, !agents.isEmpty {
                ForEach(agents) { agent in
                    Button {
                        Task { await app.chooseAgent(agent.name) }
                    } label: {
                        Text(agent.broken.map { "\(agent.name) (broken: \($0))" } ?? agent.name)
                    }
                    .disabled(agent.broken != nil)
                }
            }
        }
    }
}

/// What skills are installed and which are in this conversation's
/// context. Read only: loading a skill is the model's `skill` tool.
struct SkillsPopover: View {
    @Bindable var app: AppState
    @State private var active: ActiveSkillListing?
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("Skills").font(.headline)
            if let offer = app.skillListing?.offer, !offer.withheld.isEmpty {
                Text(offer.reason).font(.caption).foregroundStyle(theme.muted)
            }
            if let skills = app.skillListing?.skills, !skills.isEmpty {
                ForEach(skills) { skill in
                    let withheld = app.skillListing?.offer?.withheld.contains(skill.name) == true
                    let state = active?.skills.first { $0.name == skill.name }
                    HStack(alignment: .firstTextBaseline) {
                        Image(systemName: state?.active == true ? "checkmark.circle.fill" : "circle")
                            .foregroundStyle(state?.active == true ? theme.ok : theme.muted)
                        VStack(alignment: .leading, spacing: 1) {
                            Text(skill.name).bold()
                            Text(skill.description).font(.caption).foregroundStyle(theme.muted).lineLimit(2)
                        }
                        Spacer()
                        Text(skill.scope).font(.caption2).foregroundStyle(.tertiary)
                    }
                    .opacity(withheld ? 0.5 : 1)
                }
                Text("A checkmark means the skill's instructions are in this conversation's context. The model loads skills itself when a task matches.")
                    .font(.caption2).foregroundStyle(theme.muted)
            } else {
                Text("No skills installed.").foregroundStyle(theme.muted)
            }
        }
        .padding()
        .frame(width: 360)
        .task {
            if let id = app.current.sessionId {
                active = try? await app.client.activeSkills(id: id)
            }
        }
    }
}

struct AgentsSettingsView: View {
    @Bindable var app: AppState
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        SettingsPage(
            title: "Agents",
            subtitle: "Flavors with a description, picked per conversation. Put a flavor file in ~/.zorp/flavors/ or the workspace's .zorp/flavors/ to add one."
        ) {
            if let agents = app.agentListing?.agents, !agents.isEmpty {
                ForEach(agents) { agent in
                    SettingsSectionLabel(agent.name)
                    SettingsGroup {
                        if let description = agent.description {
                            SettingsRow(nil) { Text(description).font(.zorp(13)) }
                        }
                        SettingsValueRow(label: "Scope", value: agent.scope)
                        if let model = agent.model { SettingsValueRow(label: "Model", value: model, mono: true) }
                        if let broken = agent.broken {
                            SettingsRow(nil) { Text(broken).font(.zorp(12)).foregroundStyle(theme.danger) }
                        }
                        if agent.wantsPrivilege {
                            SettingsRow(nil) {
                                VStack(alignment: .leading, spacing: 6) {
                                    Text(agent.trusted
                                        ? "Trusted. Its privileged settings apply."
                                        : "Asks for more than an ordinary agent. Its privileged settings are ignored until you trust it, and editing the file revokes that.")
                                        .font(.zorp(12)).foregroundStyle(agent.trusted ? theme.muted : theme.warning)
                                    ForEach(agent.privilegeSummary, id: \.self) { line in
                                        Text("\u{2022} \(line)").font(.zorp(12)).foregroundStyle(theme.muted)
                                    }
                                    if !agent.trusted {
                                        Button("Trust \(agent.name)") { Task { await app.trust(agent: agent) } }
                                            .buttonStyle(.settingsSecondary)
                                            .padding(.top, 4)
                                    }
                                }
                            }
                        }
                    }
                }
            } else {
                SettingsGroup {
                    SettingsRow(nil) {
                        Text("No agents yet.").font(.zorp(13)).foregroundStyle(theme.muted)
                    }
                }
            }
        }
        .task { await app.refreshCapabilities() }
    }
}

struct McpSettingsView: View {
    @Bindable var app: AppState
    @State private var listing: McpListing?
    @State private var error: String?
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        SettingsPage(
            title: "MCP servers",
            subtitle: listing?.why ?? "Tool servers Zorp can load for a conversation."
        ) {
            if let listing {
                if let warning = listing.warning {
                    Label(warning, systemImage: "exclamationmark.triangle")
                        .font(.zorp(12)).foregroundStyle(theme.warning)
                }
                if !listing.sources.isEmpty {
                    SettingsGroup {
                        ForEach(listing.sources, id: \.self) { source in
                            SettingsRow(nil) {
                                Text(source).font(.system(size: 12, design: .monospaced)).foregroundStyle(theme.muted).textSelection(.enabled)
                            }
                        }
                    }
                }
                ForEach(listing.servers) { server in
                    SettingsSectionLabel(server.name)
                    SettingsGroup {
                        SettingsValueRow(label: "Transport", value: server.transport)
                        if let command = server.command { SettingsValueRow(label: "Command", value: command.joined(separator: " "), mono: true) }
                        if let url = server.url { SettingsValueRow(label: "URL", value: url, mono: true) }
                        SettingsValueRow(label: "Trust", value: server.trust)
                        SettingsValueRow(label: "Loaded", value: server.loaded ? "yes" : "no")
                    }
                }
            } else if let error {
                Text(error).font(.zorp(13)).foregroundStyle(theme.danger)
            } else {
                ProgressView().controlSize(.small)
            }
        }
        .task {
            do { listing = try await app.client.mcp() } catch { self.error = error.localizedDescription }
        }
    }
}

struct DataSettingsView: View {
    @Bindable var app: AppState
    @State private var state: DataState?
    @State private var confirm: String?
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        SettingsPage(
            title: "Data",
            subtitle: "What Zorp keeps on this Mac. None of these touch a file in your workspace."
        ) {
            if let state {
                SettingsGroup {
                    ForEach(state.files) { file in
                        SettingsRow(file.label, detail: file.what, labelWidth: nil) {
                            VStack(alignment: .trailing, spacing: 2) {
                                Text(file.exists ? ByteCountFormatter.string(fromByteCount: file.bytes ?? 0, countStyle: .file) : "not created")
                                    .font(.zorp(12)).foregroundStyle(theme.muted)
                                Text(file.path)
                                    .font(.system(size: 11, design: .monospaced))
                                    .foregroundStyle(theme.muted.opacity(0.8))
                                    .textSelection(.enabled)
                                    .lineLimit(1).truncationMode(.middle)
                            }
                            .frame(width: 250, alignment: .trailing)
                        }
                    }
                }
                SettingsSectionLabel("Clear")
                SettingsGroup {
                    SettingsRow("Conversations", detail: "Every conversation in the store", labelWidth: nil) {
                        Button("Delete All Conversations\u{2026}", role: .destructive) { confirm = "conversations" }
                            .buttonStyle(.settingsDanger)
                    }
                    SettingsRow("Search index", detail: "Rebuilt from the conversations", labelWidth: nil) {
                        Button("Delete the Search Index\u{2026}", role: .destructive) { confirm = "index" }
                            .buttonStyle(.settingsDanger)
                    }
                    SettingsRow("Settings", detail: state.resetNote, labelWidth: nil) {
                        Button("Reset Settings\u{2026}", role: .destructive) { confirm = "settings" }
                            .buttonStyle(.settingsDanger)
                    }
                }
            } else {
                ProgressView().controlSize(.small)
            }
        }
        .task { await load() }
        .confirmationDialog("This cannot be undone.", isPresented: Binding(get: { confirm != nil }, set: { if !$0 { confirm = nil } })) {
            Button("Delete", role: .destructive) {
                let what = confirm
                confirm = nil
                Task {
                    switch what {
                    case "conversations": await app.clearAllConversations()
                    case "index": await app.deleteSearchIndex()
                    case "settings":
                        await app.resetSettings()
                        // The guide opens in the main window; get this one out of its way.
                        NSApp.keyWindow?.close()
                    default: break
                    }
                    await load()
                }
            }
        }
    }

    private func load() async {
        state = try? await app.client.dataState()
    }
}

struct DoctorSettingsView: View {
    @Bindable var app: AppState
    @State private var report: DoctorReport?
    @State private var busy = false
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        SettingsPage(
            title: "Doctor",
            subtitle: "What this build can do and whether it can reach anything. The report never contains a key, only whether one is set."
        ) {
            if let report {
                SettingsGroup {
                    SettingsValueRow(label: "Version", value: report.version, mono: true)
                    SettingsValueRow(label: "Endpoint", value: report.baseURL, mono: true)
                    SettingsRow(nil) {
                        Label(report.healthy ? "Everything checked is fine." : "Something needs attention.",
                              systemImage: report.healthy ? "checkmark.seal" : "exclamationmark.triangle")
                            .font(.zorp(13))
                            .foregroundStyle(report.healthy ? theme.ok : theme.warning)
                    }
                }
                SettingsSectionLabel("Checks")
                SettingsGroup {
                    ForEach(Array(report.checks.enumerated()), id: \.offset) { _, check in
                        SettingsRow(nil) {
                            HStack(alignment: .firstTextBaseline, spacing: 10) {
                                Image(systemName: symbol(check.health)).foregroundStyle(color(check.health))
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(check.label).font(.zorp(13))
                                    Text(check.detail).font(.zorp(12)).foregroundStyle(theme.muted).textSelection(.enabled)
                                }
                            }
                        }
                    }
                }
            } else {
                ProgressView().controlSize(.small)
            }
            HStack(spacing: 8) {
                Spacer()
                Button("Copy report") {
                    guard let report else { return }
                    let text = report.checks.map { "[\($0.health)] \($0.label): \($0.detail)" }.joined(separator: "\n")
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString("zorp \(report.version)\n\(text)", forType: .string)
                }
                .buttonStyle(.settingsSecondary)
                .disabled(report == nil)
                Button(busy ? "Checking\u{2026}" : "Check the endpoint") { Task { await load(probe: true) } }
                    .buttonStyle(.settingsPrimary)
                    .disabled(busy)
            }
        }
        .task { await load(probe: false) }
    }

    private func load(probe: Bool) async {
        busy = true
        defer { busy = false }
        report = try? await app.client.doctor(probe: probe)
    }

    private func symbol(_ health: String) -> String {
        switch health {
        case "ok": return "checkmark.circle.fill"
        case "bad": return "xmark.octagon.fill"
        case "off": return "minus.circle"
        default: return "info.circle"
        }
    }

    private func color(_ health: String) -> Color {
        switch health {
        case "ok": return theme.ok
        case "bad": return theme.danger
        default: return theme.muted
        }
    }
}
