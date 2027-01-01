import SwiftUI

struct ComposerView: View {
    /// Chat's composer: the editor over a row of controls. The Assistant's
    /// ask bar: one row, a sparkle, the editor, then the same controls.
    enum Style { case chat, askBar }

    @Bindable var app: AppState
    @Bindable var session: SessionViewModel
    var style: Style = .chat
    var placeholder = "Ask Zorp"
    /// Text to drop into the editor, such as "Schedule a job"'s opening.
    var prefill: Binding<String> = .constant("")
    var onSend: () -> Void = {}
    @State private var text = ""
    @State private var useMemory = false
    @State private var voice = VoiceRecorder()
    @State private var showPanel = false
    @State private var showInvestigate = false
    @State private var showFiles = false
    /// Why a file was left out, until the next one is chosen.
    @State private var refusal: String?
    @State private var dropping = false
    @State private var paste = PasteWatcher()
    @FocusState private var focused: Bool
    @Environment(\.zorpTheme) private var theme

    private var trimmed: String { text.trimmingCharacters(in: .whitespacesAndNewlines) }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if !session.queue.isEmpty { queueList }
            if !session.attachments.isEmpty { AttachmentChips(attachments: $session.attachments) }
            if let refusal {
                Text(verbatim: refusal).font(.caption).foregroundStyle(theme.danger)
            }
            voiceStatus
            box
        }
        .padding(.horizontal, style == .chat ? 32 : 0)
        .padding(.bottom, style == .chat ? 24 : 0)
        .frame(maxWidth: style == .chat ? 784 : .infinity)
        .frame(maxWidth: .infinity)
        .overlay {
            if dropping {
                RoundedRectangle(cornerRadius: 22, style: .continuous)
                    .strokeBorder(theme.primary, style: StrokeStyle(lineWidth: 2, dash: [6]))
                    .allowsHitTesting(false)
            }
        }
        .dropDestination(for: URL.self) { urls, _ in
            attach(urls)
            return true
        } isTargeted: { dropping = $0 }
        .fileImporter(isPresented: $showFiles, allowedContentTypes: [.item], allowsMultipleSelection: true) { result in
            switch result {
            case .success(let urls): attach(urls)
            case .failure(let error): refusal = error.localizedDescription
            }
        }
        .onAppear {
            focused = true
            paste.start { board in
                guard focused else { return false }
                let files = board.fileURLs
                if !files.isEmpty {
                    attach(files)
                    return true
                }
                guard let picture = board.pictureOnly else { return false }
                refusal = session.attachments.attach(PendingAttachment(name: "Pasted image.png", data: picture))
                return true
            }
        }
        .onDisappear { paste.stop() }
        .onChange(of: prefill.wrappedValue) {
            guard !prefill.wrappedValue.isEmpty else { return }
            text = prefill.wrappedValue
            prefill.wrappedValue = ""
            focused = true
        }
        .sheet(isPresented: $showPanel) {
            PanelSheet(app: app, session: session, isPresented: $showPanel)
        }
        .sheet(isPresented: $showInvestigate) {
            InvestigateSheet(app: app, session: session, question: trimmed, isPresented: $showInvestigate) {
                text = ""
            }
        }
    }

    /// Chat puts the controls under the editor; the ask bar is the design's
    /// 52pt row, which grows with a long message. The editor has one place in
    /// both, so the Assistant can change style without losing text or focus.
    private var box: some View {
        let chat = style == .chat
        let shape = RoundedRectangle(cornerRadius: chat ? 22 : 26, style: .continuous)
        return VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .center, spacing: 10) {
                if !chat {
                    Image(systemName: "sparkle")
                        .font(.system(size: 15, weight: .medium))
                        .foregroundStyle(theme.soft)
                }
                editor
                if !chat {
                    controls
                    contextMeter
                    sendButtons
                }
            }
            if chat {
                HStack(alignment: .center, spacing: 8) {
                    controls
                    Spacer(minLength: 4)
                    // Left out where the row has no room for it, so the
                    // buttons never get pushed past the edge.
                    ViewThatFits(in: .horizontal) {
                        contextMeter
                        Color.clear.frame(width: 0, height: 0)
                    }
                    .layoutPriority(-1)
                    sendButtons
                }
            }
        }
        .padding(.leading, chat ? 18 : 20)
        .padding(.trailing, chat ? 14 : 7)
        .padding(.top, chat ? 14 : 5)
        .padding(.bottom, chat ? 10 : 5)
        .frame(minHeight: 52)
        .background(
            shape.fill(theme.surface)
                .shadow(color: .black.opacity(theme.isDark ? (chat ? 0.45 : 0.35) : (chat ? 0.10 : 0.08)),
                        radius: chat ? 20 : 15, y: chat ? 12 : 10)
        )
        .overlay(shape.strokeBorder(chat ? theme.raisedRing : theme.border, lineWidth: 1))
    }

    @ViewBuilder
    private var sendButtons: some View {
        if session.isRunning {
            Button {
                Task { await session.stop() }
            } label: {
                Image(systemName: "stop.fill")
                    .font(.system(size: 12, weight: .bold))
                    .foregroundStyle(theme.danger)
                    .frame(width: 36, height: 36)
                    .background(Circle().fill(theme.danger.opacity(0.15)))
            }
            .buttonStyle(.plain)
            .keyboardShortcut(.escape, modifiers: [])
            .help("Stop (Esc)")
            .accessibilityLabel("Stop")
        }
        Button(action: submit) {
            Image(systemName: "arrow.up")
                .font(.system(size: 15, weight: .bold))
                .foregroundStyle(theme.onPrimary)
                .frame(width: 36, height: 36)
                .background(Circle().fill(theme.primary))
                .opacity(trimmed.isEmpty ? 0.45 : 1)
        }
        .buttonStyle(.plain)
        .disabled(trimmed.isEmpty)
        .help(session.isRunning ? "Queue (Return)" : "Send (Return)")
        .accessibilityLabel(session.isRunning ? "Queue" : "Send")
    }

    private var editor: some View {
        // The ask bar is one line, so its placeholder sits on the text's line.
        ZStack(alignment: style == .chat ? .topLeading : .leading) {
            if text.isEmpty {
                Text(session.isRunning ? "Queue a follow-up…" : placeholder)
                    .font(.zorp(14))
                    .foregroundStyle(theme.muted)
                    .lineLimit(1)
                    .padding(.horizontal, 5)
                    .padding(.vertical, style == .chat ? 8 : 0)
                    .allowsHitTesting(false)
            }
            TextEditor(text: $text)
                .font(.zorp(14))
                .foregroundStyle(theme.text)
                .scrollContentBackground(.hidden)
                .frame(minHeight: style == .chat ? 42 : 22, maxHeight: 160)
                .fixedSize(horizontal: false, vertical: true)
                .overlay(FileDropOverlay(onDrop: attach, onTargeted: { dropping = $0 }))
                .focused($focused)
                .onKeyPress(.return, phases: .down) { press in
                    if press.modifiers.contains(.shift) { return .ignored }
                    submit()
                    return .handled
                }
        }
    }

    private var queueList: some View {
        VStack(alignment: .leading, spacing: 4) {
            ForEach(Array(session.queue.enumerated()), id: \.offset) { index, queued in
                HStack {
                    Image(systemName: "clock").foregroundStyle(theme.muted)
                    Text(verbatim: queued.text).lineLimit(1).foregroundStyle(theme.muted)
                    if !queued.attachments.isEmpty {
                        Label("\(queued.attachments.count)", systemImage: "paperclip")
                            .foregroundStyle(theme.muted)
                            .accessibilityLabel("\(queued.attachments.count) attached")
                    }
                    Spacer()
                    Button {
                        session.queue.remove(at: index)
                    } label: { Image(systemName: "xmark.circle") }
                        .buttonStyle(.borderless)
                        .help("Don't send this one")
                }
                .font(.caption)
            }
        }
    }

    @ViewBuilder
    private var voiceStatus: some View {
        switch voice.phase {
        case .preparing(let line):
            HStack(spacing: 8) {
                ProgressView().controlSize(.small)
                Text(line).font(.caption).foregroundStyle(theme.muted)
                Spacer()
                Button("Cancel") { voice.cancel() }.controlSize(.small)
            }
        case .listening:
            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 8) {
                    Circle().fill(theme.danger).frame(width: 8, height: 8)
                    Text("Listening").font(.caption)
                    if let started = voice.startedAt {
                        Text(started, style: .timer).font(.caption).monospacedDigit().foregroundStyle(theme.muted)
                    }
                    LevelMeter(level: voice.level)
                    Spacer()
                }
                // Verbatim: this came from a speech model, so it is never
                // read as markdown or a localization key.
                if !voice.liveText.isEmpty {
                    Text(verbatim: voice.liveText)
                        .font(.callout)
                        .foregroundStyle(theme.muted)
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
        case .transcribing:
            HStack(spacing: 8) {
                ProgressView().controlSize(.small)
                Text("Transcribing…").font(.caption).foregroundStyle(theme.muted)
            }
        case .idle:
            if let error = voice.error {
                Text(error).font(.caption).foregroundStyle(theme.danger)
            }
        }
    }

    private var controls: some View {
        HStack(spacing: 8) {
            Button { showFiles = true } label: {
                Image(systemName: "plus")
                    .font(.system(size: 13))
                    .foregroundStyle(theme.text.opacity(0.85))
                    .frame(width: 32, height: 32)
                    .background(Circle().fill(theme.surface))
                    .overlay(Circle().strokeBorder(theme.border, lineWidth: 1))
                    .contentShape(Circle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel("Attach files")
            .help("Attach files. You can also drop them here, or paste an image.")
            if app.recall?.memory == true {
                Button { useMemory.toggle() } label: {
                    Image(systemName: "brain")
                        .font(.system(size: 13))
                        .foregroundStyle(useMemory ? theme.primary : theme.text.opacity(0.85))
                        .frame(width: 32, height: 32)
                        .background(Circle().fill(useMemory ? theme.primary.opacity(0.18) : theme.surface))
                        .overlay(Circle().strokeBorder(useMemory ? theme.primary.opacity(0.5) : theme.border, lineWidth: 1))
                        .contentShape(Circle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Quote earlier conversations")
                .accessibilityAddTraits(useMemory ? .isSelected : [])
                .help(useMemory
                    ? "Memory is on: earlier conversations are quoted into the next message"
                    : "Quote earlier conversations into the next message")
            }
            if app.voice != nil {
                Button {
                    Task { await toggleVoice() }
                } label: {
                    Image(systemName: voice.isListening ? "stop.circle.fill" : "mic")
                        .foregroundStyle(voice.isListening ? theme.danger : theme.text.opacity(0.85))
                }
                .buttonStyle(ZorpChipButtonStyle())
                .disabled(voice.phase == .transcribing || isPreparing)
                .accessibilityLabel(voice.isListening ? "Stop listening" : "Voice input")
                .help(voice.isListening ? "Stop listening" : (app.voice?.available == true || app.voice?.setupAvailable == true
                    ? "Voice input, transcribed on this Mac" : (app.voice?.detail ?? "Voice input is unavailable")))
            }
            AgentMenu(app: app, session: session) {
                showInvestigate = true
            } onPanel: {
                showPanel = true
            }
            Menu {
                Button {
                    Task { await session.setAutoApprove(false) }
                } label: {
                    if session.autoApprove { Text("Ask before edits") } else { Label("Ask before edits", systemImage: "checkmark") }
                }
                Button {
                    Task { await session.setAutoApprove(true) }
                } label: {
                    if session.autoApprove {
                        Label("Auto mode: run tool calls after a safety check", systemImage: "checkmark")
                    } else {
                        Text("Auto mode: run tool calls after a safety check")
                    }
                }
            } label: {
                HStack(spacing: 6) {
                    Text(session.autoApprove ? "Auto mode" : "Ask before edits")
                    Image(systemName: "chevron.down").font(.system(size: 8, weight: .semibold))
                }
                .zorpPill()
                .foregroundStyle(session.autoApprove ? theme.warning : theme.text.opacity(0.85))
                .contentShape(Capsule())
            }
            .menuStyle(.button)
            .buttonStyle(.plain)
            .menuIndicator(.hidden)
            .fixedSize()
            .help("Whether tool calls wait for your approval. Applies to this conversation only; a new chat asks again.")
            if !(app.settings?.connections.isEmpty ?? true) {
                ConnectionPicker(app: app, session: session)
            }
        }
        .font(.zorp(12))
        .foregroundStyle(theme.muted)
    }

    @ViewBuilder
    private var contextMeter: some View {
        if let fraction = session.contextFraction {
            ContextMeter(fraction: fraction, used: session.usedTokens, limit: session.limitTokens ?? 0)
        } else if session.usedTokens > 0 {
            Text("\(session.usedTokens) tokens")
                .font(.zorpMono(11)).foregroundStyle(theme.dim)
        }
    }

    private var isPreparing: Bool {
        if case .preparing = voice.phase { return true }
        return false
    }

    private func toggleVoice() async {
        if voice.isListening {
            if let transcript = await voice.stop(client: app.client), !transcript.isEmpty {
                text = text.isEmpty ? transcript : text + " " + transcript
                focused = true
            }
        } else {
            await voice.start(client: app.client)
        }
    }

    private func attach(_ urls: [URL]) {
        refusal = session.attachments.attach(contentsOf: urls.filter(\.isFileURL))
        focused = true
    }

    private func submit() {
        let message = trimmed
        guard !message.isEmpty else { return }
        text = ""
        let memory = useMemory
        useMemory = false
        let files = session.attachments
        session.attachments = []
        refusal = nil
        onSend()
        Task { await session.send(message, memory: memory, attachments: files) }
    }
}

struct LevelMeter: View {
    let level: Float
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        HStack(spacing: 2) {
            ForEach(0..<10, id: \.self) { index in
                RoundedRectangle(cornerRadius: 1)
                    .fill(Float(index) / 10 < level ? theme.primary : theme.muted.opacity(0.25))
                    .frame(width: 3, height: CGFloat(5 + index))
            }
        }
        .frame(height: 16)
    }
}

/// Where this conversation's next message runs: the main model or one of
/// the saved connections, and a model there. Switching takes effect on the
/// next message; the transcript goes with it.
struct ConnectionPicker: View {
    @Bindable var app: AppState
    @Bindable var session: SessionViewModel
    /// Models each connection listed, by id, fetched with its own key.
    @State private var listed: [String: [String]] = [:]

    private var connections: [ModelConnection] { app.settings?.connections ?? [] }

    private var current: ModelConnection? {
        connections.first { $0.id == session.connection }
    }

    private var label: String {
        guard let c = current else { return app.settings?.model ?? "Main model" }
        let model = session.connectionModel ?? c.model ?? "pick a model"
        return "\(c.name) · \(model)"
    }

    var body: some View {
        Menu {
            Button {
                app.setConnection(nil, model: nil)
            } label: {
                Text(verbatim: "Main model · \(app.settings?.model ?? "")")
            }
            Divider()
            ForEach(connections) { c in
                Menu {
                    if let own = c.model, !own.isEmpty {
                        Button { app.setConnection(c.id, model: nil) } label: {
                            Text(verbatim: "\(own) (saved)")
                        }
                    }
                    let models = listed[c.id] ?? []
                    if models.isEmpty {
                        Text("No models listed")
                    }
                    ForEach(models.filter { $0 != c.model }, id: \.self) { m in
                        Button { app.setConnection(c.id, model: m) } label: { Text(verbatim: m) }
                    }
                } label: {
                    Text(verbatim: c.name)
                }
            }
        } label: {
            HStack(spacing: 6) {
                Text(verbatim: label).lineLimit(1).truncationMode(.middle)
                Image(systemName: "chevron.down").font(.system(size: 8, weight: .semibold))
            }
            .zorpPill()
            .contentShape(Capsule())
        }
        .menuStyle(.button)
        .buttonStyle(.plain)
        .menuIndicator(.hidden)
        // The one control that gives way: a long model name truncates
        // before it pushes the row past the window's edge.
        .fixedSize(horizontal: false, vertical: true)
        .layoutPriority(-1)
        .disabled(session.isRunning)
        .help("Where this conversation runs. Takes effect on the next message.")
        .task(id: connections.map(\.id)) {
            for c in connections where listed[c.id] == nil {
                if let list = try? await app.client.listModels(connection: c.id) {
                    listed[c.id] = list.entries.filter(\.answersWithText).map(\.id)
                }
            }
        }
    }
}
