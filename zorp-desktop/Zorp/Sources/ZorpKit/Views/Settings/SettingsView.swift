import AppKit
import SwiftUI

/// Where people usually point Zorp. A preset fills the form; nothing is
/// saved until Save.
struct EndpointPreset: Identifiable, Hashable {
    let name: String
    let provider: ModelProvider
    let baseURL: String
    let needsKey: Bool
    var id: String { name }

    static let all: [EndpointPreset] = [
        EndpointPreset(name: "OpenRouter", provider: .openai, baseURL: "https://openrouter.ai/api/v1", needsKey: true),
        EndpointPreset(name: "OpenAI", provider: .openai, baseURL: "https://api.openai.com/v1", needsKey: true),
        EndpointPreset(name: "Anthropic", provider: .anthropic, baseURL: "https://api.anthropic.com", needsKey: true),
        EndpointPreset(name: "Ollama (this Mac)", provider: .openai, baseURL: "http://localhost:11434/v1", needsKey: false),
        EndpointPreset(name: "LM Studio (this Mac)", provider: .openai, baseURL: "http://localhost:1234/v1", needsKey: false),
        EndpointPreset(name: "Ollama Cloud", provider: .openai, baseURL: "https://ollama.com/v1", needsKey: true),
        EndpointPreset(name: "DeepSeek", provider: .openai, baseURL: "https://api.deepseek.com/v1", needsKey: true),
    ]
}

/// The Settings window: a list of sections on the left, the chosen pane
/// on the right, as Settings.dc.html draws it.
public struct SettingsView: View {
    @Bindable var app: AppState
    @State private var pane: SettingsPane = .model
    @Environment(\.zorpTheme) private var theme

    public init(app: AppState) {
        self.app = app
    }

    public var body: some View {
        VStack(spacing: 0) {
            // The design's 46pt title bar: chrome, a centred title, a hairline.
            Text("Settings")
                .font(.zorp(13, weight: .semibold))
                .foregroundStyle(theme.text.opacity(0.85))
                .frame(maxWidth: .infinity)
                .frame(height: 46)
                .background(theme.chrome)
                .overlay(alignment: .bottom) { Rectangle().fill(theme.border.opacity(0.75)).frame(height: 1) }
                .accessibilityAddTraits(.isHeader)
            content
        }
        .ignoresSafeArea(edges: .top)
        .toolbarBackground(.hidden, for: .windowToolbar)
        .background(SettingsWindowChrome(pane: pane))
        .font(.zorp(13))
        .foregroundStyle(theme.text)
        // The window adds the compact toolbar's 38pt on top of this, and the
        // header runs up under it, so the whole window is the design's 680.
        .frame(width: 960, height: 680 - 38)
        .background(theme.bg)
    }

