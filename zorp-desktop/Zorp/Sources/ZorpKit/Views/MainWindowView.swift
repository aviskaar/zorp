import AppKit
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
        window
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

    /// Every mode in one frame: the sidebar, the mode's page and the files
    /// side by side under one title bar, with the wordmark on the left, the
    /// mode pill in the middle, the model, Skills and Files on the right.
    /// The columns are the system's, so their dividers drag.
    private var window: some View {
        NavigationSplitView {
            SidebarView(app: app)
                .navigationSplitViewColumnWidth(min: 220, ideal: 264, max: 380)
                .zorpHidesSidebarToggle()
                .toolbar {
                    ToolbarItem(placement: .navigation) { Wordmark() }
                        .zorpOwnBackground()
                }
        } detail: {
            page
                .frame(minWidth: 360)
                .inspector(isPresented: $app.showFiles) {
                    FilesPane(app: app)
                        .background(theme.chrome)
                        .inspectorColumnWidth(min: 240, ideal: 300, max: 1000)
                }
        }
        .navigationSplitViewStyle(.balanced)
        // The window keeps its title for the Window menu and accessibility;
        // the bar itself shows none.
        .navigationTitle(title)
        .navigationSubtitle(subtitle)
        .zorpHidesToolbarTitle()
        .overlay(alignment: .top) { Rectangle().fill(theme.hairline).frame(height: 1) }
        .background(WindowChrome())
        .toolbarBackground(theme.chrome, for: .windowToolbar)
        .toolbarBackground(.visible, for: .windowToolbar)
        .toolbar {
            ToolbarItem(placement: .principal) { ModeSwitcher(app: app) }
                .zorpOwnBackground()
            ToolbarItem(placement: .primaryAction) {
                ModelMenu(app: app) { openSettings() }
            }
            .zorpOwnBackground()
            ToolbarItem(placement: .primaryAction) {
                Button {
                    showSkills.toggle()
                } label: {
                    Label {
                        Text("Skills")
                    } icon: {
                        Image(systemName: "sparkle").foregroundStyle(theme.soft)
                    }
                    .labelStyle(.titleAndIcon)
                }
                .buttonStyle(ZorpChipButtonStyle())
                .help("Installed skills, and which are in this conversation")
                .popover(isPresented: $showSkills) { SkillsPopover(app: app) }
            }
            .zorpOwnBackground()
            ToolbarItem(placement: .primaryAction) {
                Button {
                    withAnimation(.easeOut(duration: 0.15)) { app.showFiles.toggle() }
                } label: {
                    Image(systemName: "sidebar.trailing")
                        .accessibilityLabel("Files")
                }
                .buttonStyle(ZorpChipButtonStyle(isOn: app.showFiles))
                .help(app.showFiles ? "Hide the workspace's files" : "Show the workspace's files")
            }
            .zorpOwnBackground()
        }
        .onChange(of: app.filesGeneration) {
            // A turn that wrote files is worth a look; open the pane once.
            if app.mode == .chat, !app.showFiles, app.current.items.contains(where: { $0.isTool }) {
                Task {
                    if let listing = try? await app.client.listArtifacts(), !listing.files.isEmpty {
                        app.showFiles = true
                    }
                }
            }
        }
    }
}

extension MainWindowView {
    @ViewBuilder
    private var page: some View {
        switch app.mode {
        case .chat: ConversationView(app: app, session: app.current)
        case .assistant: AssistantView(app: app)
        case .studio: RLStudioView(app: app)
        }
    }

    private var title: String {
        switch app.mode {
        case .chat: app.current.title
        case .assistant: "Assistant"
        case .studio: "RL Studio"
        }
    }

    /// Shown where the system shows a subtitle; the Assistant's says
    /// whether its messages leave this Mac.
    private var subtitle: String {
        switch app.mode {
        case .chat: ""
        case .assistant: LocalModel.subtitle(app.settings)
        case .studio: app.studioSection.title
        }
    }
}

/// The model the next message goes to, and where it runs, switchable
/// from the title bar.
struct ModelMenu: View {
    @Bindable var app: AppState
    let openSettings: () -> Void
    @Environment(\.zorpTheme) private var theme

    private var current: String {
        guard let settings = app.settings else { return "No model" }
        return settings.configured ? "\(settings.model) · \(Self.location(of: settings))" : "Set up a model"
    }

    /// `local` for a server on this Mac, otherwise who serves it:
    /// `openrouter` for openrouter.ai, `anthropic` for Anthropic's wire format.
    static func location(of settings: Settings) -> String {
        let host = URL(string: settings.baseURL)?.host?.lowercased() ?? ""
        if ["localhost", "127.0.0.1", "::1", "0.0.0.0"].contains(host) || host.hasSuffix(".local") {
            return "local"
        }
        if settings.provider == .anthropic { return "anthropic" }
        let labels = host.split(separator: ".")
        return labels.count >= 2 ? String(labels[labels.count - 2]) : (host.isEmpty ? settings.provider.rawValue : host)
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
            HStack(spacing: 6) {
                Circle()
                    .fill(app.settings?.configured == true ? theme.ok : theme.warning)
                    .frame(width: 8, height: 8)
                Text(verbatim: current)
                    .font(.system(size: 12, design: .monospaced))
                    .lineLimit(1)
                Image(systemName: "chevron.down").font(.system(size: 9, weight: .semibold))
            }
            .foregroundStyle(theme.text.opacity(0.85))
            .padding(.leading, 8)
            .padding(.trailing, 12)
            .frame(height: 32)
            .background(Capsule().fill(theme.surface))
            .overlay(Capsule().strokeBorder(theme.border, lineWidth: 1))
            .contentShape(Capsule())
        }
        .menuStyle(.button)
        .buttonStyle(.plain)
        .menuIndicator(.hidden)
        .fixedSize()
        .help("The model the next message is sent to")
    }
}

