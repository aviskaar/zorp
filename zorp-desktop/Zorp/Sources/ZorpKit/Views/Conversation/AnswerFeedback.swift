import SwiftUI

/// Thumbs and a better answer under a finished answer, for RL Studio. A
/// person's click is the only signal recorded: an answer nobody rates writes
/// nothing, and a thumbs-down alone is never trained on (ADR 0063, 0143).
struct AnswerFeedback: View {
    let session: SessionViewModel
    let itemId: UUID
    let answer: String
    @State private var editing = false
    @State private var better = ""

    private var app: AppState? { session.host as? AppState }
    /// The row this answer was rated into, from an earlier launch too: ratings
    /// live in memory, the work log on disk, so a relaunch must not rate twice.
    private var saved: WorkLogRow? {
        guard let app else { return nil }
        let prompt = session.prompt(before: itemId) ?? ""
        return app.studio.workLog.first { $0.prompt == prompt && $0.answer == answer }
    }
    private var choice: String? {
        if let choice = session.ratings[itemId]?.choice { return choice }
        guard let saved else { return nil }
        return saved.editedAnswer != nil ? "edited" : saved.feedback
    }

    var body: some View {
        if let app, app.studio.status != nil {
            Group {
                Button { rate("up", app: app) } label: {
                    Image(systemName: choice == "up" ? "hand.thumbsup.fill" : "hand.thumbsup")
                }
                .help("Good answer. RL Studio can fine-tune on it.")
                .accessibilityLabel("Good answer")
                Button { rate("down", app: app) } label: {
                    Image(systemName: choice == "down" ? "hand.thumbsdown.fill" : "hand.thumbsdown")
                }
                .help("Bad answer")
                .accessibilityLabel("Bad answer")
                Button {
                    better = answer
                    editing = true
                } label: {
                    Label(choice == "edited" ? "Improved" : "Better answer…", systemImage: "pencil")
                }
                .help("Write the answer you wanted. RL Studio trains on it.")
            }
            .sheet(isPresented: $editing) {
                BetterAnswerSheet(text: $better) {
                    let edit = better
                    Task { await send(app: app, choice: "edited", feedback: nil, edited: edit) }
                }
            }
        }
    }

    private func rate(_ which: String, app: AppState) {
        Task { await send(app: app, choice: which, feedback: which, edited: nil) }
    }

    private func send(app: AppState, choice: String, feedback: String?, edited: String?) async {
        var rating = session.ratings[itemId] ?? AnswerRating()
        rating.choice = choice
        session.ratings[itemId] = rating
        do {
            let id: String
            if let recorded = rating.workLogId ?? saved?.id {
                id = recorded
            } else {
                id = try await app.client.devRecordWorkLog(
                    sessionId: session.sessionId, model: app.settings?.model ?? "",
                    prompt: session.prompt(before: itemId) ?? "", answer: answer)
                session.ratings[itemId]?.workLogId = id
            }
            try await app.client.devSetFeedback(id: id, feedback: feedback, editedAnswer: edited)
            await app.studio.loadWorkLog()
        } catch {
            session.ratings[itemId]?.choice = nil
            app.banner = "Could not save your feedback: \(error.localizedDescription)"
        }
    }
}

struct BetterAnswerSheet: View {
    @Binding var text: String
    let onSave: () -> Void
    @Environment(\.dismiss) private var dismiss
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("Better answer").font(.zorp(15, weight: .semibold, relativeTo: .headline))
            Text("Write the answer you wanted. The next fine-tune round learns from it.")
                .font(.callout).foregroundStyle(theme.muted)
            TextEditor(text: $text)
                .font(.zorp(14))
                .scrollContentBackground(.hidden)
                .frame(minWidth: 480, minHeight: 220)
                .padding(8)
                .background(RoundedRectangle(cornerRadius: 10, style: .continuous).fill(theme.surface))
                .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous).strokeBorder(theme.border, lineWidth: 1))
            HStack {
                Spacer()
                Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction)
                Button("Save") {
                    onSave()
                    dismiss()
                }
                .keyboardShortcut(.defaultAction)
                .disabled(text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(20)
    }
}
