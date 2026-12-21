import SwiftUI

/// The conversation on screen and the composer under it.
public struct ConversationView: View {
    @Bindable var app: AppState
    var session: SessionViewModel
    @Environment(\.zorpTheme) private var theme

    public init(app: AppState, session: SessionViewModel) {
        self.app = app
        self.session = session
    }

    public var body: some View {
        VStack(spacing: 0) {
            if let banner = app.banner {
                BannerView(text: banner) { app.banner = nil }
            }
            if app.studio.suggestsRound {
                RoundSuggestion(app: app)
            }
            if session.items.isEmpty {
                EmptyConversationView(app: app)
            } else {
                ScrollViewReader { proxy in
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 16) {
                            ForEach(TimelineItem.rows(session.items)) { row in
                                switch row {
                                case .single(let item):
                                    TimelineRow(item: item, session: session) { ordinal in
                                        Task { await app.branch(from: session, at: ordinal) }
                                    }
                                    .id(item.id)
                                case .activity(let lines):
                                    ActivityGroupRow(lines: lines, session: session)
                                        .id(row.id)
                                }
                            }
                            if session.isThinking {
                                HStack(spacing: 8) {
                                    ProgressView().controlSize(.small)
                                    Text("Thinking…").font(.zorp(13)).foregroundStyle(theme.muted)
                                }
                                .id("thinking")
                            }
                            Color.clear.frame(height: 1).id("bottom")
                        }
                        .padding(.horizontal, 24)
                        .padding(.vertical, 18)
                        .frame(maxWidth: 820)
                        .frame(maxWidth: .infinity)
                    }
                    .onChange(of: session.items) {
                        withAnimation(.easeOut(duration: 0.15)) { proxy.scrollTo("bottom", anchor: .bottom) }
                    }
                    .onAppear { proxy.scrollTo("bottom", anchor: .bottom) }
                }
            }
            ComposerView(app: app, session: session)
        }
        .foregroundStyle(theme.text)
        .background(theme.bg)
        .environment(\.workspaceFiles, app.knownFiles)
        .environment(\.openURL, OpenURLAction { url in
            if let path = FileLink.path(of: url) {
                app.openFile(path)
                return .handled
            }
            return .systemAction
        })
    }
}

struct BannerView: View {
    let text: String
    let onClose: () -> Void

    var body: some View {
        HStack(alignment: .top) {
            Image(systemName: "exclamationmark.circle.fill").foregroundStyle(.orange)
            Text(text).font(.callout).textSelection(.enabled)
            Spacer()
            Button(action: onClose) { Image(systemName: "xmark") }.buttonStyle(.borderless)
        }
        .padding(10)
        .background(Color.orange.opacity(0.1))
    }
}

struct EmptyConversationView: View {
    @Bindable var app: AppState
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        VStack(spacing: 14) {
            Spacer()
            Image(systemName: "sparkles").font(.system(size: 34)).foregroundStyle(theme.primary)
            Text("What should Zorp work on?").font(.zorp(24, weight: .semibold, relativeTo: .title2)).foregroundStyle(theme.text)
            if app.workspace?.configured != true {
                Text("Choose a workspace folder first. Zorp reads and writes files there, and nowhere else by default.")
                    .multilineTextAlignment(.center)
                    .foregroundStyle(theme.muted)
                    .frame(maxWidth: 420)
                Button("Choose Workspace…") { app.wantsWorkspacePicker = true }
                    .buttonStyle(ZorpPrimaryButtonStyle())
            } else if app.settings?.configured != true {
                Text("No model is set up yet. Pick a provider and a model to start.")
                    .foregroundStyle(theme.muted)
                Button("Set Up a Model…") { app.wantsSettings = true }
                    .buttonStyle(ZorpPrimaryButtonStyle())
            } else if let path = app.workspace?.path {
                Text("Working in \(path)").font(.zorp(13)).foregroundStyle(theme.muted)
            }
            Spacer()
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .padding()
    }
}

struct ContextMeter: View {
    let fraction: Double
    let used: Int64
    let limit: Int64
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        HStack(spacing: 6) {
            ProgressView(value: fraction)
                .frame(width: 50)
                .tint(fraction > 0.85 ? theme.danger : fraction > 0.6 ? .orange : theme.primary)
            Text("\(Int(fraction * 100))%").font(.zorp(11, weight: .medium)).monospacedDigit().foregroundStyle(theme.muted)
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 4)
        .background(Capsule().fill(theme.bg.opacity(0.5)))
        .overlay(Capsule().strokeBorder(theme.border, lineWidth: 1))
        .help("\(used) of \(limit) tokens in the context window")
    }
}

/// Enough rated answers for another fine-tune round. It only offers: a
/// person starts every round (ADR 0157).
struct RoundSuggestion: View {
    @Bindable var app: AppState
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        HStack(spacing: 10) {
            Image(systemName: "brain").foregroundStyle(theme.primary)
            Text("You've rated \(app.studio.newExamples) answers since the last round. Fine-tune a model on them in RL Studio.")
                .font(.callout)
            Spacer()
            Button("Fine-tune…") { app.openStudio(.finetune) }
                .buttonStyle(ZorpPrimaryButtonStyle())
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
        .background(theme.primary.opacity(0.08))
    }
}
