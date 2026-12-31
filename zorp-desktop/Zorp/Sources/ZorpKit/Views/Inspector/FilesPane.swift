import AppKit
import PDFKit
import SwiftUI

/// The workspace's files and a preview of the one picked. The listing is
/// the server's, so it shows only what is inside the workspace.
public struct FilesPane: View {
    @Bindable var app: AppState
    @State private var selected: String?
    @State private var preview: Data?
    /// The listing's entry for the file when the preview was read.
    @State private var shown: Artifact?
    @State private var previewError: String?
    /// Folders folded shut in the list.
    @State private var collapsed: Set<String> = []
    /// Whether the open HTML page may reach the network. Per page and never
    /// saved: picking another file turns it back off.
    @State private var allowsNetwork = false
    @State private var reloadToken = 0
    /// A web page the person typed an address for. While there is one it has
    /// the pane; closing it goes back to the artifact or the list.
    @State private var page: BrowserPage?
    @State private var address = ""
    @State private var badAddress = false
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
        let byFolder = Dictionary(grouping: app.listing.files) { artifact -> String in
            let parts = artifact.path.split(separator: "/")
            return parts.count > 1 ? parts.dropLast().joined(separator: "/") : ""
        }
        return byFolder.keys.sorted().map { key in
            FileGroup(folder: key, files: byFolder[key]!.sorted { $0.path < $1.path })
        }
    }

    public var body: some View {
        Group {
            if let page {
                web(page)
            } else if let selected, let preview, Self.isPage(selected) {
                browser(path: selected, html: String(decoding: preview, as: UTF8.self))
            } else {
                files
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 16)
        .background(theme.chrome)
        .onChange(of: app.fileToOpen, initial: true) {
            if let path = app.fileToOpen {
                app.fileToOpen = nil
                page = nil
                selected = path
            }
        }
        .onChange(of: app.listing) {
            if Self.isStale(shown, listed: entry) { Task { await open() } }
        }
        .onChange(of: selected) {
            allowsNetwork = false
            preview = nil
            Task { await open() }
        }
        // New bytes are a new page: a rewrite never inherits the network
        // the person allowed for what was there before.
        .onChange(of: preview) { allowsNetwork = false }
    }

    private var entry: Artifact? { app.listing.files.first { $0.path == selected } }

    /// Whether the file changed since its preview was read. A file the
    /// listing no longer has keeps the preview it had.
    static func isStale(_ shown: Artifact?, listed: Artifact?) -> Bool {
        listed != nil && listed != shown
    }

    static func isPage(_ path: String) -> Bool {
        ["html", "htm"].contains((path as NSString).pathExtension.lowercased())
    }

    /// The address field both browser views share. Submitting a web address
    /// opens it in the pane; anything else shakes nothing loose and says so.
    private func addressBar(prompt: String) -> some View {
        TextField(prompt, text: $address)
            .textFieldStyle(.plain)
            .font(.system(size: 11.5, design: .monospaced))
            .foregroundStyle(theme.text)
            .lineLimit(1)
            .padding(.horizontal, 10)
            .frame(height: 26)
            .background(Capsule().fill(theme.bg))
            .overlay(Capsule().strokeBorder(badAddress ? theme.danger : theme.hairline, lineWidth: 1))
            .help(badAddress ? "That is not a web address. Try example.com or localhost:3000." : "Type a web address, such as localhost:3000")
            .onChange(of: address) { badAddress = false }
            .onSubmit {
                let next = page ?? BrowserPage()
                if next.load(address) { page = next } else { badAddress = true }
            }
    }

    private func barButton(_ symbol: String, _ label: String, help: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: symbol).frame(width: 22, height: 22).contentShape(Rectangle())
        }
        .accessibilityLabel(label)
        .help(help)
    }

    /// A page the person typed an address for, as a browser tab.
    private func web(_ page: BrowserPage) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 4) {
                barButton("chevron.left", "Back", help: page.canGoBack ? "Back" : "Close the page") {
                    if page.canGoBack { page.view.goBack() } else { self.page = nil; address = "" }
                }
                barButton("chevron.right", "Forward", help: "Forward") { page.view.goForward() }
                    .disabled(!page.canGoForward)
                barButton(page.isLoading ? "xmark" : "arrow.clockwise", page.isLoading ? "Stop" : "Reload",
                          help: page.isLoading ? "Stop loading" : "Reload the page") {
                    if page.isLoading { page.view.stopLoading() } else { page.view.reload() }
                }
                addressBar(prompt: "Address")
                barButton("safari", "Open in browser", help: "Open this page in your default browser") {
                    if let url = page.url { NSWorkspace.shared.open(url) }
                }
                .disabled(page.url == nil)
                barButton("xmark.circle", "Close page", help: "Close the page") { self.page = nil; address = "" }
            }
            .buttonStyle(.plain)
            .font(.system(size: 11))
            .foregroundStyle(theme.dim)
            .onChange(of: page.url) { address = page.url?.absoluteString ?? address }

            BrowserPageView(page: page)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(Color.white)
                .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
                .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(theme.hairline, lineWidth: 1))
        }
    }

    /// An HTML file gets the whole pane, as a page in a browser: the list
    /// steps aside and comes back with the back button.
    private func browser(path: String, html: String) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 4) {
                Button { selected = nil } label: {
                    Image(systemName: "chevron.left").frame(width: 22, height: 22).contentShape(Rectangle())
                }
                .accessibilityLabel("Back to files")
                .help("Back to the file list")
                addressBar(prompt: path)
                Button { allowsNetwork.toggle() } label: {
                    Image(systemName: allowsNetwork ? "network" : "network.slash")
                        .foregroundStyle(allowsNetwork ? theme.accent : theme.dim)
                        .frame(width: 22, height: 22).contentShape(Rectangle())
                }
                .accessibilityLabel(allowsNetwork ? "Network allowed" : "Network blocked")
                .help(allowsNetwork
                    ? "This page may load from the internet. Click to block it again."
                    : "This page is offline. Click to let it load scripts, fonts and images from the internet. Addresses on this Mac (localhost, 127.0.0.1) stay blocked either way.")
                Button { reloadToken += 1 } label: {
                    Image(systemName: "arrow.clockwise").frame(width: 22, height: 22).contentShape(Rectangle())
                }
                .accessibilityLabel("Reload")
                .help("Run the page again from the start")
                Button {
                    if let root = app.workspace?.path {
                        NSWorkspace.shared.open(URL(fileURLWithPath: root).appendingPathComponent(path))
                    }
                } label: {
                    Image(systemName: "safari").frame(width: 22, height: 22).contentShape(Rectangle())
                }
                .accessibilityLabel("Open in browser")
                .help("Open the file in your default browser")
            }
            .buttonStyle(.plain)
            .font(.system(size: 11))
            .foregroundStyle(theme.dim)

            ArtifactWebView(html: html, allowsNetwork: allowsNetwork, reloadToken: reloadToken)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(Color.white)
                .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
                .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(theme.hairline, lineWidth: 1))
        }
    }

    private var files: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 6) {
                Text("Files").font(.zorp(13, weight: .semibold)).foregroundStyle(theme.text)
                Spacer(minLength: 0)
                if let root = app.workspace?.path {
                    Text((root as NSString).lastPathComponent)
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(theme.dim)
                        .lineLimit(1)
                }
                Button { address = ""; page = BrowserPage() } label: {
                    Image(systemName: "globe").frame(width: 22, height: 22).contentShape(Rectangle())
                }
                .accessibilityLabel("Open a web page")
                .help("Open a web page in this pane, such as localhost:3000")
                Button { Task { await app.refreshListing(); await open() } } label: {
                    Image(systemName: "arrow.clockwise").frame(width: 22, height: 22).contentShape(Rectangle())
                }
                .accessibilityLabel("Refresh")
                .help("List the workspace again")
                Button {
                    if let selected, let root = app.workspace?.path {
                        NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: root).appendingPathComponent(selected)])
                    }
                } label: {
                    Image(systemName: "folder").frame(width: 22, height: 22).contentShape(Rectangle())
                }
                .disabled(selected == nil)
                .accessibilityLabel("Show in Finder")
                .help("Show the selected file in Finder")
            }
            .buttonStyle(.plain)
            .font(.system(size: 11))
            .foregroundStyle(theme.dim)

            ScrollView {
                VStack(alignment: .leading, spacing: 2) {
                    if app.listing.files.isEmpty {
                        Text(app.workspace?.configured == true ? "No files yet" : "No workspace chosen")
                            .font(.zorp(12)).foregroundStyle(theme.dim).padding(.horizontal, 8)
                    }
                    ForEach(groups) { group in
                        let open = !collapsed.contains(group.folder)
                        if !group.folder.isEmpty {
                            Button {
                                if open { collapsed.insert(group.folder) } else { collapsed.remove(group.folder) }
                            } label: {
                                Text(verbatim: "\(open ? "▾" : "▸") \(group.folder)")
                                    .lineLimit(1)
                                    .truncationMode(.middle)
                                    .padding(.horizontal, 8)
                                    .padding(.vertical, 6)
                                    .frame(maxWidth: .infinity, alignment: .leading)
                                    .contentShape(Rectangle())
                            }
                            .buttonStyle(.plain)
                            .help(group.folder)
                        }
                        if open {
                            ForEach(group.files) { file in
                                fileRow(file, indent: group.folder.isEmpty ? 8 : 22)
                            }
                        }
                    }
                    if app.listing.truncated {
                        Text("The list was capped by the server.").font(.zorp(11)).foregroundStyle(theme.dim).padding(8)
                    }
                }
                .font(.system(size: 12, design: .monospaced))
                .foregroundStyle(theme.text.opacity(0.78))
            }
            .scrollIndicators(.never)
            .frame(minHeight: 120)

            if selected != nil {
                Group {
                    if let selected, let preview {
                        FilePreview(path: selected, data: preview)
                    } else if let previewError {
                        Text(previewError).font(.zorp(12)).foregroundStyle(theme.dim).padding(12)
                    } else {
                        ProgressView().controlSize(.small)
                    }
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(theme.bg)
                .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
                .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(theme.hairline, lineWidth: 1))
            }
        }
    }

    /// A file: accent-tinted when it is the one previewed.
    private func fileRow(_ file: Artifact, indent: CGFloat) -> some View {
        let isSelected = selected == file.path
        return Button {
            selected = file.path
        } label: {
            HStack(spacing: 6) {
                Text((file.path as NSString).lastPathComponent).lineLimit(1).truncationMode(.middle)
                Spacer(minLength: 4)
                Text(ByteCountFormatter.string(fromByteCount: file.bytes, countStyle: .file))
                    .font(.system(size: 10.5, design: .monospaced))
                    .foregroundStyle(isSelected ? theme.ok : theme.dim)
            }
            .foregroundStyle(isSelected ? theme.accent : theme.text.opacity(0.78))
            .padding(.leading, indent)
            .padding(.trailing, 8)
            .padding(.vertical, 6)
            .background(RoundedRectangle(cornerRadius: 8, style: .continuous).fill(isSelected ? theme.accent.opacity(0.14) : Color.clear))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(file.path)
        .accessibilityAddTraits(isSelected ? .isSelected : [])
    }

    private func open() async {
        guard let path = selected else { preview = nil; return }
        let entry = entry
        shown = entry
        do {
            let data = try await app.client.readArtifact(path: path)
            // Another file was picked, or a newer version is being read.
            guard path == selected, entry == shown else { return }
            preview = data
            previewError = nil
        } catch {
            guard path == selected, entry == shown else { return }
            shown = nil
            preview = nil
            previewError = error.localizedDescription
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
            ArtifactWebView(html: String(decoding: data, as: UTF8.self))
        case "svg":
            SandboxedWebView(content: String(decoding: data, as: UTF8.self), isHTML: false)
        case "png", "jpg", "jpeg", "gif", "webp", "tiff", "heic":
            if let image = NSImage(data: data) {
                ScrollView([.horizontal, .vertical]) { Image(nsImage: image) }
            } else {
                Text("Could not read this image.").foregroundStyle(theme.muted)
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
                    .lineSpacing(4)
                    .fixedSize()
                    .textSelection(.enabled)
                    .padding(12)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        default:
            ScrollView([.horizontal, .vertical]) {
                Text(String(decoding: data.prefix(2_000_000), as: UTF8.self))
                    .font(.system(size: 11.5, design: .monospaced))
                    .foregroundStyle(theme.text)
                    .lineSpacing(4)
                    .fixedSize()
                    .textSelection(.enabled)
                    .padding(12)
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
