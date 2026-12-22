import SwiftUI

/// The one sidebar, in every mode: New chat, search, the projects, then
/// the conversations in Chat, the Assistant's sections, or RL Studio's
/// runs and models, with the workspace at the foot.
public struct SidebarView: View {
    @Bindable var app: AppState
    @State private var search = ""
    @State private var newProjectName = ""
    @State private var naming = false
    @State private var fileAfterNaming: String?
    @State private var hits: [RecallHit] = []
    @State private var searchNote: String?
    /// Projects flipped from their default open or shut state.
    @State private var expanded: Set<String> = []
    @FocusState private var listFocused: Bool
    @Environment(\.zorpTheme) private var theme

    public init(app: AppState) {
        self.app = app
    }

    private var visible: [SessionSummary] {
        let query = search.trimmingCharacters(in: .whitespaces)
        guard !query.isEmpty else { return app.sessions }
        return app.sessions.filter { $0.title.localizedCaseInsensitiveContains(query) }
    }

    /// Conversations in no project, or in one that no longer exists.
    private var unfiled: [SessionSummary] {
        visible.filter { row in
            row.projectId == nil || !app.projects.contains { $0.id == row.projectId }
        }
    }

    /// Unfiled conversations touched since midnight. A session that has not
    /// been stored yet has no date and is today's by definition.
    private func isToday(_ session: SessionSummary) -> Bool {
        guard let updated = session.updated else { return true }
        return Calendar.current.isDateInToday(Date(timeIntervalSince1970: Double(updated) / 1000))
    }

    /// The conversation rows in the order they are drawn, for the arrow keys.
    private var order: [String] {
        var ids = hits.map(\.id)
        for project in app.projects {
            let rows = visible.filter { $0.projectId == project.id }
            if isOpen(project) {
                ids += rows.map(\.id)
            }
        }
        ids += unfiled.filter(isToday).map(\.id) + unfiled.filter { !isToday($0) }.map(\.id)
        return ids
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Button {
                app.mode = .chat
                app.newChat()
            } label: {
                HStack(spacing: 8) {
                    Image(systemName: "plus").font(.system(size: 13, weight: .semibold))
                    Text("New chat").font(.zorp(13, weight: .semibold))
                    Text("⌘N").font(.system(size: 11, design: .monospaced)).opacity(0.7).padding(.leading, 4)
                }
                .foregroundStyle(theme.onPrimary)
                .frame(maxWidth: .infinity)
                .frame(height: 38)
                .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(theme.primary))
                .contentShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
            }
            .buttonStyle(.plain)
            .help("New chat (⌘N)")

