import SwiftUI

/// The sidebar's Assistant sections. On the greeting page Today is the whole
/// page and the others show their one card. Beside a conversation they open
/// that section of the side pane in full.
enum AssistantSection: String, CaseIterable {
    case today, tasks, scheduled, recent

    var title: String { rawValue.capitalized }
}

/// The Assistant tab (ADR 0159). Until the one long thread has a message it
/// is a greeting, an ask bar and three cards. After that it is a chat, with
/// a summary of it, the tasks, the scheduled jobs and the recent pings in a
/// side pane.
public struct AssistantView: View {
    @Bindable var app: AppState
    private var model: AssistantModel { app.assistant }

    public init(app: AppState) {
        self.app = app
    }

    public var body: some View {
        AssistantMain(app: app, section: $app.assistantSection)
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

struct AssistantMain: View {
    @Bindable var app: AppState
    @Binding var section: AssistantSection
    @Environment(\.zorpTheme) private var theme
    /// Text "Schedule a job" puts in the ask bar.
    @State private var prefill = ""
    @State private var cancelling: AssistantJob?
    @AppStorage("assistant.showPane") private var showPane = true
    /// The pane in a popover, when the page is too narrow for it beside the chat.
    @State private var showPopover = false
    @State private var width: CGFloat = 0
    /// The summary card shows its first lines until the person asks for all.
    @State private var wholeSummary = false
    private var model: AssistantModel { app.assistant }
    private var thread: SessionViewModel { model.thread }
    private var state: AssistantState? { model.state }
    private var openTasks: Int { (state?.tasks ?? []).filter { !$0.done }.count }
    private var talking: Bool { model.isConversation }
    private var paneFits: Bool { Self.paneFits(width) }

    /// The thread's newest rows, unless the person asked for all.
    private static let recentRows = 60
    static let paneWidth: CGFloat = 280

    /// Whether the pane goes beside the chat and still leaves the composer's
    /// controls room.
    static func paneFits(_ width: CGFloat) -> Bool { width >= paneWidth + 540 }

    /// The composer keeps one place in this tree in both states, between
    /// what is above it and what is below, so the first message moves it to
    /// the bottom without losing its text, its focus or a send.
    var body: some View {
        HStack(spacing: 0) {
            VStack(alignment: .leading, spacing: 0) {
                if talking {
                    if !paneFits || !showPane {
                        paneButton
                            .padding(12)
                            .frame(maxWidth: .infinity, alignment: .trailing)
                    }
                    TranscriptView(session: thread, recent: Self.recentRows) { ordinal in
                        Task {
                            await app.branch(from: thread, at: ordinal)
                            app.mode = .chat
                        }
                    }
                    notices
                } else {
                    header
                        .padding(.top, 36)
                        .padding(.horizontal, 40)
                        .padding(.bottom, 28)
                }
                composer
                    .padding(.horizontal, talking ? 0 : 40)
                if !talking {
                    ScrollView {
                        VStack(alignment: .leading, spacing: 28) {
                            notices
                            cards
                        }
                        .padding(.top, 28)
                        .padding(.horizontal, 40)
                        .padding(.bottom, 40)
                    }
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
            if talking, paneFits, showPane {
                pane
                    .frame(width: Self.paneWidth)
                    .overlay(alignment: .leading) { Rectangle().fill(theme.hairline).frame(width: 1) }
                    .transition(.move(edge: .trailing))
            }
        }
        // A minimum of zero makes this the width on offer, not the width the
        // columns ask for.
        .frame(minWidth: 0, maxWidth: .infinity)
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
        .onChange(of: section) {
            if talking, section != .today { openPane() }
        }
        .confirmationDialog("Cancel this job?", isPresented: Binding(
            get: { cancelling != nil }, set: { if !$0 { cancelling = nil } }
        ), presenting: cancelling) { job in
            Button("Cancel Job", role: .destructive) { Task { await model.cancelJob(job) } }
            Button("Keep It", role: .cancel) {}
        } message: { job in
            Text("“\(job.prompt)” will not run again.")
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
            scheduleButton.buttonStyle(ZorpLargePillStyle())
        }
    }

    private var scheduleButton: some View {
        Button {
            showPopover = false
            prefill = "Every weekday at 9:00, "
        } label: {
            Label("Schedule a job", systemImage: "clock")
        }
        .help("Start a message asking the assistant to schedule something")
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

    /// The real composer, drawn as the design's ask bar on the greeting page
    /// and as chat's under a conversation: voice, memory, the review panel
    /// and Investigate, approvals both ways, the connection and the context
    /// meter are there in both.
    private var composer: some View {
        ComposerView(app: app, session: thread, style: talking ? .chat : .askBar,
                     placeholder: "Ask the assistant to keep a to-do list, watch a PR, or run something daily",
                     prefill: $prefill) {
            section = .today
        }
    }

    /// The thread's own approval switch: scheduled jobs run on this thread,
    /// so whether its tool calls ask first is always on screen while it is off.
    private var approvals: some View {
        Toggle(isOn: Binding(get: { thread.autoApprove },
                             set: { on in Task { await thread.setAutoApprove(on) } })) {
            Text("Auto mode: tool calls run after a safety check").foregroundStyle(theme.warning)
        }
        .toggleStyle(.checkbox)
        .help("Auto mode is on for the Assistant thread. Untick to be asked before each tool call.")
    }

    @ViewBuilder private var notices: some View {
        if model.error != nil || state?.workspace == false || thread.autoApprove {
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
            }
            .font(.zorp(12))
            .padding(.top, talking ? 8 : -14)
            .padding(.horizontal, talking ? 36 : 0)
            .padding(.bottom, talking ? 8 : 0)
            .frame(maxWidth: talking ? 784 : nil, alignment: .leading)
            .frame(maxWidth: .infinity, alignment: talking ? .center : .leading)
        }
    }

    // MARK: Side pane

    /// The summary and the three cards stacked, the picked section in full. A new section is
    /// one more card here.
    private var pane: some View {
        ScrollViewReader { proxy in
            VStack(spacing: 0) {
                HStack {
                    Text("Today").font(.zorp(14, weight: .semibold, relativeTo: .headline))
                        .foregroundStyle(theme.text)
                        .accessibilityAddTraits(.isHeader)
                    Spacer()
                    if paneFits {
                        Button {
                            withAnimation(.easeOut(duration: 0.15)) { showPane = false }
                        } label: {
                            Image(systemName: "chevron.right.2").accessibilityLabel("Hide tasks and schedule")
                        }
                        .buttonStyle(ZorpChipButtonStyle())
                        .help("Hide tasks and schedule")
                    }
                }
                .padding(.horizontal, 16)
                .padding(.vertical, 12)
                ScrollView {
                    VStack(spacing: 12) {
                        if let summary = state?.summary { summaryCard(summary) }
                        tasksCard(limit: section == .tasks ? nil : 6).id(AssistantSection.tasks)
                        scheduledCard(limit: section == .scheduled ? nil : 4).id(AssistantSection.scheduled)
                        recentCard(limit: section == .recent ? nil : 3).id(AssistantSection.recent)
                    }
                    .padding(.horizontal, 12)
                    .padding(.bottom, 16)
                }
            }
            .onAppear { proxy.scrollTo(section, anchor: .top) }
            .onChange(of: section) {
                withAnimation(.easeOut(duration: 0.15)) { proxy.scrollTo(section, anchor: .top) }
            }
        }
        .background(theme.chrome)
    }

    private var paneButton: some View {
        Button(action: openPane) {
            Label("\(openTasks)", systemImage: "checklist")
        }
        .buttonStyle(ZorpChipButtonStyle())
        .help("Show tasks and schedule")
        .accessibilityLabel("Show tasks and schedule, \(openTasks) open")
        .popover(isPresented: $showPopover, arrowEdge: .bottom) {
            pane.frame(width: Self.paneWidth + 20, height: 440)
        }
    }

    private func openPane() {
        if paneFits {
            withAnimation(.easeOut(duration: 0.15)) { showPane = true }
        } else {
            showPopover = true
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
            if let detail { Text(detail).font(.zorp(12)).foregroundStyle(theme.dim) }
        }
    }

    private func hint(_ text: String) -> some View {
        Text(text)
            .font(.zorp(13)).foregroundStyle(theme.muted)
            .fixedSize(horizontal: false, vertical: true)
            .padding(.vertical, 4)
    }

    /// What the thread has covered, written by the model. Plain text: it is a
    /// model's sentence, so nothing in it becomes a link.
    private func summaryCard(_ summary: String) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            cardHeader("Summary", nil)
            Text(verbatim: summary)
                .font(.zorp(13)).foregroundStyle(theme.text)
                .lineLimit(wholeSummary ? nil : 8)
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
            if summary.count > 240 {
                Button { wholeSummary.toggle() } label: {
                    Text(wholeSummary ? "Show less" : "Show all")
                        .font(.zorp(12)).underline().foregroundStyle(theme.accent)
                }
                .buttonStyle(.plain)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .zorpPanel()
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
                        .foregroundStyle(task.done ? theme.dim : theme.text)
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
                        set: { on in if !on { showPopover = false; cancelling = job } }
                    ))
                    .toggleStyle(ZorpSwitchStyle())
                    .help("Turn off to cancel this job")
                }
                .padding(12)
                .background(RoundedRectangle(cornerRadius: 14, style: .continuous).fill(theme.inset))
                .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(theme.hairline))
            }
            if let limit, jobs.count > limit { seeAll(.scheduled, jobs.count - limit) }
            if talking { scheduleButton.buttonStyle(ZorpPillButtonStyle()) }
            if limit == nil {
                Text("Jobs run while Zorp is open. A job that needs approval waits for you and is declined after five minutes.")
                    .font(.zorp(12)).foregroundStyle(theme.dim)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .zorpPanel()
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
                        Text(Self.time(ping.at)).font(.zorpMono(11)).foregroundStyle(theme.dim)
                    }
                    Spacer(minLength: 0)
                }
                .padding(.vertical, 10)
                .padding(.horizontal, 4)
                .overlay(alignment: .bottom) {
                    if index < shown.count - 1 { Rectangle().fill(theme.hairline).frame(height: 1) }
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
