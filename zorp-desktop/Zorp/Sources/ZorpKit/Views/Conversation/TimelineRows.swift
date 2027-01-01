import AppKit
import SwiftUI

/// One row of the conversation.
struct TimelineRow: View {
    let item: TimelineItem
    let session: SessionViewModel
    let onBranch: (Int) -> Void
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        switch item.kind {
        case .user(let text, let files):
            VStack(alignment: .trailing, spacing: 6) {
                UserMessageRow(text: text)
                if !files.isEmpty { SentFiles(names: files) }
            }
        case .assistant(let text, let streaming, let ordinal):
            // Read here and nowhere above, so only this row follows the deltas.
            AssistantMessageRow(text: streaming ? session.streamingText : text, streaming: streaming, ordinal: ordinal, onBranch: onBranch) {
                AnswerFeedback(session: session, itemId: item.id, answer: text)
            }
        case .tool(let name, let phrase, let summary, let state):
            ToolRow(name: name, phrase: phrase, summary: summary, state: state)
        case .verify(let command, let passed):
            HStack(spacing: 10) {
                ToolStatusDisc(state: passed ? .ok : .failed)
                Text("Verified")
                Text(verbatim: command)
                    .font(.system(size: 12, design: .monospaced))
                    .foregroundStyle(theme.text.opacity(0.85))
                    .lineLimit(1)
                Spacer(minLength: 0)
            }
            .font(.zorp(13))
            .padding(.horizontal, 14)
            .padding(.vertical, 10)
        case .notice(let text):
            NoteRow(systemImage: "info.circle", text: text, isError: false)
        case .error(let text):
            NoteRow(systemImage: "exclamationmark.triangle.fill", text: text, isError: true)
        case .stopped:
            NoteRow(systemImage: "stop.circle", text: "Stopped.", isError: false)
        case .approval(let tool, let arguments, let decision):
            ApprovalCard(tool: tool, arguments: arguments, decision: decision) { allow in
                Task { await session.answerApproval(item.id, allow: allow) }
            }
        case .checkpoint(let kind, let prompt, let decision):
            CheckpointCard(kind: kind, prompt: prompt, decision: decision) { allow in
                Task { await session.answerCheckpoint(item.id, allow: allow) }
            }
        case .compacting(let messages):
            HStack(spacing: 8) {
                ProgressView().controlSize(.small)
                Text("Summarizing \(messages) earlier messages to make room…")
                    .font(.callout).foregroundStyle(theme.muted)
            }
        case .compaction(let messages, let before, let after, let summary, let ok, let reason):
            CompactionRow(messages: messages, before: before, after: after, summary: summary, ok: ok, reason: reason)
        case .memory(let citations, let unavailable):
            MemoryRow(citations: citations, unavailable: unavailable)
        case .panel(let run):
            PanelRow(run: run)
        case .investigate(let run):
            InvestigateRow(run: run, session: session) { path in session.host?.openFile(path) }
        }
    }
}

struct UserMessageRow: View {
    let text: String
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        let shape = UnevenRoundedRectangle(topLeadingRadius: 18, bottomLeadingRadius: 18,
                                           bottomTrailingRadius: 6, topTrailingRadius: 18, style: .continuous)
        HStack {
            Spacer(minLength: 120)
            Text(text)
                .font(.zorp(14))
                .lineSpacing(3)
                .foregroundStyle(theme.text)
                .textSelection(.enabled)
                .padding(.horizontal, 16)
                .padding(.vertical, 12)
                .background(shape.fill(theme.raised))
                .overlay(shape.strokeBorder(theme.raisedRing, lineWidth: 1))
        }
    }
}

struct AssistantMessageRow<Feedback: View>: View {
    let text: String
    let streaming: Bool
    let ordinal: Int?
    let onBranch: (Int) -> Void
    @ViewBuilder var feedback: () -> Feedback
    @State private var copied = false
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            MarkdownView(text)
                .foregroundStyle(theme.text.opacity(0.92))
            if streaming {
                ProgressView().controlSize(.small)
            } else {
                HStack(spacing: 12) {
                    Button {
                        NSPasteboard.general.clearContents()
                        NSPasteboard.general.setString(text, forType: .string)
                        copied = true
                        DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) { copied = false }
                    } label: {
                        Label(copied ? "Copied" : "Copy", systemImage: copied ? "checkmark" : "doc.on.doc")
                    }
                    .help("Copy this answer")
                    if let ordinal {
                        Button {
                            onBranch(ordinal)
                        } label: {
                            Label("Branch", systemImage: "arrow.triangle.branch")
                        }
                        .help("Start a new conversation from here")
                    }
                    feedback()
                }
                .buttonStyle(.borderless)
                .font(.zorp(11))
                .foregroundStyle(theme.muted)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// One call in the turn's tool card: a status disc, what was done, the
/// command in mono and its result on the right.
struct ToolRow: View {
    let name: String
    let phrase: String?
    let summary: String?
    let state: ActivityLine.State
    @State private var expanded = false
    @Environment(\.zorpTheme) private var theme

