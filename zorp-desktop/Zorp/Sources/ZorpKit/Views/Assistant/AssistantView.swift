import SwiftUI

/// The Assistant tab: one long thread on the left, the task list, the
/// scheduled jobs and recent pings on the right (ADR 0158).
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
            ToolbarItem(placement: .navigation) { ModeSwitcher(app: app) }
            ToolbarItemGroup(placement: .principal) {
                ModelMenu(app: app) { openSettings() }
            }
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
    private var model: AssistantModel { app.assistant }

    var body: some View {
        List {
            if let error = model.error {
                Text(error).foregroundStyle(.red).font(.caption)
            }
            if model.state?.workspace == false {
                Label("Choose a workspace so scheduled jobs can run.", systemImage: "folder.badge.questionmark")
                    .font(.caption)
            }
            Section("Tasks") {
                let tasks = model.state?.tasks ?? []
                if tasks.isEmpty {
                    Text("Ask the assistant to keep a to-do list.")
                        .foregroundStyle(.secondary).font(.callout)
                        .fixedSize(horizontal: false, vertical: true)
                }
                ForEach(tasks) { task in
                    HStack {
                        Toggle(isOn: Binding(
                            get: { task.done },
                            set: { on in Task { await model.setTask(task, done: on) } }
                        )) {
                            Text(task.text)
                                .strikethrough(task.done)
                                .foregroundStyle(task.done ? .secondary : .primary)
                        }
                        .toggleStyle(.checkbox)
                        Spacer()
                        Button {
                            Task { await model.deleteTask(task) }
                        } label: {
                            Image(systemName: "xmark")
                        }
                        .buttonStyle(.borderless)
                        .help("Remove this task")
                    }
                }
            }
            Section("Scheduled") {
                let jobs = model.state?.jobs ?? []
                if jobs.isEmpty {
                    Text("Ask for a reminder or something to run later or every morning.")
                        .foregroundStyle(.secondary).font(.callout)
                        .fixedSize(horizontal: false, vertical: true)
                }
                ForEach(jobs) { job in
                    VStack(alignment: .leading, spacing: 2) {
                        HStack {
                            Label(job.describe, systemImage: job.remind ? "bell" : "clock")
                                .font(.caption.weight(.semibold))
                            Spacer()
                            Button("Cancel") { Task { await model.cancelJob(job) } }
                                .buttonStyle(.borderless)
                                .font(.caption)
                        }
                        Text(job.prompt).font(.callout).lineLimit(3)
                            .fixedSize(horizontal: false, vertical: true)
                        Text("Next: \(Self.time(job.nextRun))")
                            .font(.caption2).foregroundStyle(.secondary)
                    }
                    .padding(.vertical, 2)
                }
            }
            Section("Recent") {
                let pings = (model.state?.pings ?? []).suffix(15).reversed()
                if pings.isEmpty {
                    Text("Reminders and finished jobs show up here and as notifications.")
                        .foregroundStyle(.secondary).font(.callout)
                        .fixedSize(horizontal: false, vertical: true)
                }
                ForEach(Array(pings)) { ping in
                    VStack(alignment: .leading, spacing: 2) {
                        Text(ping.text).font(.callout)
                            .lineLimit(4)
                            .fixedSize(horizontal: false, vertical: true)
                        Text(Self.time(ping.at)).font(.caption2).foregroundStyle(.secondary)
                    }
                }
            }
            Section {
                Text("Jobs run while Zorp is open. A job that needs approval waits for you and is declined after five minutes.")
                    .font(.caption2).foregroundStyle(.secondary)
                    .lineLimit(3)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .listStyle(.sidebar)
    }

    static func time(_ unix: Int64) -> String {
        Date(timeIntervalSince1970: TimeInterval(unix))
            .formatted(date: .abbreviated, time: .shortened)
    }
}