    private var content: some View {
        HStack(spacing: 0) {
            VStack(alignment: .leading, spacing: 2) {
                ForEach(SettingsPane.allCases) { item in
                    SettingsNavItem(title: item.title, selected: pane == item) { pane = item }
                }
                Spacer(minLength: 0)
            }
            .padding(.vertical, 14)
            .padding(.horizontal, 10)
            .frame(width: 220)
            .frame(maxHeight: .infinity)
            .background(theme.chrome)
            .overlay(alignment: .trailing) { Rectangle().fill(theme.border.opacity(0.75)).frame(width: 1) }
            .accessibilityElement(children: .contain)
            .accessibilityLabel("Settings sections")

            Group {
                switch pane {
                case .model: ModelSettingsView(app: app) { pane = .connections }
                case .connections: ConnectionsSettingsView(app: app)
                case .workspace: WorkspaceSettingsView(app: app)
                case .agents: AgentsSettingsView(app: app)
                case .mcp: McpSettingsView(app: app)
                case .data: DataSettingsView(app: app)
                case .doctor: DoctorSettingsView(app: app)
                case .appearance: AppearanceSettingsView()
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(theme.bg)
        }
    }
}

/// Lets the content run under a transparent title bar, so the 46pt header
/// above is the title bar, traffic lights and all.
private struct SettingsWindowChrome: NSViewRepresentable {
    /// Passed only so a pane change re-applies the window settings, which
    /// SwiftUI otherwise resets when it retitles the window.
    let pane: SettingsPane

    func makeNSView(context: Context) -> NSView {
        let view = NSView()
        DispatchQueue.main.async { configure(view.window) }
        return view
    }

    func updateNSView(_ view: NSView, context: Context) {
        DispatchQueue.main.async { configure(view.window) }
    }

    private func configure(_ window: NSWindow?) {
        guard let window else { return }
        window.titlebarAppearsTransparent = true
        window.titleVisibility = .hidden
        window.styleMask.insert(.fullSizeContentView)
        if window.toolbar == nil {
            let toolbar = NSToolbar(identifier: "zorp.settings")
            toolbar.showsBaselineSeparator = false
            window.toolbar = toolbar
        }
        window.toolbarStyle = .unifiedCompact
        window.titlebarSeparatorStyle = .none
    }
}

enum SettingsPane: String, CaseIterable, Identifiable {
    case model, connections, workspace, agents, mcp, data, doctor, appearance
    var id: String { rawValue }

    var title: String {
        switch self {
        case .model: return "Models & providers"
        case .connections: return "Connections"
        case .workspace: return "Workspace"
        case .agents: return "Agents"
        case .mcp: return "MCP servers"
        case .data: return "Data"
        case .doctor: return "Doctor"
        case .appearance: return "Appearance"
        }
    }
}

private struct SettingsNavItem: View {
    let title: String
    let selected: Bool
    let action: () -> Void
    @State private var hover = false
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: 10, style: .continuous)
        Button(action: action) {
            Text(verbatim: title)
                .font(.zorp(13))
                .foregroundStyle(selected || hover ? theme.text : theme.text.opacity(0.78))
                .padding(.vertical, 8)
                .padding(.horizontal, 10)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(shape.fill(selected ? theme.surface : (hover ? theme.surface.opacity(0.6) : .clear)))
                .overlay(shape.strokeBorder(selected ? theme.border : .clear, lineWidth: 1))
                .contentShape(shape)
        }
        .buttonStyle(.plain)
        .onHover { hover = $0 }
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}

/// Picks one of the named themes. The app reads the same key and applies it.
struct AppearanceSettingsView: View {
    @AppStorage("zorp.theme") private var themeID = ZorpTheme.default.id
    @Environment(\.zorpTheme) private var current

    var body: some View {
        SettingsPage(
            title: "Appearance",
            subtitle: "Two Zorp themes, then six that developers already know from their editors. Every theme sets the same roles, so each screen works in all of them."
        ) {
            LazyVGrid(columns: [GridItem(.adaptive(minimum: 260), spacing: 18)], spacing: 18) {
                ForEach(ZorpTheme.all) { theme in
                    Button { themeID = theme.id } label: {
                        ThemeCard(theme: theme, selected: theme.id == themeID)
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(theme.name)
                    .accessibilityAddTraits(theme.id == themeID ? .isSelected : [])
                }
            }
            Text("Swatch order on each card: background, surface, text, primary (buttons, switches, active states), accent (code, data, status).")
                .font(.zorp(12))
                .foregroundStyle(current.muted)
        }
    }
}

/// A theme drawn as Themes.dc.html draws it: a miniature of the main window
/// in that theme's colours, its name and kind, five swatches and their hexes.
private struct ThemeCard: View {
    let theme: ZorpTheme
    let selected: Bool
    @Environment(\.zorpTheme) private var current