    /// The past-tense verb a finished call reads with, or the -ing one while it runs.
    private func verb(_ tool: String) -> String {
        let running = state == .running
        switch tool {
        case _ where ActivityLine.shellTools.contains(tool): return running ? "Running" : "Ran"
        case "read_file": return running ? "Reading" : "Read"
        case "write_file": return running ? "Writing" : "Wrote"
        case "edit_file", "apply_patch": return running ? "Editing" : "Edited"
        case "list_dir", "list_files": return running ? "Listing" : "Listed"
        case "search", "grep", "search_files": return running ? "Searching" : "Searched"
        default: return tool
        }
    }

    var body: some View {
        let call = ActivityLine.split(name)
        let headline = ActivityLine.headline(name: name, phrase: phrase)
        VStack(alignment: .leading, spacing: 6) {
            Button {
                if call.command != nil { expanded.toggle() }
            } label: {
                HStack(spacing: 10) {
                    ToolStatusDisc(state: state)
                    if headline.modelWritten {
                        Text(verbatim: headline.text).italic().lineLimit(1)
                    } else {
                        Text(verbatim: verb(call.tool)).foregroundStyle(theme.text)
                        if let command = call.command {
                            Text(verbatim: command)
                                .font(.system(size: 12, design: .monospaced))
                                .foregroundStyle(theme.text.opacity(0.85))
                                .lineLimit(1)
                                .truncationMode(.middle)
                        }
                    }
                    Spacer(minLength: 8)
                    if let summary, !summary.isEmpty, state != .running {
                        Text(verbatim: summary)
                            .font(.system(size: 11, design: .monospaced))
                            .foregroundStyle(state == .failed ? theme.danger : theme.dim)
                            .lineLimit(1)
                    }
                }
                .font(.zorp(13))
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .help(headline.modelWritten ? "The model's own description. Click to see the command." : headline.text)
            if expanded, let command = call.command {
                Text(verbatim: command)
                    .font(.system(size: 11.5, design: .monospaced))
                    .foregroundStyle(theme.text.opacity(0.85))
                    .textSelection(.enabled)
                    .padding(.leading, 28)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .foregroundStyle(theme.text)
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
    }
}

/// A finished call's tick or cross in a tinted disc, or a spinner while it runs.
struct ToolStatusDisc: View {
    let state: ActivityLine.State
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        Group {
            switch state {
            case .running:
                ProgressView().controlSize(.mini)
            case .ok, .failed:
                let color = state == .ok ? theme.ok : theme.danger
                Image(systemName: state == .ok ? "checkmark" : "xmark")
                    .font(.system(size: 8, weight: .heavy))
                    .foregroundStyle(color)
                    .frame(width: 18, height: 18)
                    .background(Circle().fill(color.opacity(theme.isDark ? 0.18 : 0.15)))
            }
        }
        .frame(width: 18, height: 18)
        .accessibilityLabel(state == .running ? "Running" : state == .ok ? "Done" : "Failed")
    }
}

struct NoteRow: View {
    let systemImage: String
    let text: String
    let isError: Bool
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        Label {
            Text(text).textSelection(.enabled)
        } icon: {
            Image(systemName: systemImage)
        }
        .font(.callout)
        .foregroundStyle(isError ? theme.danger : theme.muted)
    }
}

/// A tool call waiting on a person: what it would do in a line, Deny and
/// Approve. The full arguments are a click away. Folded to its head once
/// settled, the way the browser's card behaves.
struct ApprovalCard: View {
    let tool: String
    let arguments: String
    let decision: Bool?
    let onDecision: (Bool) -> Void
    @State private var showArguments = false
    @Environment(\.zorpTheme) private var theme

    /// What the call would do, read from its arguments: a path or a command.
    static func summary(tool: String, arguments: String) -> (title: String, detail: String?) {
        let object = (try? JSONSerialization.jsonObject(with: Data(arguments.utf8))) as? [String: Any]
        if let command = object?["command"] as? String {
            return ("Run a command", command)
        }
        if let path = (object?["path"] ?? object?["file_path"]) as? String {
            let verb: String
            switch tool {
            case "write_file": verb = "Write"
            case "edit_file", "apply_patch": verb = "Edit"
            case "delete_file": verb = "Delete"
            case "read_file": verb = "Read"
            default: verb = tool
            }
            return ("\(verb) \(path)", nil)
        }
        return (tool, arguments.count > 140 ? String(arguments.prefix(140)) + "…" : arguments)
    }

    private var symbol: String {
        switch decision {
        case nil: return ActivityLine.shellTools.contains(tool) ? "terminal" : "pencil"
        case true?: return "checkmark"
        case false?: return "xmark"
        }
    }

