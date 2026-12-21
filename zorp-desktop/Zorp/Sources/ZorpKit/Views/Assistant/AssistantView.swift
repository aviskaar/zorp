import SwiftUI

/// The sidebar's Assistant sections. Today is the whole page; the others
/// show their one card with everything in it.
enum AssistantSection: String, CaseIterable {
    case today, tasks, scheduled, recent

    var title: String { rawValue.capitalized }
}

/// The Assistant tab (ADR 0159): a greeting, an ask bar into the one long
/// thread, the tasks, the scheduled jobs and the recent pings, with the
/// thread itself under them on Today.
public struct AssistantView: View {
    @Bindable var app: AppState
    @Environment(\.openSettings) private var openSettings
    @Environment(\.zorpTheme) private var theme
    @State private var section: AssistantSection = .today
    private var model: AssistantModel { app.assistant }

    public init(app: AppState) {
        self.app = app
    }

    public var body: some View {
        HStack(spacing: 0) {
            ModeSidebar(app: app) {
                VStack(spacing: 2) {
                    SidebarHeader("Assistant")
                    ForEach(AssistantSection.allCases, id: \.self) { s in
                        SidebarRow(s.title, selected: section == s, action: { section = s }) {
                            if let count = count(s), count > 0 {
                                Text("\(count)").font(.zorp(11))
                                    .foregroundStyle(s == .today ? theme.accent : theme.faint)
                            }
                        }
                    }
                }
            }
            AssistantMain(app: app, section: $section)
        }
        .background(theme.bg)
        .navigationTitle("Assistant")
        .navigationSubtitle(LocalModel.subtitle(app.settings))
        .toolbar {
            ToolbarItem(placement: .principal) { ModeSwitcher(app: app) }
            ToolbarItem(placement: .primaryAction) {
                ModelMenu(app: app) { openSettings() }
            }
        }
        .onAppear {
            model.isVisible = true
            AssistantModel.requestPermission()
        }
        .onDisappear { model.isVisible = false }
    }

    private func count(_ s: AssistantSection) -> Int? {
        let state = model.state
        switch s {
        case .today, .tasks: return state?.tasks.filter { !$0.done }.count
        case .scheduled: return state?.jobs.count
        case .recent: return nil
        }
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

struct AssistantMain: View {
    @Bindable var app: AppState
    @Binding var section: AssistantSection
    @Environment(\.zorpTheme) private var theme
    @State private var ask = ""
    @State private var earlier = false
    @State private var cancelling: AssistantJob?
    @FocusState private var askFocused: Bool
    private var model: AssistantModel { app.assistant }
    private var thread: SessionViewModel { model.thread }
    private var state: AssistantState? { model.state }
    private var openTasks: Int { (state?.tasks ?? []).filter { !$0.done }.count }

    /// The thread's newest rows on Today, unless the person asked for all.
    private static let recentRows = 24

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                VStack(alignment: .leading, spacing: 28) {
                    header
                    askBar
                    notices
                    cards
                    if section == .today, !thread.items.isEmpty {
                        conversation
                    }
                    Color.clear.frame(height: 1).id("bottom")
                }
                .padding(.top, 36)
                .padding(.horizontal, 40)
                .padding(.bottom, 40)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .onChange(of: thread.items.count) {
                // Follow a turn as it answers, not the thread loading.
                if section == .today, thread.isRunning {
                    withAnimation(.easeOut(duration: 0.15)) { proxy.scrollTo("bottom", anchor: .bottom) }
                }
            }
        }
        .background(theme.bg)
        .environment(\.workspaceFiles, app.knownFiles)
        .environment(\.openURL, OpenURLAction { url in
            if let path = FileLink.path(of: url) {
                app.mode = .chat
                app.openFile(path)
                return .handled
            }
            return .systemAction
        })
    }

    // MARK: Header and ask bar

    private var header: some View {
        HStack(alignment: .bottom, spacing: 20) {
            VStack(alignment: .leading, spacing: 6) {
                Text(Self.dateLine(Date()))
                    .font(.zorpMono(12))
                    .tracking(0.5)
                    .foregroundStyle(theme.accent)
                Text(Self.greeting(Date()) + " " + needs)
                    .font(.zorp(32, weight: .semibold, relativeTo: .largeTitle))
                    .tracking(-0.64)
                    .foregroundStyle(theme.text)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: 0)
            Button {
                ask = "Every weekday at 9:00, "
                askFocused = true
            } label: {
                Label("Schedule a job", systemImage: "clock")
            }
            .buttonStyle(ZorpLargePillStyle())
            .help("Start a message asking the assistant to schedule something")
        }
    }