    private var kind: String {
        switch theme.id {
        case "zorp-midnight": return "Default \u{00B7} dark"
        case "zorp-daylight": return "Zorp \u{00B7} light"
        default: return "Editor \u{00B7} \(theme.isDark ? "dark" : "light")"
        }
    }

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: 20, style: .continuous)
        VStack(alignment: .leading, spacing: 12) {
            preview
            HStack(spacing: 8) {
                Text(verbatim: theme.name).font(.zorp(14, weight: .semibold)).foregroundStyle(current.text).lineLimit(1)
                Spacer(minLength: 4)
                Text(verbatim: kind)
                    .font(.zorp(11))
                    .foregroundStyle(current.muted)
                    .padding(.horizontal, 8).padding(.vertical, 2)
                    .background(Capsule().fill(current.border.opacity(0.6)))
                    .lineLimit(1)
            }
            HStack(spacing: 4) {
                ForEach(Array([theme.bg, theme.surface, theme.text, theme.primary, theme.accent].enumerated()), id: \.offset) { _, color in
                    RoundedRectangle(cornerRadius: 6).fill(color).frame(height: 20)
                        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(current.text.opacity(0.12), lineWidth: 1))
                }
            }
        }
        .padding(12)
        .background(shape.fill(current.surface))
        .overlay(shape.strokeBorder(selected ? current.primary : current.border, lineWidth: selected ? 2 : 1))
        .contentShape(shape)
    }

    private var preview: some View {
        let frame = RoundedRectangle(cornerRadius: 12, style: .continuous)
        return VStack(spacing: 0) {
            HStack(spacing: 2) {
                Capsule().fill(theme.bg).frame(width: 22, height: 8)
                Capsule().fill(theme.border).frame(width: 22, height: 8)
                Capsule().fill(theme.border).frame(width: 22, height: 8)
            }
            .padding(2)
            .background(Capsule().fill(theme.surface))
            .frame(maxWidth: .infinity)
            .frame(height: 22)
            .background(theme.chrome)
            .overlay(alignment: .bottom) { Rectangle().fill(theme.border).frame(height: 1) }
            HStack(spacing: 0) {
                VStack(alignment: .leading, spacing: 6) {
                    RoundedRectangle(cornerRadius: 6).fill(theme.primary).frame(height: 12)
                    RoundedRectangle(cornerRadius: 3).fill(theme.surface).frame(height: 6)
                    RoundedRectangle(cornerRadius: 3).fill(theme.border).frame(width: 31, height: 6)
                    RoundedRectangle(cornerRadius: 3).fill(theme.border).frame(width: 35, height: 6)
                    Spacer(minLength: 0)
                }
                .padding(.vertical, 8).padding(.horizontal, 6)
                .frame(width: 56)
                .frame(maxHeight: .infinity)
                .background(theme.chrome)
                .overlay(alignment: .trailing) { Rectangle().fill(theme.border).frame(width: 1) }
                GeometryReader { g in
                    VStack(alignment: .leading, spacing: 7) {
                        RoundedRectangle(cornerRadius: 8).fill(theme.surface)
                            .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(theme.border, lineWidth: 1))
                            .frame(width: g.size.width * 0.55, height: 14)
                            .frame(maxWidth: .infinity, alignment: .trailing)
                        RoundedRectangle(cornerRadius: 3).fill(theme.text.opacity(0.7)).frame(width: g.size.width * 0.85, height: 5)
                        RoundedRectangle(cornerRadius: 3).fill(theme.muted).frame(width: g.size.width * 0.6, height: 5)
                        RoundedRectangle(cornerRadius: 4).fill(theme.accent.opacity(0.85)).frame(width: g.size.width * 0.4, height: 8)
                        Spacer(minLength: 0)
                        Capsule().fill(theme.primary).frame(width: 48, height: 14)
                            .frame(maxWidth: .infinity, alignment: .trailing)
                    }
                }
                .padding(10)
            }
        }
        .frame(height: 150)
        .background(theme.bg)
        .clipShape(frame)
        .overlay(frame.strokeBorder(theme.border, lineWidth: 1))
    }
}

struct ModelSettingsView: View {
    @Bindable var app: AppState
    /// Opens the Connections pane, where more providers are kept.
    var addProvider: () -> Void = {}
    @State private var provider: ModelProvider = .openai
    @State private var baseURL = ""
    @State private var apiKey = ""
    @State private var model = ""
    @State private var maxTokens = ""
    @State private var filter = ""
    @State private var freeOnly = false
    @State private var status: String?
    @State private var statusIsError = false
    @State private var busy = false
    @State private var loaded = false
    @Environment(\.zorpTheme) private var theme