    var body: some View {
        let summary = Self.summary(tool: tool, arguments: arguments)
        let shape = RoundedRectangle(cornerRadius: 16, style: .continuous)
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 12) {
                Image(systemName: symbol)
                    .font(.system(size: 13, weight: .medium))
                    .foregroundStyle(theme.isDark ? theme.soft : theme.primary)
                    .frame(width: 30, height: 30)
                    .background(RoundedRectangle(cornerRadius: 10, style: .continuous).fill(theme.primary.opacity(theme.isDark ? 0.2 : 0.1)))
                VStack(alignment: .leading, spacing: 1) {
                    Text(verbatim: summary.title).font(.zorp(13, weight: .medium)).foregroundStyle(theme.text).lineLimit(1)
                    Button {
                        showArguments.toggle()
                    } label: {
                        HStack(spacing: 4) {
                            if let detail = summary.detail {
                                Text(verbatim: detail).font(.system(size: 11.5, design: .monospaced)).lineLimit(2)
                            } else {
                                Text(decision == nil ? "Allow this?" : decision == true ? "Approved" : "Denied")
                            }
                            Text(showArguments ? "· Hide details" : "· Details")
                        }
                        .font(.zorp(12))
                        .foregroundStyle(theme.muted)
                    }
                    .buttonStyle(.plain)
                    .help("Show the call's full arguments")
                }
                Spacer(minLength: 8)
                if decision == nil {
                    Button("Deny") { onDecision(false) }
                        .buttonStyle(ZorpOutlineButtonStyle())
                    Button("Approve") { onDecision(true) }
                        .buttonStyle(ZorpPrimaryButtonStyle())
                        .keyboardShortcut(.return, modifiers: [.command])
                }
            }
            if showArguments {
                ScrollView {
                    Text(arguments)
                        .font(.system(size: 11.5, design: .monospaced))
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                .frame(maxHeight: 220)
                .padding(10)
                .foregroundStyle(theme.text)
                .background(RoundedRectangle(cornerRadius: 10, style: .continuous).fill(theme.bg))
                .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous).strokeBorder(theme.hairline, lineWidth: 1))
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 12)
        .background(shape.fill(decision == nil ? theme.primary.opacity(theme.isDark ? 0.09 : 0.05) : theme.surface))
        .overlay(shape.strokeBorder(decision == nil ? theme.primary.opacity(theme.isDark ? 0.3 : 0.22) : theme.hairline, lineWidth: 1))
    }
}

/// A quiet secondary action: a transparent capsule with a hairline.
struct ZorpOutlineButtonStyle: ButtonStyle {
    @Environment(\.zorpTheme) private var theme

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.zorp(13))
            .foregroundStyle(theme.text.opacity(0.85))
            .padding(.horizontal, 14)
            .frame(height: 32)
            .background(Capsule().fill(configuration.isPressed ? theme.border : Color.clear))
            .overlay(Capsule().strokeBorder(theme.raisedRing, lineWidth: 1))
            .contentShape(Capsule())
    }
}

struct CheckpointCard: View {
    let kind: String
    let prompt: String
    let decision: Bool?
    let onDecision: (Bool) -> Void
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Image(systemName: "flag.checkered").foregroundStyle(theme.primary)
                Text("Research checkpoint: \(kind)").font(.headline)
                Spacer()
                if let decision {
                    Text(decision ? "Approved" : "Rejected").foregroundStyle(theme.muted)
                }
            }
            Text(prompt).textSelection(.enabled)
            if decision == nil {
                Text("Rejecting kills the track and is written into its record.")
                    .font(.caption).foregroundStyle(theme.muted)
                HStack(spacing: 8) {
                    Spacer()
                    Button("Reject", role: .destructive) { onDecision(false) }
                        .buttonStyle(ZorpPillButtonStyle())
                    Button("Approve") { onDecision(true) }.buttonStyle(ZorpPrimaryButtonStyle())
                }
            }
        }
        .padding(14)
        .zorpCard()
        .overlay(
            RoundedRectangle(cornerRadius: 14, style: .continuous)
                .strokeBorder(theme.primary.opacity(decision == nil ? 0.55 : 0.2), lineWidth: 1)
        )
    }
}

struct CompactionRow: View {
    let messages: Int
    let before: Int64
    let after: Int64
    let summary: String?
    let ok: Bool
    let reason: String?
    @State private var expanded = false
    @Environment(\.zorpTheme) private var theme

