import SwiftUI

struct ComposerView: View {
    @Bindable var app: AppState
    @Bindable var session: SessionViewModel
    @State private var text = ""
    @State private var useMemory = false
    @State private var voice = VoiceRecorder()
    @State private var showPanel = false
    @State private var showInvestigate = false
    @FocusState private var focused: Bool
    @Environment(\.zorpTheme) private var theme

    private var trimmed: String { text.trimmingCharacters(in: .whitespacesAndNewlines) }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if !session.queue.isEmpty { queueList }
            voiceStatus
            VStack(alignment: .leading, spacing: 10) {
                editor
                HStack(alignment: .center, spacing: 10) {
                    controls
                    if session.isRunning {
                        Button {
                            Task { await session.stop() }
                        } label: {
                            Image(systemName: "stop.fill")
                                .font(.system(size: 12, weight: .bold))
                                .foregroundStyle(theme.danger)
                                .frame(width: 32, height: 32)
                                .background(Circle().fill(theme.danger.opacity(0.15)))
                        }
                        .buttonStyle(.plain)
                        .keyboardShortcut(.escape, modifiers: [])
                        .help("Stop (Esc)")
                        .accessibilityLabel("Stop")
                    }
                    Button(action: submit) {
                        Image(systemName: "arrow.up")
                            .font(.system(size: 14, weight: .bold))
                            .foregroundStyle(trimmed.isEmpty ? theme.muted : theme.onPrimary)
                            .frame(width: 32, height: 32)
                            .background(Circle().fill(trimmed.isEmpty ? theme.border : theme.primary))
                    }
                    .buttonStyle(.plain)
                    .disabled(trimmed.isEmpty)
                    .help(session.isRunning ? "Queue (Return)" : "Send (Return)")
                    .accessibilityLabel(session.isRunning ? "Queue" : "Send")
                }
            }
            .padding(.horizontal, 16)
            .padding(.top, 12)
            .padding(.bottom, 10)
            .background(RoundedRectangle(cornerRadius: 22, style: .continuous).fill(theme.surface))
            .overlay(RoundedRectangle(cornerRadius: 22, style: .continuous).strokeBorder(theme.border, lineWidth: 1))
        }
        .padding(.horizontal, 20)
        .padding(.top, 8)
        .padding(.bottom, 16)
        .frame(maxWidth: 840)
        .frame(maxWidth: .infinity)
        .onAppear { focused = true }
        .sheet(isPresented: $showPanel) {
            PanelSheet(app: app, session: session, isPresented: $showPanel)
        }
        .sheet(isPresented: $showInvestigate) {
            InvestigateSheet(app: app, session: session, question: trimmed, isPresented: $showInvestigate) {
                text = ""
            }
        }
    }

    private var editor: some View {
        ZStack(alignment: .topLeading) {
            if text.isEmpty {
                Text(session.isRunning ? "Queue a follow-up…" : "Message Zorp")
                    .font(.zorp(14))
                    .foregroundStyle(theme.muted)
                    .padding(.horizontal, 5)
                    .padding(.vertical, 8)
                    .allowsHitTesting(false)
            }
            TextEditor(text: $text)
                .font(.zorp(14))
                .foregroundStyle(theme.text)
                .scrollContentBackground(.hidden)
                .frame(minHeight: 36, maxHeight: 160)
                .fixedSize(horizontal: false, vertical: true)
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
                    Text(queued).lineLimit(1).foregroundStyle(theme.muted)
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
                Text(line).font(.caption).foregroundStyle(.secondary)
                Spacer()
                Button("Cancel") { voice.cancel() }.controlSize(.small)
            }
        case .listening:
            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 8) {
                    Circle().fill(theme.danger).frame(width: 8, height: 8)
                    Text("Listening").font(.caption)
                    if let started = voice.startedAt {
                        Text(started, style: .timer).font(.caption).monospacedDigit().foregroundStyle(.secondary)
                    }
                    LevelMeter(level: voice.level)
                    Spacer()
                }
                // Verbatim: this came from a speech model, so it is never
                // read as markdown or a localization key.
                if !voice.liveText.isEmpty {
                    Text(verbatim: voice.liveText)
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
        case .transcribing:
            HStack(spacing: 8) {
                ProgressView().controlSize(.small)
                Text("Transcribing…").font(.caption).foregroundStyle(.secondary)
            }
        case .idle:
            if let error = voice.error {
                Text(error).font(.caption).foregroundStyle(theme.danger)
            }
        }
    }

    private var controls: some View {
        HStack(spacing: 10) {
            if app.voice != nil {
                Button {
                    Task { await toggleVoice() }
                } label: {
                    Image(systemName: voice.isListening ? "stop.circle.fill" : "mic")
                        .foregroundStyle(voice.isListening ? theme.danger : theme.muted)
                }
                .buttonStyle(.borderless)
                .disabled(voice.phase == .transcribing || isPreparing)
                .help(voice.isListening ? "Stop listening" : (app.voice?.available == true || app.voice?.setupAvailable == true
                    ? "Voice input, transcribed on this Mac" : (app.voice?.detail ?? "Voice input is unavailable")))
            }
            if !(app.settings?.connections.isEmpty ?? true) {
                ConnectionPicker(app: app, session: session)
            }
            Button {
                showInvestigate = true
            } label: {
                Image(systemName: "bolt.fill").foregroundStyle(app.investigate?.available == true ? Color.yellow : theme.muted)
            }
            .buttonStyle(.borderless)
            .disabled(session.isRunning || app.investigate?.available != true)
            .help(app.investigate?.available == true
                ? "Investigate: pre-registered attempts, then a write-up"
                : "Investigate is not in this build")
            Button {
                showPanel = true
            } label: {
                Image(systemName: "person.3")
            }
            .buttonStyle(.borderless)
            .disabled(session.isRunning)
            .help("Ask a review panel to read something")
            if app.recall?.memory == true {
                Toggle(isOn: $useMemory) {
                    Label("Memory", systemImage: "brain")
                }
                .toggleStyle(ZorpPillToggleStyle())
                .help("Quote earlier conversations into this message. Applies to the next message only.")
            }
            Toggle(isOn: Binding(
                get: { session.autoApprove },
                set: { on in Task { await session.setAutoApprove(on) } })
            ) {
                Text("Allow tool calls without asking")
            }
            .toggleStyle(ZorpPillToggleStyle(showsCheck: true))
            .help("Stands approvals down for this conversation only. A new chat asks again.")
            Spacer()
            if let fraction = session.contextFraction {
                ContextMeter(fraction: fraction, used: session.usedTokens, limit: session.limitTokens ?? 0)
            } else if session.usedTokens > 0 {
                Text("\(session.usedTokens) tokens")
                    .font(.zorp(11, weight: .medium)).foregroundStyle(theme.muted).monospacedDigit()
                    .padding(.horizontal, 10).padding(.vertical, 4)
                    .background(Capsule().fill(theme.bg.opacity(0.5)))
                    .overlay(Capsule().strokeBorder(theme.border, lineWidth: 1))
            }
        }
        .font(.zorp(12))
        .foregroundStyle(theme.muted)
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

    private func submit() {
        let message = trimmed
        guard !message.isEmpty else { return }
        text = ""
        let memory = useMemory
        useMemory = false
        Task { await session.send(message, memory: memory) }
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
            Label {
                Text(verbatim: label).font(.caption).lineLimit(1)
            } icon: {
                Image(systemName: "point.3.connected.trianglepath.dotted")
            }
        }
        .menuStyle(.borderlessButton)
        .fixedSize()
        .zorpPill()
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

/// A toggle drawn as a capsule chip: surface when off, primary-tinted when on.
struct ZorpPillToggleStyle: ToggleStyle {
    var showsCheck = false
    @Environment(\.zorpTheme) private var theme

    func makeBody(configuration: Configuration) -> some View {
        Button {
            configuration.isOn.toggle()
        } label: {
            HStack(spacing: 5) {
                if showsCheck {
                    Image(systemName: configuration.isOn ? "checkmark.circle.fill" : "circle")
                        .foregroundStyle(configuration.isOn ? theme.primary : theme.muted)
                }
                configuration.label
            }
            .font(.zorp(11, weight: .medium))
            .foregroundStyle(configuration.isOn ? theme.text : theme.muted)
            .padding(.horizontal, 10)
            .padding(.vertical, 4)
            .background(Capsule().fill(configuration.isOn ? theme.primary.opacity(0.18) : theme.bg.opacity(0.5)))
            .overlay(Capsule().strokeBorder(configuration.isOn ? theme.primary.opacity(0.5) : theme.border, lineWidth: 1))
            .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(configuration.isOn ? .isSelected : [])
        .accessibilityValue(configuration.isOn ? "On" : "Off")
    }
}