    private var shownModels: [ModelDetail] {
        let query = filter.trimmingCharacters(in: .whitespaces)
        return app.models.filter { detail in
            (!freeOnly || detail.isFree)
                && (query.isEmpty || detail.id.localizedCaseInsensitiveContains(query)
                    || (detail.name?.localizedCaseInsensitiveContains(query) ?? false))
        }
    }

    private var currentPreset: EndpointPreset? {
        EndpointPreset.all.first { $0.baseURL == baseURL && $0.provider == provider }
    }

    var body: some View {
        SettingsPage(
            title: "Models & providers",
            subtitle: "Where Zorp sends each conversation. Local models never leave this Mac."
        ) {
            LazyVGrid(columns: [GridItem(.adaptive(minimum: 190), spacing: 10)], spacing: 10) {
                ForEach(EndpointPreset.all) { preset in
                    ProviderCard(
                        title: preset.name,
                        detail: cardDetail(preset),
                        live: preset == currentPreset,
                        selected: preset == currentPreset
                    ) {
                        provider = preset.provider
                        baseURL = preset.baseURL
                        Task { await refreshModels() }
                    }
                }
                Button(action: addProvider) {
                    Text("+ Add provider")
                        .font(.zorp(13))
                        .foregroundStyle(theme.muted)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                        .frame(minHeight: 70)
                        .settingsCard(dashed: true)
                }
                .buttonStyle(.plain)
                .help("Keep more endpoints in Connections.")
            }

            SettingsGroup {
                SettingsRow("Endpoint") {
                    TextField("Endpoint", text: $baseURL, prompt: Text("https://openrouter.ai/api/v1"))
                        .settingsField(mono: true)
                        .onSubmit { Task { await refreshModels() } }
                }
                SettingsRow("Wire format") {
                    SettingsMenuField(title: provider.label) {
                        Picker("Wire format", selection: $provider) {
                            ForEach(ModelProvider.allCases) { Text($0.label).tag($0) }
                        }
                        .pickerStyle(.inline)
                        .labelsHidden()
                    }
                }
                SettingsRow("API key", detail: app.settings?.hasAPIKey == true ? keySourceText : "Not needed for a local model") {
                    HStack(spacing: 8) {
                        SecureField("API key", text: $apiKey, prompt: Text(app.settings?.hasAPIKey == true ? "Saved in your keychain" : "Paste a key"))
                            .settingsField()
                        if app.settings?.hasAPIKey == true, app.settings?.apiKeySource == .ui {
                            Button("Remove key") { Task { await app.clearAPIKey() } }
                                .buttonStyle(SettingsButtonStyle(kind: .secondary, height: 34))
                        }
                    }
                }
                SettingsRow("Max tokens") {
                    TextField("Max tokens", text: $maxTokens, prompt: Text("Provider default"))
                        .settingsField()
                }
            }

            SettingsSectionLabel("Model")
            SettingsGroup {
                SettingsRow(nil) {
                    HStack(spacing: 10) {
                        TextField("Filter", text: $filter, prompt: Text("Filter models"))
                            .settingsField()
                        Toggle(isOn: $freeOnly) {
                            Text("Free only").font(.zorp(13)).foregroundStyle(theme.text)
                        }
                        .toggleStyle(SettingsSwitchStyle())
                        .fixedSize()
                        Button {
                            Task { await refreshModels() }
                        } label: {
                            if app.isLoadingModels { ProgressView().controlSize(.small) } else { Text("Load models") }
                        }
                        .buttonStyle(SettingsButtonStyle(kind: .secondary, height: 34))
                        .disabled(baseURL.isEmpty || app.isLoadingModels)
                    }
                }
                if let error = app.modelsError {
                    SettingsRow(nil) {
                        Text(error).font(.zorp(12)).foregroundStyle(theme.danger)
                    }
                }
                SettingsRow(nil) {
                    List(shownModels, selection: Binding<String?>(get: { model.isEmpty ? nil : model }, set: { model = $0 ?? model })) { detail in
                        HStack {
                            VStack(alignment: .leading, spacing: 1) {
                                Text(detail.name ?? detail.id).font(.zorp(13))
                                if detail.name != nil {
                                    Text(detail.id).font(.system(size: 11, design: .monospaced)).foregroundStyle(theme.muted)
                                }
                            }
                            Spacer()
                            if let context = detail.contextLength {
                                Text("\(context / 1000)k").font(.zorp(12)).foregroundStyle(theme.muted).monospacedDigit()
                            }
                            if detail.isFree {
                                Text("free").font(.zorp(11)).foregroundStyle(theme.ok)
                                    .padding(.horizontal, 8).frame(height: 20)
                                    .background(theme.ok.opacity(0.15)).clipShape(Capsule())
                            }
                        }
                        .tag(detail.id)
                    }
                    .frame(height: 180)
                    .scrollContentBackground(.hidden)
                    .background(theme.bg, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
                    .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
                    .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(theme.border))
                }
                SettingsRow("Model") {
                    TextField("Model", text: $model, prompt: Text("Pick above, or type an id"))
                        .settingsField(mono: true)
                }
            }

            HStack(spacing: 8) {
                if let status {
                    Label(status, systemImage: statusIsError ? "xmark.octagon" : "checkmark.circle")
                        .foregroundStyle(statusIsError ? theme.danger : theme.ok)
                        .font(.zorp(12))
                        .lineLimit(3)
                }
                Spacer()
                Button("Test connection") { Task { await test() } }
                    .buttonStyle(.settingsSecondary)
                    .disabled(busy || baseURL.isEmpty || model.isEmpty)
                Button("Save") { Task { await save() } }
                    .buttonStyle(.settingsPrimary)
                    .disabled(busy || baseURL.isEmpty || model.isEmpty)
                    .keyboardShortcut(.return, modifiers: [.command])
            }

            if app.settings?.configured == true {
                TryoutSection(client: app.client)
            }
        }
        .task {
            guard !loaded else { return }
            loaded = true
            await app.refreshSettings()
            if let s = app.settings {
                provider = s.provider
                baseURL = s.baseURL
                model = s.model
                maxTokens = s.maxTokens.map(String.init) ?? ""
            }
            if !baseURL.isEmpty { await refreshModels() }
        }
    }

