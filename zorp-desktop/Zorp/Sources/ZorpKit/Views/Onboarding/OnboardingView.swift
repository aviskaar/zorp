import AppKit
import SwiftUI

/// The guided first run: shown on a fresh install and after Reset Settings.
/// It is a client for the same settings and workspace routes the Settings
/// window uses and holds nothing of its own; closing it early leaves the
/// app exactly as configured as it was.
///
/// Drawn as Onboarding.dc.html draws it: the mark, a title, and the steps as
/// numbered cards, the current one tinted and holding its controls, then one
/// full-width action and a quiet way out.
struct OnboardingView: View {
    @Bindable var app: AppState
    @State private var step: Step = .workspace
    @State private var draft = ModelDraft()
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.zorpTheme) private var theme

    enum Step: Int, CaseIterable {
        case workspace, model, done
    }

    var body: some View {
        GeometryReader { geo in
            ScrollView {
                VStack(spacing: 22) {
                    if step != .model {
                        ZorpMark()
                            .transition(.opacity.combined(with: .scale(scale: 0.9)))
                    }
                    header
                    VStack(spacing: 8) {
                        WorkspaceStep(app: app, state: state(.workspace))
                        ModelStep(app: app, state: state(.model), draft: $draft) { Task { await loadModels() } }
                        StartStep(app: app, state: state(.done))
                    }
                    footer
                }
                .frame(maxWidth: 520)
                .padding(24)
                .frame(maxWidth: .infinity, minHeight: geo.size.height)
            }
            .scrollContentBackground(.hidden)
        }
        .background(theme.bg.ignoresSafeArea())
        .background(BareTitleBar(step: step))
        .font(.zorp(13))
        .foregroundStyle(theme.text)
        .toolbar(.hidden, for: .windowToolbar)
        .onAppear { step = .workspace }
    }

    private func state(_ s: Step) -> StepState {
        s == step ? .current : (s.rawValue < step.rawValue ? .done : .upcoming)
    }

    private var header: some View {
        VStack(spacing: 8) {
            Text(title)
                .font(.zorp(30, weight: .semibold, relativeTo: .largeTitle))
                .kerning(-0.6)
                .foregroundStyle(theme.text)
            Text(subtitle)
                .font(.zorp(14))
                .lineSpacing(4)
                .foregroundStyle(theme.muted)
                .multilineTextAlignment(.center)
                .fixedSize(horizontal: false, vertical: true)
        }
        .id(step)
    }

    private var title: String {
        switch step {
        case .workspace: return "Welcome to Zorp"
        case .model: return "Connect a model"
        case .done: return "You're set"
        }
    }

    private var subtitle: String {
        switch step {
        case .workspace:
            return "Pick a folder for Zorp to work in. It reads and edits files there, and asks before anything else."
        case .model:
            return "A hosted provider with your own key, or a model running on this Mac. The key goes to your keychain, never a file."
        case .done:
            let model = app.settings?.model ?? "your model"
            let folder = app.workspace?.path.map { ($0 as NSString).lastPathComponent } ?? "your folder"
            return "Messages go to \(model), and Zorp works inside \(folder). Change either any time in Settings."
        }
    }

    @ViewBuilder
    private var footer: some View {
        switch step {
        case .workspace:
            Button("Continue") { go(.model) }
                .buttonStyle(SettingsButtonStyle(kind: .primary, height: 46, fullWidth: true))
                .disabled(app.workspace?.configured != true)
                .keyboardShortcut(.defaultAction)
            skip
        case .model:
            HStack(spacing: 8) {
                Button("Back") { go(.workspace) }
                    .buttonStyle(SettingsButtonStyle(kind: .secondary, height: 46))
                Button {
                    Task { await connect() }
                } label: {
                    if draft.busy { ProgressView().controlSize(.small) } else { Text("Test and save") }
                }
                .buttonStyle(SettingsButtonStyle(kind: .primary, height: 46, fullWidth: true))
                .disabled(draft.busy || draft.baseURL.isEmpty || draft.model.trimmingCharacters(in: .whitespaces).isEmpty)
                .keyboardShortcut(.defaultAction)
            }
            skip
        case .done:
            Button("Start a conversation") { finish() }
                .buttonStyle(SettingsButtonStyle(kind: .primary, height: 46, fullWidth: true))
                .keyboardShortcut(.defaultAction)
        }
    }

    private var skip: some View {
        Button(action: finish) {
            Text("Skip for now").font(.zorp(13)).underline().foregroundStyle(theme.muted)
        }
        .buttonStyle(.plain)
    }

    private func go(_ next: Step) {
        withAnimation(reduceMotion ? nil : .spring(response: 0.45, dampingFraction: 0.86)) { step = next }
    }

    private func finish() {
        withAnimation(.easeInOut(duration: 0.35)) { app.showOnboarding = false }
    }

    private func loadModels() async {
        await app.loadModels(baseURL: draft.baseURL, apiKey: draft.apiKey.isEmpty ? nil : draft.apiKey)
    }

    private func connect() async {
        draft.busy = true
        defer { draft.busy = false }
        let id = draft.model.trimmingCharacters(in: .whitespaces)
        do {
            let test = try await app.client.testConnection(
                provider: draft.provider, baseURL: draft.baseURL, model: id, apiKey: draft.apiKey.isEmpty ? nil : draft.apiKey)
            guard test.ok else {
                draft.failed = true
                draft.status = test.reason ?? "The model did not answer."
                return
            }
        } catch {
            draft.failed = true
            draft.status = error.localizedDescription
            return
        }
        var update = SettingsUpdate(provider: draft.provider, baseURL: draft.baseURL, model: id)
        if !draft.apiKey.isEmpty { update.apiKey = draft.apiKey }
        if let error = await app.save(update) {
            draft.failed = true
            draft.status = error
            return
        }
        draft.failed = false
        draft.status = "The model answered."
        draft.apiKey = ""
        try? await Task.sleep(for: .milliseconds(450))
        go(.done)
    }
}