    private var label: String {
        guard ok else { return "Could not summarize: \(reason ?? "unknown reason")" }
        let what = messages > 0 ? "\(messages) earlier messages" : "earlier messages"
        return "Summarized \(what) (\(before) → \(after) tokens)"
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Rectangle().fill(theme.border).frame(height: 1)
                Button {
                    expanded.toggle()
                } label: {
                    Text(label).font(.caption)
                }
                .buttonStyle(.plain)
                .foregroundStyle(theme.muted)
                Rectangle().fill(theme.border).frame(height: 1)
            }
            if expanded, let summary {
                VStack(alignment: .leading, spacing: 4) {
                    Text("Model-written summary. It stands in for the older messages when the model is asked; the messages themselves are kept.")
                        .font(.caption2).foregroundStyle(theme.muted)
                    Text(summary).font(.callout).textSelection(.enabled)
                }
                .padding(10)
                .zorpCard()
            }
        }
    }
}

struct MemoryRow: View {
    let citations: [MemoryCitation]
    let unavailable: String?
    @State private var expanded = false
    @Environment(\.zorpTheme) private var theme

    private var label: String {
        if let unavailable { return unavailable }
        return "Recalled \(citations.count) passage\(citations.count == 1 ? "" : "s") from earlier conversations"
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Button {
                expanded.toggle()
            } label: {
                Label(label, systemImage: "brain").font(.caption)
            }
            .buttonStyle(.plain)
            .foregroundStyle(theme.muted)
            if expanded {
                ForEach(Array(citations.enumerated()), id: \.offset) { _, citation in
                    VStack(alignment: .leading, spacing: 2) {
                        Text("\(citation.title) · \(citation.author == "assistant" ? "model output" : "you") · \(citation.when)")
                            .font(.caption2).foregroundStyle(theme.muted)
                        Text(citation.text).font(.callout).textSelection(.enabled)
                    }
                    .padding(10)
                    .zorpCard()
                }
            }
        }
    }
}

/// A run of tool lines as one card, a row per call. A long run folds to a
/// count; while the turn runs it names the call in progress.
struct ActivityGroupRow: View {
    let lines: [TimelineItem]
    let session: SessionViewModel
    @State private var expanded = false
    @Environment(\.zorpTheme) private var theme

    /// Runs up to this long are shown whole.
    static let openLimit = 4

    private var calls: Int { lines.filter(\.isCall).count }

    private var failed: Int {
        lines.filter {
            switch $0.kind {
            case .tool(_, _, _, .failed): return true
            case .verify(_, false): return true
            default: return false
            }
        }.count
    }

    /// The call still running, if any: the newest line wins.
    private var running: (name: String, phrase: String?)? {
        for line in lines.reversed() {
            if case .tool(let name, let phrase, _, .running) = line.kind { return (name, phrase) }
        }
        return nil
    }

    private var label: String {
        if let running {
            return ActivityLine.headline(name: running.name, phrase: running.phrase).text
        }
        let noun = calls == 1 ? "tool call" : "tool calls"
        return failed > 0 ? "\(calls) \(noun), \(failed) failed" : "\(calls) \(noun)"
    }

    var body: some View {
        let open = calls <= Self.openLimit || expanded
        let shape = RoundedRectangle(cornerRadius: 14, style: .continuous)
        VStack(alignment: .leading, spacing: 0) {
            if calls > Self.openLimit {
                Button {
                    withAnimation(.easeOut(duration: 0.12)) { expanded.toggle() }
                } label: {
                    HStack(spacing: 10) {
                        if running != nil {
                            ProgressView().controlSize(.mini).frame(width: 18, height: 18)
                        } else {
                            Image(systemName: "wrench.and.screwdriver")
                                .font(.system(size: 11))
                                .foregroundStyle(failed > 0 ? theme.danger : theme.muted)
                                .frame(width: 18, height: 18)
                        }
                        // A phrase can be the model's own words: verbatim, never
                        // read as markdown.
                        Text(verbatim: label).lineLimit(1)
                        Spacer()
                        Image(systemName: expanded ? "chevron.down" : "chevron.right").font(.system(size: 10)).foregroundStyle(theme.dim)
                    }
                    .font(.zorp(13))
                    .foregroundStyle(theme.text)
                    .padding(.horizontal, 14)
                    .padding(.vertical, 10)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help(expanded ? "Hide what ran" : "Show what ran")
            }
            if open {
                ForEach(Array(lines.enumerated()), id: \.element.id) { index, line in
                    if index > 0 || calls > Self.openLimit {
                        Rectangle().fill(theme.hairline).frame(height: 1)
                    }
                    switch line.kind {
                    case .tool, .verify:
                        TimelineRow(item: line, session: session) { _ in }
                    default:
                        TimelineRow(item: line, session: session) { _ in }
                            .padding(.horizontal, 14)
                            .padding(.vertical, 10)
                    }
                }
            }
        }
        .background(shape.fill(theme.surface.opacity(theme.isDark ? 0.7 : 1)))
        .clipShape(shape)
        .overlay(shape.strokeBorder(theme.hairline, lineWidth: 1))
    }
}