    private func cardDetail(_ preset: EndpointPreset) -> String {
        if !preset.needsKey { return "Runs on this Mac" }
        if preset == currentPreset, app.settings?.hasAPIKey == true { return "Key in Keychain" }
        return "Bring your own key"
    }

    private var keySourceText: String {
        switch app.settings?.apiKeySource {
        case .env?: return "Using ZORP_API_KEY from the environment."
        case .ui?: return "A key is saved in your keychain."
        default: return "A key is set."
        }
    }

    private func refreshModels() async {
        guard !baseURL.isEmpty else { return }
        await app.loadModels(baseURL: baseURL, apiKey: apiKey.isEmpty ? nil : apiKey)
    }

    private func test() async {
        busy = true
        defer { busy = false }
        do {
            let result = try await app.client.testConnection(
                provider: provider, baseURL: baseURL, model: model, apiKey: apiKey.isEmpty ? nil : apiKey)
            status = result.ok ? "The model answered." : (result.reason ?? "The model did not answer.")
            statusIsError = !result.ok
        } catch {
            status = error.localizedDescription
            statusIsError = true
        }
    }

    private func save() async {
        busy = true
        defer { busy = false }
        var update = SettingsUpdate(provider: provider, baseURL: baseURL.trimmingCharacters(in: .whitespaces), model: model)
        if let tokens = Int(maxTokens.trimmingCharacters(in: .whitespaces)), tokens > 0 {
            update.maxTokens = tokens
        }
        if !apiKey.isEmpty { update.apiKey = apiKey }
        if let error = await app.save(update) {
            status = error
            statusIsError = true
        } else {
            apiKey = ""
            status = "Saved. The next message uses \(model)."
            statusIsError = false
            app.wantsSettings = false
        }
    }
}

/// A provider card from the design: a status dot, a name, one muted line.
struct ProviderCard: View {
    let title: String
    let detail: String
    let live: Bool
    let selected: Bool
    let action: () -> Void
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        Button(action: action) {
            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 8) {
                    Circle().fill(live ? theme.ok : theme.border).frame(width: 8, height: 8)
                    Text(verbatim: title).font(.zorp(13, weight: .semibold)).foregroundStyle(theme.text).lineLimit(1)
                }
                Text(verbatim: detail).font(.zorp(12)).foregroundStyle(theme.muted).lineLimit(1)
            }
            .padding(14)
            .frame(maxWidth: .infinity, alignment: .leading)
            .settingsCard(selected: selected)
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}

