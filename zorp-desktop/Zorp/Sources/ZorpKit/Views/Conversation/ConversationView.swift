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
                TranscriptView(session: session) { ordinal in
                    Task { await app.branch(from: session, at: ordinal) }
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

/// A conversation's rows, newest at the bottom, kept in view as they
/// arrive. Chat and the Assistant both draw their thread with it.
struct TranscriptView: View {
    var session: SessionViewModel
    /// Draw only this many of the newest rows until the person asks for
    /// the rest. Nil draws them all.
    var recent: Int?
    let onBranch: (Int) -> Void
    @State private var showsEarlier = false
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                let all = TimelineItem.rows(session.items)
                let rows = showsEarlier ? all : Array(all.suffix(recent ?? all.count))
                LazyVStack(alignment: .leading, spacing: 0) {
                    if rows.count < all.count {
                        Button {
                            let first = rows.first?.id
                            showsEarlier = true
                            // Keep the reader's place: the earlier rows go in above it.
                            DispatchQueue.main.async { proxy.scrollTo(first, anchor: .top) }
                        } label: {
                            Text("Show \(all.count - rows.count) earlier").font(.zorp(12)).underline()
                                .foregroundStyle(theme.accent)
                        }
                        .buttonStyle(.plain)
                        .frame(maxWidth: .infinity)
                        .padding(.bottom, 16)
                    }
                    ForEach(Array(rows.enumerated()), id: \.element.id) { index, row in
                        let user = Self.isUser(row)
                        // A turn opens at a person's message or at the model's
                        // first row after one; it carries the avatar.
                        let opensTurn = index == 0 || user || Self.isUser(rows[index - 1])
                        Group {
                            if user {
                                rowView(row)
                            } else {
                                HStack(alignment: .top, spacing: 12) {
                                    if opensTurn {
                                        ZorpAvatar()
                                    } else {
                                        Color.clear.frame(width: 28, height: 1)
                                    }
                                    rowView(row)
                                }
                            }
                        }
                        .padding(.top, index == 0 ? 0 : opensTurn ? 22 : 10)
                    }
                    if session.isThinking {
                        HStack(spacing: 8) {
                            ProgressView().controlSize(.small)
                            Text("Thinking…").font(.zorp(13)).foregroundStyle(theme.muted)
                        }
                        .padding(.leading, 40)
                        .padding(.top, 10)
                        .id("thinking")
                    }
                    Color.clear.frame(height: 1).id("bottom")
                }
                .padding(.horizontal, 32)
                .padding(.top, 32)
                .padding(.bottom, 16)
                .frame(maxWidth: 784)
                .frame(maxWidth: .infinity)
            }
            .onChange(of: session.items) { follow(proxy) }
            .background(StreamFollower(session: session) { follow(proxy) })
            .onAppear { proxy.scrollTo("bottom", anchor: .bottom) }
        }
    }

    private func follow(_ proxy: ScrollViewProxy) {
        withAnimation(.easeOut(duration: 0.15)) { proxy.scrollTo("bottom", anchor: .bottom) }
    }

    private static func isUser(_ row: TimelineRowModel) -> Bool {
        if case .single(let item) = row, case .user = item.kind { return true }
        return false
    }

    @ViewBuilder
    private func rowView(_ row: TimelineRowModel) -> some View {
        switch row {
        case .single(let item):
            TimelineRow(item: item, session: session, onBranch: onBranch)
                .id(item.id)
        case .activity(let lines):
            ActivityGroupRow(lines: lines, session: session)
                .id(row.id)
        }
    }
}

/// Calls `onGrow` as the streaming answer grows. A view of its own, so that
/// watching the text does not redraw the transcript it sits behind.
private struct StreamFollower: View {
    let session: SessionViewModel
    let onGrow: () -> Void

    var body: some View {
        Color.clear.onChange(of: session.streamingText.utf8.count) { onGrow() }
    }
}

/// The model's mark at the head of its turn: a lowercase z on the primary colour.
struct ZorpAvatar: View {
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        Text("z")
            .font(.zorp(13, weight: .semibold))
            .foregroundStyle(theme.onPrimary)
            .frame(width: 28, height: 28)
            .background(RoundedRectangle(cornerRadius: 9, style: .continuous).fill(theme.primary))
            .accessibilityHidden(true)
    }
}

struct BannerView: View {
    let text: String
    let onClose: () -> Void
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        HStack(alignment: .top) {
            Image(systemName: "exclamationmark.circle.fill").foregroundStyle(theme.warning)
            Text(text).font(.callout).textSelection(.enabled)
            Spacer()
            Button(action: onClose) { Image(systemName: "xmark") }.buttonStyle(.borderless)
        }
        .padding(10)
        .background(theme.warning.opacity(0.1))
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
        Text("\(Int(fraction * 100))% context")
            .font(.system(size: 11, design: .monospaced))
            .foregroundStyle(fraction > 0.85 ? theme.danger : fraction > 0.6 ? theme.warning : theme.dim)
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