            searchField

            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    if !hits.isEmpty || searchNote != nil {
                        group("Found in conversations") {
                            if let searchNote {
                                Text(searchNote).font(.zorp(11)).foregroundStyle(theme.muted).padding(.horizontal, 10)
                            }
                            // Several hits can come from one conversation, so they are
                            // keyed by position rather than by conversation id.
                            ForEach(Array(hits.enumerated()), id: \.offset) { _, hit in
                                navRow(id: hit.id) {
                                    VStack(alignment: .leading, spacing: 2) {
                                        Text(hit.title).lineLimit(1)
                                        Text("\(hit.role == "assistant" ? "Model: " : "You: ")\(hit.snippet)")
                                            .font(.zorp(11)).foregroundStyle(theme.dim).lineLimit(2)
                                    }
                                }
                            }
                        }
                    }
                    if !app.projects.isEmpty {
                        group("Projects") {
                            ForEach(Array(app.projects.enumerated()), id: \.element.id) { index, project in
                                projectRow(project, index: index)
                            }
                        }
                    }
                    switch app.mode {
                    case .chat: conversations
                    // A search lists conversations in any mode.
                    case _ where !search.isEmpty: conversations
                    case .assistant: AssistantSidebarSections(app: app)
                    case .studio: StudioSidebarSections(app: app)
                    }
                }
            }
            .scrollIndicators(.never)
            .focusable()
            .focused($listFocused)
            .focusEffectDisabled()
            .onMoveCommand { direction in
                guard app.mode == .chat else { return }
                let ids = order
                guard !ids.isEmpty else { return }
                let at = app.selectedSessionId.flatMap { ids.firstIndex(of: $0) }
                switch direction {
                case .up: app.selectedSessionId = ids[max(0, (at ?? ids.count) - 1)]
                case .down: app.selectedSessionId = ids[min(ids.count - 1, (at ?? -1) + 1)]
                default: break
                }
            }

            workspaceCard
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 14)
        .frame(maxHeight: .infinity)
        .background(theme.chrome)
        .alert("New Project", isPresented: $naming) {
            TextField("Name", text: $newProjectName)
            Button("Create") {
                let name = newProjectName
                let session = fileAfterNaming
                newProjectName = ""
                Task {
                    if let project = await app.createProject(name: name), let session {
                        await app.file(session: session, under: project.id)
                    }
                }
            }
            Button("Cancel", role: .cancel) { newProjectName = "" }
        } message: {
            Text("A project groups conversations and limits what their memory reads.")
        }
    }

    /// Today's and earlier conversations outside any project.
    private var conversations: some View {
        let today = unfiled.filter(isToday)
        let earlier = unfiled.filter { !isToday($0) }
        return VStack(alignment: .leading, spacing: 2) {
            if !today.isEmpty || earlier.isEmpty {
                header("Today")
                ForEach(today) { row($0) }
                if app.sessions.isEmpty {
                    Text("No conversations yet").font(.zorp(11)).foregroundStyle(theme.dim).padding(.horizontal, 10)
                }
            }
            if !earlier.isEmpty {
                header("Earlier", top: today.isEmpty ? 6 : 12)
                ForEach(earlier) { row($0) }
            }
        }
    }

    private func group<Content: View>(_ title: String, @ViewBuilder content: () -> Content) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            header(title)
            content()
        }
    }

    private func header(_ title: String, top: CGFloat = 6) -> some View {
        SidebarHeader(title, top: top)
    }

    /// A row that opens the conversation `id` in Chat.
    private func navRow<Label: View>(id: String, @ViewBuilder label: () -> Label) -> some View {
        let content = label()
        return SidebarRow(selected: app.mode == .chat && app.selectedSessionId == id, action: {
            app.selectedSessionId = id
            app.mode = .chat
            listFocused = true
        }) { content }
    }

    /// A project holding the open conversation starts open, any other shut;
    /// a click flips that.
    private func isOpen(_ project: Project) -> Bool {
        let holdsSelection = visible.contains { $0.projectId == project.id && $0.id == app.selectedSessionId }
        return holdsSelection != expanded.contains(project.id)
    }

    /// A project: a lettered tile, its name and how many conversations it
    /// holds. Clicking it shows or hides them.
    private func projectRow(_ project: Project, index: Int) -> some View {
        let rows = visible.filter { $0.projectId == project.id }
        let tints = [theme.accent, theme.soft, theme.warning]
        let tint = tints[index % tints.count]
        let open = isOpen(project)
        return VStack(alignment: .leading, spacing: 2) {
            Button {
                if open { expanded.remove(project.id) } else { expanded.insert(project.id) }
            } label: {
                HStack(spacing: 10) {
                    Text(String(project.name.prefix(1)).uppercased())
                        .font(.zorp(11, weight: .semibold))
                        .foregroundStyle(tint)
                        .frame(width: 22, height: 22)
                        .background(RoundedRectangle(cornerRadius: 7, style: .continuous).fill(tint.opacity(theme.isDark ? 0.14 : 0.16)))
                    Text(project.name).lineLimit(1)
                    Spacer(minLength: 0)
                    Text("\(rows.count)").font(.zorp(11)).foregroundStyle(theme.dim)
                }
                .font(.zorp(13))
                .foregroundStyle(theme.text.opacity(0.78))
                .padding(.horizontal, 10)
                .padding(.vertical, 8)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityValue(open ? "Expanded" : "Collapsed")
            .help(open ? "Hide this project's conversations" : "Show this project's conversations")
            .contextMenu {
                Button("Delete Project", role: .destructive) {
                    Task { await app.deleteProject(project.id) }
                }
                .help("Its conversations are kept and moved out of it.")
            }
            if open {
                ForEach(rows) { row($0) }
                    .padding(.leading, 22)
                if rows.isEmpty {
                    Text("No conversations").font(.zorp(11)).foregroundStyle(theme.dim).padding(.leading, 42)
                }
            }
        }
    }

    private var searchField: some View {
        HStack(spacing: 8) {
            Image(systemName: "magnifyingglass").font(.system(size: 12)).foregroundStyle(theme.dim)
            TextField("Search conversations", text: $search)
                .textFieldStyle(.plain)
                .font(.zorp(13))
                .foregroundStyle(theme.text)
                .onSubmit { Task { await searchText() } }
            if !search.isEmpty {
                Button {
                    search = ""
                } label: {
                    Image(systemName: "xmark.circle.fill").foregroundStyle(theme.dim)
                }
                .buttonStyle(.plain)
                .help("Clear the search")
            }
        }
        .padding(.horizontal, 12)
        .frame(height: 34)
        .background(Capsule().fill(theme.surface))
        .overlay(Capsule().strokeBorder(theme.hairline, lineWidth: 1))
        .help(app.recall?.available == true ? "Filters titles as you type; Return searches what was said" : "Filters conversation titles")
        .onChange(of: search) {
            if search.isEmpty {
                hits = []
                searchNote = nil
            }
        }
    }

    private var workspaceCard: some View {
        HStack(spacing: 10) {
            Button {
                app.wantsWorkspacePicker = true
            } label: {
                HStack(spacing: 10) {
                    Image(systemName: "folder")
                        .font(.system(size: 13))
                        .foregroundStyle(theme.muted)
                        .frame(width: 30, height: 30)
                        .background(RoundedRectangle(cornerRadius: 10, style: .continuous).fill(theme.text.opacity(0.06)))
                    VStack(alignment: .leading, spacing: 1) {
                        Text("Workspace").font(.zorp(12, weight: .medium)).foregroundStyle(theme.text)
                        Text(app.workspace?.path.map { ($0 as NSString).abbreviatingWithTildeInPath } ?? "Choose a workspace…")
                            .font(.system(size: 11, design: .monospaced))
                            .foregroundStyle(theme.dim)
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }
                    Spacer(minLength: 0)
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .help("The folder Zorp works in. Click to change it.")
            Button {
                app.wantsSettings = true
            } label: {
                Image(systemName: "gearshape")
                    .font(.system(size: 14))
                    .foregroundStyle(theme.muted)
                    .frame(width: 28, height: 28)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel("Settings")
            .help("Settings (⌘,)")
        }
        .padding(10)
        .background(RoundedRectangle(cornerRadius: 14, style: .continuous).fill(theme.surface))
        .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(theme.hairline, lineWidth: 1))
    }

    /// Search what was said, not just titles, through the local index.
    private func searchText() async {
        let query = search.trimmingCharacters(in: .whitespaces)
        guard !query.isEmpty else { return }
        guard app.recall?.available == true else {
            searchNote = app.recall?.reason ?? "Searching conversation text needs a local Ollama with an embedding model."
            hits = []
            return
        }
        do {
            hits = try await app.client.recallSearch(query: query)
            searchNote = hits.isEmpty ? "Nothing matched." : nil
        } catch {
            hits = []
            searchNote = error.localizedDescription
        }
    }

    @ViewBuilder
    private func row(_ session: SessionSummary) -> some View {
        navRow(id: session.id) {
            Text(session.title.isEmpty ? "New chat" : session.title)
                .lineLimit(1)
            Spacer(minLength: 0)
            if session.status == "running", session.isStored {
                Circle().fill(theme.accent).frame(width: 7, height: 7).help("Running")
            }
        }
        .contextMenu {
            Menu("Move to Project") {
                ForEach(app.projects) { project in
                    Button(project.name) {
                        Task { await app.file(session: session.id, under: project.id) }
                    }
                    .disabled(session.projectId == project.id)
                }
                if session.projectId != nil {
                    Divider()
                    Button("Remove from Project") {
                        Task { await app.file(session: session.id, under: nil) }
                    }
                }
                Divider()
                Button("New Project…") {
                    fileAfterNaming = session.id
                    naming = true
                }
            }
            .disabled(!session.isStored)
            Divider()
            Button("Delete", role: .destructive) {
                Task { await app.deleteSession(session.id) }
            }
        }
    }
}

/// Plain muted small caps on the chrome; nothing sticks or bands.
struct SidebarHeader: View {
    let title: String
    var top: CGFloat = 6
    @Environment(\.zorpTheme) private var theme

    init(_ title: String, top: CGFloat = 6) {
        self.title = title
        self.top = top
    }

    var body: some View {
        Text(title.uppercased())
            .font(.zorp(11, weight: .semibold))
            .tracking(0.88)
            .foregroundStyle(theme.dim)
            .padding(.horizontal, 10)
            .padding(.top, top)
            .padding(.bottom, 6)
            .frame(maxWidth: .infinity, alignment: .leading)
            .accessibilityAddTraits(.isHeader)
    }
}

/// A sidebar entry in any mode: radius 10, raised with a hairline ring
/// when selected. Plain buttons rather than a `List`, so the system
/// highlight never shows.
struct SidebarRow<Label: View>: View {
    let selected: Bool
    let action: () -> Void
    @ViewBuilder var label: () -> Label
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: 10, style: .continuous)
        Button(action: action) {
            HStack(spacing: 10) { label() }
                .font(.zorp(13))
                .lineLimit(1)
                .foregroundStyle(selected ? theme.text : theme.text.opacity(0.78))
                .padding(.horizontal, 10)
                .padding(.vertical, 8)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(shape.fill(selected ? theme.raised : Color.clear))
                .overlay(shape.strokeBorder(selected ? theme.raisedRing : Color.clear, lineWidth: 1))
                .contentShape(shape)
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}

/// A row's title and what trails it: a count, a stage, a dot.
struct SidebarRowTitle<Trailing: View>: View {
    let title: String
    @ViewBuilder var trailing: () -> Trailing

    init(_ title: String, @ViewBuilder trailing: @escaping () -> Trailing = { EmptyView() }) {
        self.title = title
        self.trailing = trailing
    }

    var body: some View {
        Text(title).truncationMode(.tail)
        Spacer(minLength: 6)
        trailing()
    }
}

/// The Assistant's sections: Today is the whole page; the others show
/// their one card with everything in it.
struct AssistantSidebarSections: View {
    @Bindable var app: AppState
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            SidebarHeader("Assistant")
            ForEach(AssistantSection.allCases, id: \.self) { section in
                SidebarRow(selected: app.assistantSection == section, action: { app.assistantSection = section }) {
                    SidebarRowTitle(section.title) {
                        if let count = count(section), count > 0 {
                            Text("\(count)").font(.zorp(11))
                                .foregroundStyle(section == .today ? theme.accent : theme.dim)
                        }
                    }
                }
            }
        }
    }

    private func count(_ section: AssistantSection) -> Int? {
        let state = app.assistant.state
        switch section {
        case .today, .tasks: return state?.tasks.filter { !$0.done }.count
        case .scheduled: return state?.jobs.count
        case .recent: return nil
        }
    }
}

