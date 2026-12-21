import SwiftUI

/// The Assistant tab: one long thread on the left, the task list, the
/// scheduled jobs and recent pings on the right (ADR 0159).
public struct AssistantView: View {
    @Bindable var app: AppState
    @Environment(\.openSettings) private var openSettings
    private var model: AssistantModel { app.assistant }

    public init(app: AppState) {
        self.app = app
    }

    public var body: some View {
        HSplitView {
            ConversationView(app: app, session: model.thread)
                .frame(minWidth: 420)
            AssistantSidePanel(app: app)
                .frame(minWidth: 240, idealWidth: 300, maxWidth: 420)
        }
        .navigationTitle("Assistant")
        .navigationSubtitle(LocalModel.subtitle(app.settings))
        .toolbar {
            ToolbarItem(placement: .navigation) {
                ModelMenu(app: app) { openSettings() }
            }
            ToolbarItem(placement: .principal) { ModeSwitcher(app: app) }
        }
        .onAppear {
            model.isVisible = true
            AssistantModel.requestPermission()
        }
        .onDisappear { model.isVisible = false }
    }
}

/// "All local" is the default, not a lock: say plainly when the model the
/// thread runs on is not on this machine.
enum LocalModel {
    static func isLocal(_ baseURL: String) -> Bool {
        guard let host = URL(string: baseURL)?.host?.lowercased() else { return false }
        return host == "localhost" || host == "127.0.0.1" || host == "::1" || host == "[::1]"
    }

    static func subtitle(_ settings: Settings?) -> String {
        guard let settings, settings.configured else { return "No model set up" }
        return isLocal(settings.baseURL)
            ? "\(settings.model) · on this Mac"
            : "\(settings.model) · not local: messages leave this Mac"
    }
}

struct AssistantSidePanel: View {
    @Bindable var app: AppState
    @Environment(\.zorpTheme) private var theme
    private var model: AssistantModel { app.assistant }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                VStack(alignment: .leading, spacing: 4) {
                    Text(Self.greeting(Date()))
                        .font(.zorp(28, weight: .semibold, relativeTo: .largeTitle))
                        .foregroundStyle(theme.text)
                    Text(summary)
                        .font(.zorp(13, relativeTo: .callout))
                        .foregroundStyle(theme.muted)
                }
                .padding(.bottom, 4)
                if let error = model.error {
                    Text(error).foregroundStyle(theme.danger).font(.caption)
                }
                if model.state?.workspace == false {
                    Label("Choose a workspace so scheduled jobs can run.", systemImage: "folder.badge.questionmark")
                        .font(.caption).foregroundStyle(theme.muted)
                }
                card("Tasks") {
                    let tasks = model.state?.tasks ?? []
                    if tasks.isEmpty {
                        hint("Ask the assistant to keep a to-do list.")
                    }
                    ForEach(tasks) { task in
                        HStack {
                            Toggle(isOn: Binding(
                                get: { task.done },
                                set: { on in Task { await model.setTask(task, done: on) } }
                            )) {
                                Text(task.text)
                                    .strikethrough(task.done)
                                    .foregroundStyle(task.done ? theme.muted : theme.text)
                            }
                            .toggleStyle(.checkbox)
                            Spacer()
                            Button {
                                Task { await model.deleteTask(task) }
                            } label: {
                                Image(systemName: "xmark")
                            }
                            .buttonStyle(.borderless)
                            .foregroundStyle(theme.muted)
                            .help("Remove this task")
                            .accessibilityLabel("Remove this task")
                        }
                    }
                }
                card("Scheduled") {
                    let jobs = model.state?.jobs ?? []
                    if jobs.isEmpty {
                        hint("Ask for a reminder or something to run later or every morning.")
                    }
                    ForEach(jobs) { job in
                        VStack(alignment: .leading, spacing: 2) {
                            HStack {
                                Label(job.describe, systemImage: job.remind ? "bell" : "clock")
                                    .font(.caption.weight(.semibold))
                                    .foregroundStyle(theme.primary)
                                Spacer()
                                Button("Cancel") { Task { await model.cancelJob(job) } }
                                    .buttonStyle(.borderless)
                                    .font(.caption)
                            }
                            Text(job.prompt).font(.callout).foregroundStyle(theme.text).lineLimit(3)
                                .fixedSize(horizontal: false, vertical: true)
                            Text("Next: \(Self.time(job.nextRun))")
                                .font(.caption2).foregroundStyle(theme.muted)
                        }
                        .padding(.vertical, 2)
                    }
                }
                card("Recent") {
                    let pings = (model.state?.pings ?? []).suffix(15).reversed()
                    if pings.isEmpty {
                        hint("Reminders and finished jobs show up here and as notifications.")
                    }
                    ForEach(Array(pings)) { ping in
                        VStack(alignment: .leading, spacing: 2) {
                            Text(ping.text).font(.callout).foregroundStyle(theme.text)
                                .lineLimit(4)
                                .fixedSize(horizontal: false, vertical: true)
                            Text(Self.time(ping.at)).font(.caption2).foregroundStyle(theme.muted)
                        }
                    }
                }
                Text("Jobs run while Zorp is open. A job that needs approval waits for you and is declined after five minutes.")
                    .font(.caption2).foregroundStyle(theme.muted)
                    .lineLimit(3)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .padding(20)
        }
        .background(theme.chrome)
    }

    private var summary: String {
        let open = (model.state?.tasks ?? []).filter { !$0.done }.count
        let jobs = (model.state?.jobs ?? []).count
        return "\(open) open \(open == 1 ? "task" : "tasks") · \(jobs) scheduled"
    }

    private func card(_ title: String, @ViewBuilder content: () -> some View) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(title)
                .font(.zorp(14, weight: .semibold, relativeTo: .headline))
                .foregroundStyle(theme.text)
            content()
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(16)
        .zorpCard()
    }

    private func hint(_ text: String) -> some View {
        Text(text)
            .foregroundStyle(theme.muted).font(.callout)
            .fixedSize(horizontal: false, vertical: true)
    }

    static func greeting(_ date: Date) -> String {
        switch Calendar.current.component(.hour, from: date) {
        case 5..<12: return "Good morning."
        case 12..<17: return "Good afternoon."
        default: return "Good evening."
        }
    }

    static func time(_ unix: Int64) -> String {
        Date(timeIntervalSince1970: TimeInterval(unix))
            .formatted(date: .abbreviated, time: .shortened)
    }
}