/// The design's small control: a 32pt capsule on the surface colour with a
/// hairline. `isOn` tints it with the primary colour, for a pane that is open.
struct ZorpChipButtonStyle: ButtonStyle {
    var isOn = false
    @Environment(\.zorpTheme) private var theme
    @Environment(\.isEnabled) private var isEnabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.zorp(12))
            .foregroundStyle(isOn ? (theme.isDark ? theme.soft : theme.primary) : theme.text.opacity(0.85))
            .padding(.horizontal, 10)
            .frame(minWidth: 32, minHeight: 32)
            .background(Capsule().fill(isOn ? theme.primary.opacity(theme.isDark ? 0.2 : 0.12) : theme.surface))
            .overlay(Capsule().strokeBorder(isOn ? theme.primary.opacity(0.45) : theme.border, lineWidth: 1))
            .opacity(isEnabled ? (configuration.isPressed ? 0.75 : 1) : 0.45)
            .contentShape(Capsule())
    }
}

/// A borderless menu or label drawn as a 32pt surface capsule with a
/// border, the way pills sit in the title bar and the composer.
private struct ZorpPillChrome: ViewModifier {
    @Environment(\.zorpTheme) private var theme

    func body(content: Content) -> some View {
        content
            .font(.zorp(12))
            .foregroundStyle(theme.text.opacity(0.85))
            .padding(.horizontal, 12)
            .frame(height: 32)
            .background(Capsule().fill(theme.surface))
            .overlay(Capsule().strokeBorder(theme.border, lineWidth: 1))
    }
}

/// The ZORP wordmark at the head of the title bar.
struct Wordmark: View {
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        Text("ZORP")
            .font(.zorp(13, weight: .light))
            .tracking(13 * 0.32)
            .foregroundStyle(theme.muted)
            .padding(.leading, 6)
            .accessibilityHidden(true)
    }
}

extension View {
    /// The sidebar is always there in the design; it has no toggle in the bar.
    func zorpHidesSidebarToggle() -> some View { toolbar(removing: .sidebarToggle) }

    func zorpPill() -> some View { modifier(ZorpPillChrome()) }

    /// The title stays the window's, for the Window menu and VoiceOver,
    /// but the bar does not draw it.
    @ViewBuilder
    func zorpHidesToolbarTitle() -> some View {
        if #available(macOS 15, *) {
            toolbar(removing: .title)
        } else {
            self
        }
    }
}

/// The design's title bar over system split columns. SwiftUI makes the
/// sidebar full height and lays the bar out from its trailing edge, which
/// would push the wordmark off the traffic lights and centre the mode pill
/// on the page rather than the window. So the columns start under the bar,
/// the bar is one section, and a flexible space keeps the model, Skills
/// and Files at the trailing edge. SwiftUI rebuilds the bar when the mode
/// changes, so this runs again whenever an item comes or goes.
private struct WindowChrome: NSViewRepresentable {
    final class Coordinator {
        var observers: [NSObjectProtocol] = []
        deinit { observers.forEach(NotificationCenter.default.removeObserver) }
    }

    func makeCoordinator() -> Coordinator { Coordinator() }

    func makeNSView(context: Context) -> NSView {
        let view = NSView()
        for name in [NSToolbar.willAddItemNotification, NSToolbar.didRemoveItemNotification] {
            context.coordinator.observers.append(NotificationCenter.default.addObserver(
                forName: name, object: nil, queue: .main
            ) { [weak view] note in
                guard let window = view?.window, note.object as? NSToolbar === window.toolbar else { return }
                DispatchQueue.main.async { Self.apply(to: window) }
            })
        }
        return view
    }

    func updateNSView(_ view: NSView, context: Context) {
        DispatchQueue.main.async { Self.apply(to: view.window) }
    }

    static func apply(to window: NSWindow?) {
        guard let window else { return }
        window.toolbarStyle = .unified
        if let root = window.contentView { underBar(root) }
        guard let toolbar = window.toolbar else { return }
        while let i = toolbar.items.firstIndex(where: { $0 is NSTrackingSeparatorToolbarItem }) {
            toolbar.removeItem(at: i)
        }
        if let centre = toolbar.items.firstIndex(where: { toolbar.centeredItemIdentifiers.contains($0.itemIdentifier) }),
           centre + 1 < toolbar.items.count,
           toolbar.items[centre + 1].itemIdentifier != .flexibleSpace {
            toolbar.insertItem(withItemIdentifier: .flexibleSpace, at: centre + 1)
        }
    }

    private static func underBar(_ view: NSView) {
        if let split = view as? NSSplitView, let controller = split.delegate as? NSSplitViewController {
            for item in controller.splitViewItems where item.allowsFullHeightLayout {
                item.allowsFullHeightLayout = false
            }
        }
        view.subviews.forEach(underBar)
    }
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