/// RL Studio's sections: runs are Specialize sessions, models are
/// checkpoints, and the rest of the studio sits under them.
struct StudioSidebarSections: View {
    @Bindable var app: AppState
    @AppStorage("rlstudio.specialize.session") private var sessionId = ""
    @State private var runs: [SpecSummary] = []
    @Environment(\.zorpTheme) private var theme
    private var model: DevModeModel { app.studio }

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            SidebarHeader("Runs")
            ForEach(runs) { run in
                let selected = app.studioSection == .specialize && sessionId == run.id
                SidebarRow(selected: selected, action: {
                    sessionId = run.id
                    app.studioSection = .specialize
                }) {
                    SidebarRowTitle(run.goal) {
                        if selected, model.training {
                            Circle().fill(theme.accent).frame(width: 7, height: 7)
                        } else {
                            Text(run.stage).font(.zorp(11)).foregroundStyle(run.stage == "evaluated" ? theme.ok : theme.dim)
                        }
                    }
                }
            }
            SidebarRow(selected: app.studioSection == .specialize && sessionId.isEmpty, action: {
                sessionId = ""
                app.studioSection = .specialize
            }) {
                SidebarRowTitle("New run") {
                    Image(systemName: "plus").font(.system(size: 11, weight: .semibold)).foregroundStyle(theme.dim)
                }
            }