struct WorkspaceSettingsView: View {
    @Bindable var app: AppState
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        SettingsPage(
            title: "Workspace",
            subtitle: "Zorp runs commands and writes files inside this folder. It asks before running a command unless you allow tool calls for a conversation."
        ) {
            SettingsGroup {
                SettingsValueRow(label: "Folder", value: app.workspace?.path ?? "None chosen", mono: true)
                if let scratch = app.workspace?.scratch {
                    SettingsValueRow(label: "Generated files", value: scratch, mono: true)
                }
                if let source = app.workspace?.source, source == "env" || source == "flag" {
                    SettingsRow(nil) {
                        Text("Set by \(source == "env" ? "ZORP_WORKSPACE" : "--workspace"), which wins over a folder chosen here.")
                            .font(.zorp(12)).foregroundStyle(theme.warning)
                    }
                }
            }
            HStack(spacing: 8) {
                Spacer()
                if let path = app.workspace?.path {
                    Button("Show in Finder") {
                        NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: path)])
                    }
                    .buttonStyle(.settingsSecondary)
                }
                Button("Choose\u{2026}") { WorkspacePicker.run(app: app) }
                    .buttonStyle(.settingsPrimary)
            }
        }
    }
}

/// The native folder picker, handing its answer to the server, which
/// checks the path the same way wherever it came from.
@MainActor
enum WorkspacePicker {
    static func run(app: AppState) {
        let panel = NSOpenPanel()
        panel.title = "Choose a Workspace"
        panel.message = "Zorp works inside this folder."
        panel.prompt = "Use This Folder"
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.canCreateDirectories = true
        panel.allowsMultipleSelection = false
        if let path = app.workspace?.path {
            panel.directoryURL = URL(fileURLWithPath: path)
        }
        app.wantsWorkspacePicker = false
        guard panel.runModal() == .OK, let url = panel.url else { return }
        Task { await app.chooseWorkspace(url.path) }
    }
}