/// What the model step has typed so far, held by the guide so its footer
/// can test and save it.
private struct ModelDraft {
    var preset: EndpointPreset?
    var baseURL = ""
    var provider: ModelProvider = .openai
    var apiKey = ""
    var model = ""
    var filter = ""
    var status: String?
    var failed = false
    var busy = false
}

// MARK: steps

private struct WorkspaceStep: View {
    @Bindable var app: AppState
    let state: StepState
    @Environment(\.zorpTheme) private var theme

    private var path: String? {
        guard app.workspace?.configured == true, let path = app.workspace?.path else { return nil }
        return (path as NSString).abbreviatingWithTildeInPath
    }

    var body: some View {
        StepCard(number: 1, title: "Workspace", detail: path ?? "No folder chosen yet", monoDetail: path != nil, state: state) {
            Button(path == nil ? "Choose\u{2026}" : "Change\u{2026}") { WorkspacePicker.run(app: app) }
                .buttonStyle(StepButtonStyle())
        } content: {
            if let banner = app.banner, state == .current {
                Text(verbatim: banner).font(.zorp(12)).foregroundStyle(theme.danger)
            }
        }
    }
}

private struct ModelStep: View {
    @Bindable var app: AppState
    let state: StepState
    @Binding var draft: ModelDraft
    let load: () -> Void
    @Environment(\.zorpTheme) private var theme

    private let columns = [GridItem(.adaptive(minimum: 220), spacing: 8)]

    private var shown: [ModelDetail] {
        let q = draft.filter.trimmingCharacters(in: .whitespaces)
        return app.models.filter {
            q.isEmpty || $0.id.localizedCaseInsensitiveContains(q) || ($0.name?.localizedCaseInsensitiveContains(q) ?? false)
        }
    }

    private var detail: String {
        if state == .done, let saved = app.settings?.model, !saved.isEmpty { return saved }
        return "Local first; add a provider any time"
    }

    var body: some View {
        StepCard(number: 2, title: "Model", detail: detail, monoDetail: state == .done, state: state) {
            EmptyView()
        } content: {
            if state == .current { form }
        }
        .onAppear {
            guard let s = app.settings, !s.baseURL.isEmpty else { return }
            draft.baseURL = s.baseURL
            draft.provider = s.provider
            draft.model = s.model
            draft.preset = EndpointPreset.all.first { $0.baseURL == s.baseURL && $0.provider == s.provider }
        }
    }

