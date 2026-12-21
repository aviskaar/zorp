import SwiftUI

/// Conversations, grouped by project, with the workspace at the foot.
public struct SidebarView: View {
    @Bindable var app: AppState
    @State private var search = ""
    @State private var newProjectName = ""
    @State private var naming = false
    @State private var fileAfterNaming: String?
    @State private var hits: [RecallHit] = []
    @State private var searchNote: String?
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

    public var body: some View {
        VStack(spacing: 10) {
            Button {
                app.newChat()
            } label: {
                Label("New chat", systemImage: "square.and.pencil")
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 3)
            }
            .buttonStyle(ZorpPrimaryButtonStyle())
            .help("New chat (⌘N)")
            .padding(.horizontal, 12)
            .padding(.top, 8)

            searchField
                .padding(.horizontal, 12)

            List(selection: $app.selectedSessionId) {
                if !hits.isEmpty || searchNote != nil {
                    Section {
                        if let searchNote {
                            Text(searchNote).font(.zorp(11)).foregroundStyle(theme.muted)
                        }
                        // Several hits can come from one conversation, so they are
                        // keyed by position rather than by conversation id.
                        ForEach(Array(hits.enumerated()), id: \.offset) { _, hit in
                            VStack(alignment: .leading, spacing: 2) {
                                Text(hit.title).font(.zorp(13)).foregroundStyle(theme.text).lineLimit(1)
                                Text("\(hit.role == "assistant" ? "Model: " : "You: ")\(hit.snippet)")
                                    .font(.zorp(11)).foregroundStyle(theme.muted).lineLimit(2)
                            }
                            .tag(hit.id)
                            .listRowBackground(selection(hit.id))
                        }
                    } header: {
                        header("Found in conversations")
                    }
                }
                if !app.projects.isEmpty {
                    Section {
                        ForEach(app.projects) { project in
                            let rows = visible.filter { $0.projectId == project.id }
                            HStack(spacing: 6) {
                                Image(systemName: "folder")
                                Text(project.name).lineLimit(1)
                                Spacer()
                            }
                            .font(.zorp(12, weight: .medium))
                            .foregroundStyle(theme.muted)
                            .selectionDisabled()
                            .contextMenu {
                                Button("Delete Project", role: .destructive) {
                                    Task { await app.deleteProject(project.id) }
                                }
                                .help("Its conversations are kept and moved out of it.")
                            }
                            ForEach(rows) { row($0) }
                            if rows.isEmpty {
                                Text("No conversations").font(.zorp(11)).foregroundStyle(theme.muted.opacity(0.7))
                                    .selectionDisabled()
                            }
                        }
                    } header: {
                        header("Projects")
                    }
                }
                let today = unfiled.filter(isToday)
                let earlier = unfiled.filter { !isToday($0) }
                if !today.isEmpty || earlier.isEmpty {
                    Section {
                        ForEach(today) { row($0) }
                        if app.sessions.isEmpty {
                            Text("No conversations yet").font(.zorp(11)).foregroundStyle(theme.muted.opacity(0.7))
                        }
                    } header: {
                        header("Today")
                    }
                }
                if !earlier.isEmpty {
                    Section {
                        ForEach(earlier) { row($0) }
                    } header: {
                        header("Earlier")
                    }
                }
            }
            .listStyle(.sidebar)
            .scrollContentBackground(.hidden)

            workspaceCard
                .padding(.horizontal, 12)
                .padding(.bottom, 12)
        }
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

    private func header(_ title: String) -> some View {
        Text(title.uppercased())
            .font(.zorp(11, weight: .semibold))
            .tracking(0.8)
            .foregroundStyle(theme.muted)
    }

    /// The selected row's fill: a rounded, primary-tinted plate.
    private func selection(_ id: String) -> some View {
        RoundedRectangle(cornerRadius: 10, style: .continuous)
            .fill(app.selectedSessionId == id ? theme.primary.opacity(0.18) : Color.clear)
            .padding(.horizontal, 8)
    }

    private var searchField: some View {
        HStack(spacing: 6) {
            Image(systemName: "magnifyingglass").foregroundStyle(theme.muted)
            TextField(app.recall?.available == true ? "Search (Return searches text)" : "Search titles", text: $search)
                .textFieldStyle(.plain)
                .font(.zorp(12))
                .foregroundStyle(theme.text)
                .onSubmit { Task { await searchText() } }
            if !search.isEmpty {
                Button {
                    search = ""
                } label: {
                    Image(systemName: "xmark.circle.fill").foregroundStyle(theme.muted)
                }
                .buttonStyle(.plain)
                .help("Clear the search")
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
        .background(Capsule().fill(theme.surface))
        .overlay(Capsule().strokeBorder(theme.border, lineWidth: 1))
        .onChange(of: search) {
            if search.isEmpty {
                hits = []
                searchNote = nil
            }
        }
    }

    private var workspaceCard: some View {
        Button {
            app.wantsWorkspacePicker = true
        } label: {
            HStack(spacing: 8) {
                Image(systemName: "folder.badge.gearshape").foregroundStyle(theme.primary)
                VStack(alignment: .leading, spacing: 1) {
                    Text("Workspace").font(.zorp(11, weight: .semibold)).foregroundStyle(theme.muted)
                    Text(app.workspace?.path.map { ($0 as NSString).abbreviatingWithTildeInPath } ?? "Choose a workspace…")
                        .font(.zorp(12))
                        .foregroundStyle(theme.text)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
                Spacer(minLength: 0)
            }
            .padding(10)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .zorpCard()
        .help("The folder Zorp works in. Click to change it.")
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
        HStack(spacing: 6) {
            Text(session.title.isEmpty ? "New chat" : session.title)
                .font(.zorp(13))
                .foregroundStyle(theme.text)
                .lineLimit(1)
            Spacer()
            if session.status == "running", session.isStored {
                Circle().fill(Color.orange).frame(width: 6, height: 6).help("Running")
            }
        }
        .tag(session.id)
        .listRowBackground(selection(session.id))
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