/// Saved model connections: several endpoints kept at once, one of them
/// the default for a new conversation. Keys go to the keychain and the
/// server's memory, never the settings file.
struct ConnectionsSettingsView: View {
    @Bindable var app: AppState
    @State private var list: [ModelConnection] = []
    @State private var defaultId: String?
    @State private var keys: [String: String] = [:]
    @State private var selected: String?
    @State private var status: String?
    @State private var busy = false
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        SettingsPage(
            title: "Connections",
            subtitle: "Endpoints kept beside the main model. A new conversation uses the default; the picker under the composer switches one conversation to another."
        ) {
            LazyVGrid(columns: [GridItem(.adaptive(minimum: 190), spacing: 10)], spacing: 10) {
                ForEach(list) { c in
                    ProviderCard(
                        title: c.name,
                        detail: [c.id == defaultId ? "Default" : nil, c.hasAPIKey ? "Key in Keychain" : c.provider?.label]
                            .compactMap { $0 }.joined(separator: " \u{00B7} "),
                        live: c.id == defaultId,
                        selected: c.id == selected
                    ) { selected = c.id }
                }
                Menu {
                    ForEach(EndpointPreset.all) { p in
                        Button(p.name) { add(p) }
                    }
                    Divider()
                    Button("Custom") { add(nil) }
                } label: {
                    Text("+ Add provider")
                        .font(.zorp(13))
                        .foregroundStyle(theme.muted)
                        .frame(maxWidth: .infinity, minHeight: 70)
                        .settingsCard(dashed: true)
                }
                .menuStyle(.button)
                .buttonStyle(.plain)
                .menuIndicator(.hidden)
            }
            if let index = list.firstIndex(where: { $0.id == selected }) {
                editor(index)
            }
        }
        .onAppear(perform: load)
    }

    @ViewBuilder
    private func editor(_ index: Int) -> some View {
        let id = list[index].id
        SettingsSectionLabel("Connection")
        SettingsGroup {
            SettingsRow("Name") {
                TextField("Name", text: Binding(
                    get: { list[index].label ?? "" },
                    set: { list[index].label = $0 }))
                    .settingsField()
            }
            SettingsRow("Wire format") {
                SettingsMenuField(title: (list[index].provider ?? .openai).label) {
                    Picker("Wire format", selection: Binding(
                        get: { list[index].provider ?? .openai },
                        set: { list[index].provider = $0 })) {
                        ForEach(ModelProvider.allCases) { Text($0.label).tag($0) }
                    }
                    .pickerStyle(.inline)
                    .labelsHidden()
                }
            }
            SettingsRow("Endpoint") {
                TextField("Endpoint", text: $list[index].baseURL).settingsField(mono: true)
            }
            SettingsRow("Model") {
                TextField("Model", text: Binding(
                    get: { list[index].model ?? "" },
                    set: { list[index].model = $0.isEmpty ? nil : $0 }))
                    .settingsField(mono: true)
            }
            SettingsRow("Default", detail: "Used by new conversations", labelWidth: nil) {
                // The row already names it; the switch draws no label of its own.
                Toggle(isOn: Binding(
                    get: { defaultId == id },
                    set: { defaultId = $0 ? id : nil })) { EmptyView() }
                    .toggleStyle(SettingsSwitchStyle())
                    .accessibilityLabel("Default for new conversations")
            }
        }
        SettingsSectionLabel("Bring your own key")
        SettingsGroup {
            SettingsRow("API key", detail: list[index].hasAPIKey ? "Saved. Type to replace it." : "Optional") {
                SecureField("API key", text: Binding(get: { keys[id] ?? "" }, set: { keys[id] = $0 }),
                            prompt: Text(list[index].hasAPIKey ? "Saved in your keychain" : "Your key"))
                    .settingsField()
            }
            SettingsRow("Environment variable", detail: "Read the key from this instead") {
                TextField("Environment variable", text: Binding(
                    get: { list[index].apiKeyEnv ?? "" },
                    set: { list[index].apiKeyEnv = $0.isEmpty ? nil : $0.uppercased() }),
                    prompt: Text("MY_PROVIDER_KEY"))
                    .settingsField(mono: true)
            }
        }
        Text("Each connection uses only its own key, kept in the keychain or read from that variable. It never borrows the main model's key.")
            .font(.zorp(12)).foregroundStyle(theme.muted)
        HStack(spacing: 8) {
            if let status { Text(status).font(.zorp(12)).foregroundStyle(theme.danger) }
            Spacer()
            Button("Remove") { remove(id) }
                .buttonStyle(.settingsDanger)
            Button("Save") { Task { await save() } }
                .buttonStyle(.settingsPrimary)
                .keyboardShortcut(.defaultAction)
                .disabled(busy)
        }
    }

    private func load() {
        list = app.settings?.connections ?? []
        defaultId = app.settings?.defaultConnection
        keys = [:]
        if selected == nil { selected = list.first?.id }
    }

    private func add(_ preset: EndpointPreset?) {
        let label = preset?.name ?? "Connection"
        var id = ModelConnection.slug(label)
        if id.isEmpty { id = "connection" }
        var n = 2
        let base = id
        while list.contains(where: { $0.id == id }) { id = "\(base)-\(n)"; n += 1 }
        list.append(ModelConnection(id: id, label: label, provider: preset?.provider ?? .openai,
                                    baseURL: preset?.baseURL ?? "http://localhost:11434/v1"))
        selected = id
    }

    private func remove(_ id: String) {
        list.removeAll { $0.id == id }
        keys[id] = nil
        if defaultId == id { defaultId = nil }
        selected = list.first?.id
    }

    private func save() async {
        busy = true
        defer { busy = false }
        // Only keys somebody typed are sent; an untouched field keeps the
        // saved one.
        let typed = keys.filter { !$0.value.isEmpty }
        status = await app.saveConnections(list, defaultId: defaultId, keys: typed)
        if status == nil { load() }
    }
}