    private var needs: String {
        switch openTasks {
        case 0: return "Nothing needs you."
        case 1: return "One thing needs you."
        default:
            let words = ["Two", "Three", "Four", "Five", "Six", "Seven", "Eight", "Nine"]
            return "\(openTasks <= 9 ? words[openTasks - 2] : "\(openTasks)") things need you."
        }
    }

    private var askBar: some View {
        HStack(spacing: 12) {
            Image(systemName: "sparkle")
                .font(.system(size: 15, weight: .medium))
                .foregroundStyle(theme.soft)
            TextField("Ask the assistant", text: $ask,
                      prompt: Text(thread.isRunning ? "Queue a follow-up…"
                                   : "Ask the assistant to keep a to-do list, watch a PR, or run something daily")
                        .foregroundStyle(theme.faint))
                .textFieldStyle(.plain)
                .font(.zorp(14))
                .foregroundStyle(theme.text)
                .focused($askFocused)
                .onSubmit(send)
            if thread.isRunning {
                Button {
                    Task { await thread.stop() }
                } label: {
                    Image(systemName: "stop.fill")
                        .font(.system(size: 13, weight: .bold))
                        .foregroundStyle(theme.danger)
                        .frame(width: 38, height: 38)
                        .background(Circle().fill(theme.danger.opacity(0.14)))
                }
                .buttonStyle(.plain)
                .keyboardShortcut(.escape, modifiers: [])
                .help("Stop (Esc)")
                .accessibilityLabel("Stop")
            }
            Button(action: send) {
                Image(systemName: "arrow.up")
                    .font(.system(size: 15, weight: .bold))
                    .foregroundStyle(theme.onPrimary)
                    .frame(width: 38, height: 38)
                    .background(Circle().fill(theme.primary))
            }
            .buttonStyle(.plain)
            .help(thread.isRunning ? "Queue (Return)" : "Send (Return)")
            .accessibilityLabel("Send")
        }
        .padding(.leading, 20)
        .padding(.trailing, 7)
        .frame(height: 52)
        .background(Capsule().fill(theme.surface))
        .overlay(Capsule().strokeBorder(theme.border, lineWidth: 1))
        .shadow(color: .black.opacity(theme.isDark ? 0.35 : 0.08), radius: 15, y: 10)
    }

    /// The thread's own approval switch: scheduled jobs run on this thread,
    /// so whether its tool calls ask first is always on screen while it is off.
    private var approvals: some View {
        Toggle(isOn: Binding(get: { thread.autoApprove },
                             set: { on in Task { await thread.setAutoApprove(on) } })) {
            Text("Tool calls run without asking").foregroundStyle(theme.warning)
        }
        .toggleStyle(.checkbox)
        .help("Stands approvals down for the Assistant thread. Untick to be asked again.")
    }