    private var form: some View {
        VStack(alignment: .leading, spacing: 10) {
            LazyVGrid(columns: columns, spacing: 8) {
                ForEach(EndpointPreset.all) { p in
                    PresetChip(preset: p, selected: draft.preset == p) { choose(p) }
                }
            }
            if let preset = draft.preset {
                if preset.needsKey {
                    SecureField("API key", text: $draft.apiKey, prompt: Text(app.settings?.hasAPIKey == true ? "Saved in your keychain" : "Paste your \(preset.name) key"))
                        .settingsField()
                        .onSubmit { load() }
                }
                HStack(spacing: 8) {
                    TextField("Filter", text: $draft.filter, prompt: Text("Filter models"))
                        .settingsField()
                    Button {
                        load()
                    } label: {
                        if app.isLoadingModels { ProgressView().controlSize(.small) } else { Text("Load models") }
                    }
                    .buttonStyle(SettingsButtonStyle(kind: .secondary, height: 34))
                    .disabled(app.isLoadingModels)
                }
                if let error = app.modelsError {
                    Text(verbatim: error).font(.zorp(12)).foregroundStyle(theme.danger).lineLimit(2)
                }
                if !app.models.isEmpty {
                    List(shown.prefix(200), selection: Binding<String?>(get: { draft.model.isEmpty ? nil : draft.model }, set: { draft.model = $0 ?? draft.model })) { d in
                        HStack {
                            Text(verbatim: d.name ?? d.id).font(.zorp(13)).lineLimit(1)
                            Spacer()
                            if d.isFree {
                                Text("free").font(.zorp(11)).foregroundStyle(theme.ok)
                            }
                        }
                        .tag(d.id)
                    }
                    .frame(height: 110)
                    .scrollContentBackground(.hidden)
                    .background(theme.bg)
                    .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
                    .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(theme.border))
                }
                TextField("Model", text: $draft.model, prompt: Text("Pick above, or type a model id"))
                    .settingsField(mono: true)
            }
            if let status = draft.status {
                Label { Text(verbatim: status) } icon: {
                    Image(systemName: draft.failed ? "xmark.octagon.fill" : "checkmark.circle.fill")
                }
                .foregroundStyle(draft.failed ? theme.danger : theme.ok)
                .font(.zorp(12))
                .lineLimit(2)
            }
        }
        .animation(.spring(response: 0.45, dampingFraction: 0.85), value: draft.preset)
    }

    private func choose(_ p: EndpointPreset) {
        draft.preset = p
        draft.provider = p.provider
        draft.baseURL = p.baseURL
        draft.model = ""
        draft.status = nil
        // A local server needs no key, so its models can be listed now.
        if !p.needsKey || app.settings?.hasAPIKey == true || !draft.apiKey.isEmpty { load() }
    }
}

private struct StartStep: View {
    @Bindable var app: AppState
    let state: StepState

    var body: some View {
        StepCard(number: 3, title: "Start", detail: "Ask anything; Zorp shows the evidence it used", state: state) {
            EmptyView()
        } content: {
            if state == .current {
                Link("Questions go to Q&A", destination: URL(string: "https://github.com/aviskaar/zorp/discussions/categories/q-a")!)
                    .font(.zorp(12))
            }
            // Answering is not the same as driving the agent, so the last
            // step offers the test before the first real message.
            if state == .current, app.settings?.configured == true {
                TryoutSection(client: app.client, quietWhenUnavailable: true)
            }
        }
    }
}

// MARK: pieces

/// While the guide is up the window shows only its traffic lights, as the
/// artboard does: no title, no title bar material. The window's own
/// settings come back when the guide goes.
private struct BareTitleBar: NSViewRepresentable {
    /// Passed so each step re-applies the bare title bar, which SwiftUI
    /// otherwise brings back when it retitles the window.
    let step: OnboardingView.Step

    final class Coordinator {
        weak var window: NSWindow?
        var transparent = false
        var visibility: NSWindow.TitleVisibility = .visible
        var observers: [NSObjectProtocol] = []

        func attach(_ window: NSWindow) {
            self.window = window
            transparent = window.titlebarAppearsTransparent
            visibility = window.titleVisibility
            apply()
            // SwiftUI puts the title back when the window gains or loses key.
            for name in [NSWindow.didBecomeKeyNotification, NSWindow.didResignKeyNotification] {
                observers.append(NotificationCenter.default.addObserver(forName: name, object: window, queue: .main) { [weak self] _ in
                    DispatchQueue.main.async { self?.apply() }
                })
            }
        }

        func apply() {
            window?.titlebarAppearsTransparent = true
            window?.titleVisibility = .hidden
        }

        func restore() {
            observers.forEach(NotificationCenter.default.removeObserver)
            observers = []
            window?.titlebarAppearsTransparent = transparent
            window?.titleVisibility = visibility
        }
    }

    func makeCoordinator() -> Coordinator { Coordinator() }