            SidebarHeader("Models", top: 12)
            ForEach(model.checkpoints.reversed().prefix(3)) { c in
                SidebarRow(selected: false, action: { app.studioSection = .models }) {
                    SidebarRowTitle("\(c.runId) · \(c.isFineTune ? "tuned" : "pretrained")")
                }
            }
            SidebarRow(selected: app.studioSection == .models, action: { app.studioSection = .models }) {
                SidebarRowTitle(model.checkpoints.isEmpty ? "No models yet" : "All models") {
                    if !model.checkpoints.isEmpty {
                        Text("\(model.checkpoints.count)").font(.zorp(11)).foregroundStyle(theme.dim)
                    }
                }
            }

            SidebarHeader("Studio", top: 12)
            ForEach([StudioSection.start, .feedback, .finetune, .pretrain, .tokenizer, .architecture], id: \.self) { section in
                SidebarRow(selected: app.studioSection == section, action: { app.studioSection = section }) {
                    SidebarRowTitle(section.title) {
                        if section == .feedback, model.newExamples > 0 {
                            Text("\(model.newExamples)").font(.zorp(11)).foregroundStyle(theme.accent)
                        }
                    }
                }
            }
        }
        .task(id: sessionId) { runs = (try? await model.client.specList()) ?? runs }
    }
}
