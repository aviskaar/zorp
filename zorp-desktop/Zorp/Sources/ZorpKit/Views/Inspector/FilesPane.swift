import AppKit
import PDFKit
import SwiftUI

/// The workspace's files and a preview of the one picked. The listing is
/// the server's, so it shows only what is inside the workspace.
public struct FilesPane: View {
    @Bindable var app: AppState
    @State private var listing: [Artifact] = []
    @State private var truncated = false
    @State private var selected: String?
    @State private var preview: Data?
    @State private var previewError: String?
    @Environment(\.zorpTheme) private var theme

    public init(app: AppState) {
        self.app = app
    }

    struct FileGroup: Identifiable {
        let folder: String
        let files: [Artifact]
        var id: String { folder }
    }

    private var groups: [FileGroup] {
        let byFolder = Dictionary(grouping: listing) { artifact -> String in
            let parts = artifact.path.split(separator: "/")
            return parts.count > 1 ? parts.dropLast().joined(separator: "/") : ""
        }
        return byFolder.keys.sorted().map { key in
            FileGroup(folder: key, files: byFolder[key]!.sorted { $0.path < $1.path })
        }
    }

    public var body: some View {
        VSplitView {
            List(selection: $selected) {
                if listing.isEmpty {
                    Text(app.workspace?.configured == true ? "No files yet" : "No workspace chosen")
                        .foregroundStyle(theme.muted)
                }
                ForEach(groups) { group in
                    Section {
                        ForEach(group.files) { file in
                            HStack {
                                Image(systemName: Self.symbol(for: file.path)).foregroundStyle(theme.muted)
                                Text((file.path as NSString).lastPathComponent).lineLimit(1)
                                    .font(.zorp(12)).foregroundStyle(theme.text)
                                Spacer()
                                Text(ByteCountFormatter.string(fromByteCount: file.bytes, countStyle: .file))
                                    .font(.caption2).foregroundStyle(theme.muted)
                            }
                            .tag(file.path)
                            .help(file.path)
                            .listRowBackground(
                                RoundedRectangle(cornerRadius: 10, style: .continuous)
                                    .fill(selected == file.path ? theme.primary.opacity(0.18) : Color.clear)
                                    .padding(.horizontal, 8)
                            )
                        }
                    } header: {
                        Text(group.folder.isEmpty ? "Workspace" : group.folder)
                            .font(.zorp(11, weight: .semibold))
                            .foregroundStyle(theme.muted)
                    }
                }
                if truncated {
                    Text("The list was capped by the server.").font(.caption).foregroundStyle(theme.muted)
                }
            }
            .scrollContentBackground(.hidden)
            .background(theme.chrome)
            .frame(minHeight: 140)

            Group {
                if let selected, let preview {
                    FilePreview(path: selected, data: preview)
                } else if let previewError {
                    Text(previewError).foregroundStyle(theme.muted).padding()
                } else {
                    Text("Pick a file to preview").font(.zorp(13)).foregroundStyle(theme.muted)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(theme.surface)
        }
        .toolbar {
            ToolbarItemGroup {
                Button { Task { await load() } } label: { Label("Refresh", systemImage: "arrow.clockwise") }
                    .help("List the workspace again")
                Button {
                    if let selected, let root = app.workspace?.path {
                        NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: root).appendingPathComponent(selected)])
                    }
                } label: { Label("Show in Finder", systemImage: "folder") }
                    .disabled(selected == nil)
                    .help("Show the selected file in Finder")
            }
        }
        .task(id: app.filesGeneration) {
            await load()
            if let path = app.fileToOpen {
                app.fileToOpen = nil
                selected = path
            }
        }
        .onChange(of: selected) { Task { await open() } }
    }

    private func load() async {
        do {
            let result = try await app.client.listArtifacts()
            listing = result.files
            truncated = result.truncated
        } catch {
            listing = []
        }
        if let selected, listing.contains(where: { $0.path == selected }) {
            await open()
        }
    }

    private func open() async {
        guard let selected else { preview = nil; return }
        do {
            preview = try await app.client.readArtifact(path: selected)
            previewError = nil
        } catch {
            preview = nil
            previewError = error.localizedDescription
        }
    }

    static func symbol(for path: String) -> String {
        switch (path as NSString).pathExtension.lowercased() {
        case "html", "htm": return "globe"
        case "svg", "png", "jpg", "jpeg", "gif", "webp": return "photo"
        case "pdf": return "doc.richtext"
        case "md", "markdown", "txt": return "doc.text"
        case "csv", "tsv", "json": return "tablecells"
        default: return "doc"
        }
    }
}

struct FilePreview: View {
    let path: String
    let data: Data
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        let ext = (path as NSString).pathExtension.lowercased()
        switch ext {
        case "html", "htm":
            SandboxedWebView(content: String(decoding: data, as: UTF8.self), isHTML: true)
        case "svg":
            SandboxedWebView(content: String(decoding: data, as: UTF8.self), isHTML: false)
        case "png", "jpg", "jpeg", "gif", "webp", "tiff", "heic":
            if let image = NSImage(data: data) {
                ScrollView([.horizontal, .vertical]) { Image(nsImage: image) }
            } else {
                Text("Could not read this image.").foregroundStyle(.secondary)
            }
        case "pdf":
            PDFPreview(data: data)
        case "md", "markdown":
            ScrollView {
                MarkdownView(String(decoding: data, as: UTF8.self)).padding()
            }
        case "diff", "patch":
            ScrollView([.horizontal, .vertical]) {
                Text(Self.tintedDiff(String(decoding: data.prefix(2_000_000), as: UTF8.self), theme: theme))
                    .font(.system(size: 11.5, design: .monospaced))
                    .foregroundStyle(theme.text)
                    .fixedSize()
                    .textSelection(.enabled)
                    .padding()
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        default:
            ScrollView([.horizontal, .vertical]) {
                Text(String(decoding: data.prefix(2_000_000), as: UTF8.self))
                    .font(.system(size: 11.5, design: .monospaced))
                    .foregroundStyle(theme.text)
                    .fixedSize()
                    .textSelection(.enabled)
                    .padding()
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }
}

extension FilePreview {
    /// A unified diff with added lines tinted `ok` and removed lines tinted
    /// `danger`. One attributed string, not a view per line.
    static func tintedDiff(_ text: String, theme: ZorpTheme) -> AttributedString {
        var out = AttributedString()
        for line in text.split(separator: "\n", omittingEmptySubsequences: false) {
            var run = AttributedString(String(line) + "\n")
            if line.hasPrefix("+"), !line.hasPrefix("+++") {
                run.foregroundColor = theme.ok
                run.backgroundColor = theme.ok.opacity(0.12)
            } else if line.hasPrefix("-"), !line.hasPrefix("---") {
                run.foregroundColor = theme.danger
                run.backgroundColor = theme.danger.opacity(0.12)
            } else if line.hasPrefix("@@") {
                run.foregroundColor = theme.muted
            }
            out += run
        }
        return out
    }
}

struct PDFPreview: NSViewRepresentable {
    let data: Data

    func makeNSView(context: Context) -> PDFView {
        let view = PDFView()
        view.autoScales = true
        return view
    }

    func updateNSView(_ view: PDFView, context: Context) {
        view.document = PDFDocument(data: data)
    }
}
