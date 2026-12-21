import SwiftUI

public struct MainWindowView: View {
    @Bindable var app: AppState
    @State private var showSkills = false
    @Environment(\.openSettings) private var openSettings
    @Environment(\.zorpTheme) private var theme

    public init(app: AppState) {
        self.app = app
    }

    public var body: some View {
        Group {
            switch app.mode {
            case .chat: chat
            case .assistant: AssistantView(app: app)
            case .studio: RLStudioView(app: app)
            }
        }
        .overlay {
            if app.showOnboarding {
                OnboardingView(app: app)
                    .transition(.opacity.combined(with: .scale(scale: 1.02)))
            }
        }
        .animation(.easeInOut(duration: 0.35), value: app.showOnboarding)
        .task { await app.start() }
        .onChange(of: app.wantsWorkspacePicker) {
            if app.wantsWorkspacePicker { WorkspacePicker.run(app: app) }
        }
        .onChange(of: app.wantsSettings) {
            if app.wantsSettings {
                app.wantsSettings = false
                openSettings()
            }
        }
    }

    private var chat: some View {
        NavigationSplitView {
            SidebarView(app: app)
                .navigationSplitViewColumnWidth(min: 220, ideal: 260, max: 380)
        } detail: {
            ConversationView(app: app, session: app.current)
                .background(theme.bg)
                .navigationTitle(app.current.title)
                .navigationSubtitle(app.workspace?.path.map { ($0 as NSString).abbreviatingWithTildeInPath } ?? "")
        }
        .inspector(isPresented: $app.showFiles) {
            FilesPane(app: app)
                .background(theme.chrome)
                .inspectorColumnWidth(min: 260, ideal: 340, max: 600)
        }
        .toolbar {
            ToolbarItem(placement: .principal) { ModeSwitcher(app: app) }
                .zorpOwnBackground()
            ToolbarItem(placement: .primaryAction) {
                ModelMenu(app: app) { openSettings() }
            }
            .zorpOwnBackground()
            ToolbarItem(placement: .primaryAction) {
                AgentMenu(app: app)
                    .labelStyle(.titleAndIcon)
                    .tint(theme.text)
                    .zorpPill()
            }
            .zorpOwnBackground()
            ToolbarItem(placement: .primaryAction) {
                Button {
                    showSkills.toggle()
                } label: {
                    Label("Skills", systemImage: "sparkles")
                }
                .help("Installed skills, and which are in this conversation")
                .popover(isPresented: $showSkills) { SkillsPopover(app: app) }
            }
            ToolbarItem(placement: .primaryAction) {
                Button {
                    app.showFiles.toggle()
                } label: {
                    Label("Files", systemImage: "sidebar.trailing")
                }
                .help("Show the workspace's files")
            }
        }
        .onChange(of: app.filesGeneration) {
            // A turn that wrote files is worth a look; open the pane once.
            if !app.showFiles, app.current.items.contains(where: { $0.isTool }) {
                Task {
                    if let listing = try? await app.client.listArtifacts(), !listing.files.isEmpty {
                        app.showFiles = true
                    }
                }
            }
        }
    }
}

/// The model the next message goes to, switchable from the toolbar.
struct ModelMenu: View {
    @Bindable var app: AppState
    let openSettings: () -> Void
    @Environment(\.zorpTheme) private var theme

    private var current: String {
        guard let settings = app.settings else { return "No model" }
        return settings.configured ? settings.model : "Set up a model"
    }

    var body: some View {
        Menu {
            if app.models.isEmpty {
                Text(app.modelsError ?? "No models listed yet")
            } else {
                ForEach(app.models.prefix(60)) { detail in
                    Button {
                        Task { await app.selectModel(detail.id) }
                    } label: {
                        if detail.id == app.settings?.model {
                            Label(detail.name ?? detail.id, systemImage: "checkmark")
                        } else {
                            Text(detail.name ?? detail.id)
                        }
                    }
                }
                if app.models.count > 60 {
                    Text("\(app.models.count - 60) more in Settings")
                }
            }
            Divider()
            Button("Model Settings…", action: openSettings)
        } label: {
            Label(current, systemImage: "cpu")
                .labelStyle(.titleAndIcon)
        }
        .menuStyle(.borderlessButton)
        .fixedSize()
        .tint(theme.text)
        .zorpPill()
        .help("The model the next message is sent to")
    }
}

/// A borderless menu or label drawn as a surface capsule with a border,
/// the way pills sit in the title bar and the composer.
private struct ZorpPillChrome: ViewModifier {
    @Environment(\.zorpTheme) private var theme

    func body(content: Content) -> some View {
        content
            .font(.zorp(12, weight: .medium))
            .foregroundStyle(theme.text)
            .padding(.horizontal, 10)
            .padding(.vertical, 3)
            .background(Capsule().fill(theme.surface))
            .overlay(Capsule().strokeBorder(theme.border, lineWidth: 1))
    }
}

extension View {
    func zorpPill() -> some View { modifier(ZorpPillChrome()) }
}

extension ToolbarContent {
    /// Items that draw their own capsule: on macOS 26 the toolbar would
    /// otherwise put its glass capsule behind them, a pill in a pill.
    @ToolbarContentBuilder
    func zorpOwnBackground() -> some ToolbarContent {
        if #available(macOS 26, *) {
            sharedBackgroundVisibility(.hidden)
        } else {
            self
        }
    }
}