    private func send() {
        let text = ask.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return }
        ask = ""
        section = .today
        Task { await thread.send(text) }
    }

    @ViewBuilder private var notices: some View {
        if model.error != nil || state?.workspace == false || !thread.queue.isEmpty || thread.autoApprove {
            VStack(alignment: .leading, spacing: 6) {
                if let error = model.error {
                    Label(error, systemImage: "exclamationmark.circle")
                        .foregroundStyle(theme.danger)
                }
                if state?.workspace == false {
                    Label("Choose a workspace so scheduled jobs can run.", systemImage: "folder.badge.questionmark")
                        .foregroundStyle(theme.warning)
                }
                if thread.autoApprove {
                    approvals
                }
                if !thread.queue.isEmpty {
                    Label("\(thread.queue.count) queued: sent when this turn ends.", systemImage: "tray")
                        .foregroundStyle(theme.muted)
                }
            }
            .font(.zorp(12))
            .padding(.top, -14)
        }
    }

    // MARK: Cards

    @ViewBuilder private var cards: some View {
        switch section {
        case .today:
            HStack(alignment: .top, spacing: 16) {
                tasksCard(limit: 6)
                scheduledCard(limit: 4)
                recentCard(limit: 3)
            }
        case .tasks: tasksCard(limit: nil)
        case .scheduled: scheduledCard(limit: nil)
        case .recent: recentCard(limit: nil)
        }
    }

    private func cardHeader(_ title: String, _ detail: String?) -> some View {
        HStack {
            Text(title).font(.zorp(14, weight: .semibold, relativeTo: .headline)).foregroundStyle(theme.text)
                .accessibilityAddTraits(.isHeader)
            Spacer()
            if let detail { Text(detail).font(.zorp(12)).foregroundStyle(theme.faint) }
        }
    }

    private func hint(_ text: String) -> some View {
        Text(text)
            .font(.zorp(13)).foregroundStyle(theme.muted)
            .fixedSize(horizontal: false, vertical: true)
            .padding(.vertical, 4)
    }

    private func tasksCard(limit: Int?) -> some View {
        let all = state?.tasks ?? []
        let ordered = all.filter { !$0.done } + all.filter(\.done)
        let shown = limit.map { Array(ordered.prefix($0)) } ?? ordered
        let first = shown.first { !$0.done }?.id
        return VStack(alignment: .leading, spacing: 6) {
            cardHeader("Tasks", "\(openTasks) open").padding(.bottom, 6)
            if all.isEmpty { hint("Ask the assistant to keep a to-do list.") }
            ForEach(shown) { task in
                HStack(alignment: .top, spacing: 12) {
                    Toggle(task.text, isOn: Binding(
                        get: { task.done },
                        set: { on in Task { await model.setTask(task, done: on) } }
                    ))
                    .toggleStyle(ZorpCheckboxStyle())
                    .padding(.top, 2)
                    Text(task.text)
                        .font(.zorp(13))
                        .strikethrough(task.done)
                        .foregroundStyle(task.done ? theme.faint : theme.text)
                        .fixedSize(horizontal: false, vertical: true)
                    Spacer(minLength: 0)
                }
                .padding(10)
                .background(RoundedRectangle(cornerRadius: 12, style: .continuous)
                    .fill(task.id == first ? theme.inset : .clear))
                .contextMenu {
                    Button("Remove Task", role: .destructive) { Task { await model.deleteTask(task) } }
                }
            }
            if let limit, ordered.count > limit { seeAll(.tasks, ordered.count - limit) }
        }
        .zorpPanel()
    }

    private func scheduledCard(limit: Int?) -> some View {
        let jobs = state?.jobs ?? []
        let shown = limit.map { Array(jobs.prefix($0)) } ?? jobs
        return VStack(alignment: .leading, spacing: 10) {
            cardHeader("Scheduled", "\(jobs.count) active").padding(.bottom, 2)
            if jobs.isEmpty { hint("Ask for a reminder or something to run later or every morning.") }
            ForEach(shown) { job in
                let tint = job.remind ? theme.accent : theme.soft
                HStack(spacing: 12) {
                    Image(systemName: job.remind ? "bell" : "calendar")
                        .font(.system(size: 14))
                        .zorpTile(tint, size: 34, radius: 11)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(job.prompt)
                            .font(.zorp(13, weight: .medium)).foregroundStyle(theme.text)
                            .lineLimit(2)
                            .fixedSize(horizontal: false, vertical: true)
                        Text("Next: \(Self.time(job.nextRun)) · \(job.describe)")
                            .font(.zorpMono(11)).foregroundStyle(theme.muted)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    Spacer(minLength: 0)
                    Toggle("Scheduled", isOn: Binding(
                        get: { true },
                        set: { on in if !on { cancelling = job } }
                    ))
                    .toggleStyle(ZorpSwitchStyle())
                    .help("Turn off to cancel this job")
                }
                .padding(12)
                .background(RoundedRectangle(cornerRadius: 14, style: .continuous).fill(theme.inset))
                .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(theme.rule))
            }
            if let limit, jobs.count > limit { seeAll(.scheduled, jobs.count - limit) }
            if limit == nil {
                Text("Jobs run while Zorp is open. A job that needs approval waits for you and is declined after five minutes.")
                    .font(.zorp(12)).foregroundStyle(theme.faint)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .zorpPanel()
        .confirmationDialog("Cancel this job?", isPresented: Binding(
            get: { cancelling != nil }, set: { if !$0 { cancelling = nil } }
        ), presenting: cancelling) { job in
            Button("Cancel Job", role: .destructive) { Task { await model.cancelJob(job) } }
            Button("Keep It", role: .cancel) {}
        } message: { job in
            Text("“\(job.prompt)” will not run again.")
        }
    }

    private func recentCard(limit: Int?) -> some View {
        let pings = Array((state?.pings ?? []).reversed())
        let shown = limit.map { Array(pings.prefix($0)) } ?? pings
        return VStack(alignment: .leading, spacing: 2) {
            HStack {
                Text("Recent").font(.zorp(14, weight: .semibold, relativeTo: .headline)).foregroundStyle(theme.text)
                    .accessibilityAddTraits(.isHeader)
                Spacer()
                if limit != nil, !pings.isEmpty {
                    Button { section = .recent } label: {
                        Text("See all").font(.zorp(12)).underline().foregroundStyle(theme.accent)
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(.bottom, 8)
            if pings.isEmpty { hint("Reminders and finished jobs show up here and as notifications.") }
            ForEach(Array(shown.enumerated()), id: \.element.id) { index, ping in
                HStack(alignment: .top, spacing: 12) {
                    Circle().fill(ping.jobId == nil ? theme.soft : theme.ok)
                        .frame(width: 8, height: 8).padding(.top, 6)
                    VStack(alignment: .leading, spacing: 1) {
                        Text(ping.text).font(.zorp(13)).foregroundStyle(theme.text)
                            .lineLimit(limit == nil ? nil : 3)
                            .fixedSize(horizontal: false, vertical: true)
                        Text(Self.time(ping.at)).font(.zorpMono(11)).foregroundStyle(theme.faint)
                    }
                    Spacer(minLength: 0)
                }
                .padding(.vertical, 10)
                .padding(.horizontal, 4)
                .overlay(alignment: .bottom) {
                    if index < shown.count - 1 { Rectangle().fill(theme.rule).frame(height: 1) }
                }
            }
        }
        .zorpPanel()
    }

    private func seeAll(_ target: AssistantSection, _ more: Int) -> some View {
        Button { section = target } label: {
            Text("\(more) more").font(.zorp(12)).underline().foregroundStyle(theme.accent)
        }
        .buttonStyle(.plain)
        .padding(.horizontal, 10)
    }

    // MARK: Thread

    private var conversation: some View {
        let rows = TimelineItem.rows(thread.items)
        let shown = earlier ? rows : Array(rows.suffix(Self.recentRows))
        return VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text("Conversation").font(.zorp(14, weight: .semibold, relativeTo: .headline))
                    .foregroundStyle(theme.text)
                    .accessibilityAddTraits(.isHeader)
                Spacer()
                if rows.count > shown.count {
                    Button { earlier = true } label: {
                        Text("Show \(rows.count - shown.count) earlier").font(.zorp(12)).underline()
                            .foregroundStyle(theme.accent)
                    }
                    .buttonStyle(.plain)
                }
            }
            LazyVStack(alignment: .leading, spacing: 14) {
                ForEach(shown) { row in
                    switch row {
                    case .single(let item):
                        TimelineRow(item: item, session: thread) { ordinal in
                            Task {
                                await app.branch(from: thread, at: ordinal)
                                app.mode = .chat
                            }
                        }
                    case .activity(let lines):
                        ActivityGroupRow(lines: lines, session: thread)
                    }
                }
                if thread.isThinking {
                    HStack(spacing: 8) {
                        ProgressView().controlSize(.small)
                        Text("Thinking…").font(.zorp(13)).foregroundStyle(theme.muted)
                    }
                }
            }
        }
        .frame(maxWidth: 820, alignment: .leading)
    }

    // MARK: Formatting

    static func greeting(_ date: Date) -> String {
        switch Calendar.current.component(.hour, from: date) {
        case 5..<12: return "Good morning."
        case 12..<17: return "Good afternoon."
        default: return "Good evening."
        }
    }

    static func dateLine(_ date: Date) -> String {
        let f = DateFormatter()
        f.dateFormat = "EEEE · MMM d"
        return f.string(from: date).uppercased()
    }

    /// A time today as 18:00; any other day with its date.
    static func time(_ unix: Int64) -> String {
        let date = Date(timeIntervalSince1970: TimeInterval(unix))
        return Calendar.current.isDateInToday(date)
            ? date.formatted(date: .omitted, time: .shortened)
            : date.formatted(.dateTime.month(.abbreviated).day().hour().minute())
    }
}