    func makeNSView(context: Context) -> NSView {
        let view = NSView()
        DispatchQueue.main.async {
            guard let window = view.window, context.coordinator.window == nil else { return }
            context.coordinator.attach(window)
        }
        return view
    }

    func updateNSView(_ view: NSView, context: Context) {
        DispatchQueue.main.async { context.coordinator.apply() }
    }

    static func dismantleNSView(_ view: NSView, coordinator: Coordinator) {
        coordinator.restore()
    }
}

private enum StepState { case current, done, upcoming }

/// One numbered step. Current: a faint primary fill, a filled number.
/// Done: a filled check. Upcoming: an outlined number on the surface.
private struct StepCard<Accessory: View, Content: View>: View {
    let number: Int
    let title: String
    let detail: String
    var monoDetail = false
    let state: StepState
    @ViewBuilder let accessory: Accessory
    @ViewBuilder let content: Content
    @Environment(\.zorpTheme) private var theme

    init(number: Int, title: String, detail: String, monoDetail: Bool = false, state: StepState,
         @ViewBuilder accessory: () -> Accessory, @ViewBuilder content: () -> Content) {
        self.number = number
        self.title = title
        self.detail = detail
        self.monoDetail = monoDetail
        self.state = state
        self.accessory = accessory()
        self.content = content()
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 12) {
                badge
                VStack(alignment: .leading, spacing: 0) {
                    Text(verbatim: title).font(.zorp(13, weight: .medium)).foregroundStyle(theme.text)
                    Text(verbatim: detail)
                        .font(monoDetail ? .system(size: 12, design: .monospaced) : .zorp(12))
                        .foregroundStyle(theme.muted)
                        .lineLimit(1).truncationMode(.middle)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                if state != .upcoming { accessory }
            }
            content
        }
        .padding(14)
        .settingsCard(selected: state == .current)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Step \(number), \(title)\(state == .current ? ", current" : state == .done ? ", done" : "")")
    }

    @ViewBuilder
    private var badge: some View {
        switch state {
        case .current:
            Text("\(number)")
                .font(.zorp(12, weight: .semibold))
                .foregroundStyle(theme.onPrimary)
                .frame(width: 22, height: 22)
                .background(Circle().fill(theme.primary))
        case .done:
            Image(systemName: "checkmark")
                .font(.system(size: 10, weight: .bold))
                .foregroundStyle(theme.onPrimary)
                .frame(width: 22, height: 22)
                .background(Circle().fill(theme.primary))
        case .upcoming:
            Text("\(number)")
                .font(.zorp(12))
                .foregroundStyle(theme.muted)
                .frame(width: 22, height: 22)
                .overlay(Circle().strokeBorder(theme.border, lineWidth: 1))
        }
    }
}

/// A provider in the model step: a status dot and the name.
private struct PresetChip: View {
    let preset: EndpointPreset
    let selected: Bool
    let action: () -> Void
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        Button(action: action) {
            HStack(spacing: 8) {
                Circle().fill(selected ? theme.ok : theme.border).frame(width: 8, height: 8)
                Text(verbatim: preset.name).font(.zorp(13, weight: .medium)).foregroundStyle(theme.text).lineLimit(1)
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 12)
            .frame(height: 38)
            .settingsCard(selected: selected, radius: 12)
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}

/// The small "Change…" pill inside a step card: 30pt, surface fill.
private struct StepButtonStyle: ButtonStyle {
    @Environment(\.zorpTheme) private var theme

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.zorp(12))
            .foregroundStyle(theme.text)
            .padding(.horizontal, 14)
            .frame(height: 30)
            .background(Capsule().fill(configuration.isPressed ? theme.border : theme.surface))
            .overlay(Capsule().strokeBorder(theme.border, lineWidth: 1))
            .contentShape(Capsule())
    }
}

/// The design's app mark: a lowercase z on a primary rounded square, with
/// an 8pt ring of the primary's tint around it.
private struct ZorpMark: View {
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: 20, style: .continuous)
        Text("z")
            .font(.zorp(30, weight: .semibold))
            .foregroundStyle(theme.onPrimary)
            .frame(width: 64, height: 64)
            .background(shape.fill(theme.primary))
            .padding(8)
            .background(RoundedRectangle(cornerRadius: 28, style: .continuous).fill(theme.primary.opacity(theme.isDark ? 0.2 : 0.09)))
            .accessibilityLabel("Zorp")
    }
}
