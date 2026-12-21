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
        case .user(let text):
            UserMessageRow(text: text)
        case .assistant(let text, let streaming, let ordinal):
            AssistantMessageRow(text: text, streaming: streaming, ordinal: ordinal, onBranch: onBranch) {
                AnswerFeedback(session: session, itemId: item.id, answer: text)
            }
        case .tool(let name, let phrase, let summary, let state):
            ToolRow(name: name, phrase: phrase, summary: summary, state: state)
        case .verify(let command, let passed):
            Label {
                Text("Verify: \(command)").font(.system(.callout, design: .monospaced))
            } icon: {
                Image(systemName: passed ? "checkmark.seal.fill" : "xmark.seal.fill")
                    .foregroundStyle(passed ? theme.ok : theme.danger)
            }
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
        HStack {
            Spacer(minLength: 60)
            Text(text)
                .font(.zorp(14))
                .foregroundStyle(theme.text)
                .textSelection(.enabled)
                .padding(.horizontal, 16)
                .padding(.vertical, 10)
                .background(RoundedRectangle(cornerRadius: 18, style: .continuous).fill(theme.surface))
                .overlay(RoundedRectangle(cornerRadius: 18, style: .continuous).strokeBorder(theme.border, lineWidth: 1))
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
                .foregroundStyle(theme.text)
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

struct ToolRow: View {
    let name: String
    let phrase: String?
    let summary: String?
    let state: ActivityLine.State
    @State private var expanded = false
    @Environment(\.zorpTheme) private var theme

    private var color: Color {
        switch state {
        case .running: return .orange
        case .ok: return theme.ok
        case .failed: return theme.danger
        }
    }

    var body: some View {
        let call = ActivityLine.split(name)
        let headline = ActivityLine.headline(name: name, phrase: phrase)
        VStack(alignment: .leading, spacing: 4) {
            Button {
                if call.command != nil { expanded.toggle() }
            } label: {
                HStack(spacing: 8) {
                    if state == .running {
                        ProgressView().controlSize(.mini)
                    } else {
                        Circle().fill(color).frame(width: 7, height: 7)
                    }
                    Text(headline.text)
                        .font(call.command == nil ? .system(.callout, design: .monospaced) : .callout)
                        .italic(headline.modelWritten)
                        .lineLimit(1)
                    if call.command != nil {
                        Image(systemName: expanded ? "chevron.down" : "chevron.right")
                            .font(.caption2)
                    }
                    Spacer()
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 6)
                .background(RoundedRectangle(cornerRadius: 10, style: .continuous).fill(theme.surface.opacity(0.6)))
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .help(headline.modelWritten ? "The model's own description. Click to see the command." : (summary ?? "Running"))
            if expanded, let command = call.command {
                VStack(alignment: .leading, spacing: 4) {
                    Text(command)
                        .font(.system(.caption, design: .monospaced))
                        .textSelection(.enabled)
                    if let summary, !summary.isEmpty {
                        Text(summary).font(.caption)
                    }
                }
                .padding(10)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(RoundedRectangle(cornerRadius: 10, style: .continuous).fill(theme.surface))
                .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous).strokeBorder(theme.border, lineWidth: 1))
            }
        }
        .foregroundStyle(theme.muted)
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

/// A tool call waiting on a person. Open while it waits and folded to its
/// head once settled, the way the browser's card behaves.
struct ApprovalCard: View {
    let tool: String
    let arguments: String
    let decision: Bool?
    let onDecision: (Bool) -> Void
    @Environment(\.zorpTheme) private var theme

    private var heading: String {
        switch decision {
        case nil: return "Allow this?"
        case true?: return "Allowed"
        case false?: return "Denied"
        }
    }

    private var symbol: String {
        switch decision {
        case nil: return "hand.raised.fill"
        case true?: return "checkmark.circle.fill"
        case false?: return "xmark.circle.fill"
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Image(systemName: symbol).foregroundStyle(decision == nil ? theme.primary : theme.muted)
                Text(heading).font(.zorp(14, weight: .semibold, relativeTo: .headline)).foregroundStyle(theme.text)
                Text(tool).font(.system(.callout, design: .monospaced)).foregroundStyle(theme.muted)
                Spacer()
            }
            if decision == nil {
                ScrollView {
                    Text(arguments)
                        .font(.system(.caption, design: .monospaced))
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                .frame(maxHeight: 220)
                .padding(10)
                .foregroundStyle(theme.text)
                .background(RoundedRectangle(cornerRadius: 10, style: .continuous).fill(theme.bg))
                .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous).strokeBorder(theme.border, lineWidth: 1))
                HStack(spacing: 8) {
                    Spacer()
                    Button("Deny") { onDecision(false) }
                        .buttonStyle(ZorpPillButtonStyle())
                    Button("Allow") { onDecision(true) }
                        .buttonStyle(ZorpPrimaryButtonStyle())
                        .keyboardShortcut(.return, modifiers: [.command])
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

/// A run of tool lines folded to one row. Shut by default: while the turn
/// runs it names the call in progress, and once the run is over it is a
/// count. Opening it shows every line as it was drawn.
struct ActivityGroupRow: View {
    let lines: [TimelineItem]
    let session: SessionViewModel
    @State private var expanded = false
    @Environment(\.zorpTheme) private var theme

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
        VStack(alignment: .leading, spacing: 10) {
            Button {
                withAnimation(.easeOut(duration: 0.12)) { expanded.toggle() }
            } label: {
                HStack(spacing: 8) {
                    if running != nil {
                        ProgressView().controlSize(.mini)
                    } else {
                        Image(systemName: "wrench.and.screwdriver")
                            .foregroundStyle(failed > 0 ? theme.danger : theme.muted)
                    }
                    // A phrase can be the model's own words: verbatim, never
                    // read as markdown.
                    Text(verbatim: label).font(.callout).lineLimit(1)
                    Image(systemName: expanded ? "chevron.down" : "chevron.right").font(.caption2)
                    Spacer()
                }
                .foregroundStyle(theme.muted)
                .padding(.horizontal, 10)
                .padding(.vertical, 6)
                .background(RoundedRectangle(cornerRadius: 10, style: .continuous).fill(theme.surface.opacity(0.6)))
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .help(expanded ? "Hide what ran" : "Show what ran")
            if expanded {
                VStack(alignment: .leading, spacing: 10) {
                    ForEach(lines) { line in
                        TimelineRow(item: line, session: session) { _ in }
                    }
                }
                .padding(.leading, 14)
                .overlay(alignment: .leading) {
                    Rectangle().fill(theme.border).frame(width: 1)
                }
            }
        }
    }
}
