import AppKit
import SwiftUI

/// The files waiting to go with the next message, each with a way to take
/// it off again.
struct AttachmentChips: View {
    @Binding var attachments: [PendingAttachment]

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 6) {
                ForEach(attachments) { file in
                    AttachmentChip(file: file) {
                        attachments.removeAll { $0.id == file.id }
                    }
                }
            }
        }
    }
}

private struct AttachmentChip: View {
    let file: PendingAttachment
    let onRemove: () -> Void
    @State private var picture: NSImage?
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        HStack(spacing: 6) {
            if let picture {
                Image(nsImage: picture)
                    .resizable()
                    .aspectRatio(contentMode: .fill)
                    .frame(width: 28, height: 28)
                    .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
                    .accessibilityHidden(true)
            } else {
                Image(systemName: "doc").foregroundStyle(theme.muted)
            }
            FileName(file.name)
            Button(action: onRemove) { Image(systemName: "xmark") }
                .buttonStyle(.plain)
                .font(.system(size: 9, weight: .bold))
                .foregroundStyle(theme.muted)
                .accessibilityLabel("Remove \(file.name)")
                .help("Don't send this file")
        }
        .modifier(ChipShape())
        .task { if file.isPicture { picture = NSImage(data: file.data) } }
    }
}

/// The names of the files a sent message carried.
struct SentFiles: View {
    let names: [String]

    var body: some View {
        // One under another: a name can be long, and there are ten at most.
        VStack(alignment: .trailing, spacing: 4) {
            ForEach(Array(names.enumerated()), id: \.offset) { _, name in
                HStack(spacing: 6) {
                    Image(systemName: "paperclip")
                    FileName(name)
                }
                .modifier(ChipShape())
            }
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel("Attached: \(names.joined(separator: ", "))")
    }
}

/// Verbatim: a file can be called anything, so its name is never read as
/// markdown or a localization key.
private struct FileName: View {
    let name: String
    init(_ name: String) { self.name = name }

    var body: some View {
        Text(verbatim: name).lineLimit(1).truncationMode(.middle).frame(maxWidth: 200).fixedSize()
    }
}

private struct ChipShape: ViewModifier {
    @Environment(\.zorpTheme) private var theme

    func body(content: Content) -> some View {
        let shape = RoundedRectangle(cornerRadius: 9, style: .continuous)
        content
            .font(.zorp(12))
            .foregroundStyle(theme.text.opacity(0.85))
            .padding(.horizontal, 8)
            .frame(minHeight: 28)
            .padding(.vertical, 3)
            .background(shape.fill(theme.surface))
            .overlay(shape.strokeBorder(theme.border, lineWidth: 1))
    }
}

/// Command V with files or a picture on the clipboard.
///
/// The editor takes text only and swallows the key, so this looks first and
/// passes on anything that is text.
@MainActor
final class PasteWatcher {
    private var monitor: Any?

    func start(_ onPaste: @escaping @MainActor (NSPasteboard) -> Bool) {
        stop()
        monitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { event in
            let command = event.modifierFlags.intersection(.deviceIndependentFlagsMask) == .command
            guard command, event.charactersIgnoringModifiers == "v" else { return event }
            return MainActor.assumeIsolated { onPaste(.general) } ? nil : event
        }
    }

    func stop() {
        if let monitor { NSEvent.removeMonitor(monitor) }
        monitor = nil
    }
}

/// Laid over the text editor to take the files dropped on it.
///
/// AppKit's text view takes a dropped file itself and types its path, so it
/// never reaches the composer's own drop target. This takes files only, and
/// lets clicks and dragged text through to the editor.
struct FileDropOverlay: NSViewRepresentable {
    let onDrop: ([URL]) -> Void
    let onTargeted: (Bool) -> Void

    func makeNSView(context: Context) -> Target {
        let view = Target()
        view.registerForDraggedTypes([.fileURL])
        return view
    }

    func updateNSView(_ view: Target, context: Context) {
        view.onDrop = onDrop
        view.onTargeted = onTargeted
    }

    final class Target: NSView {
        var onDrop: ([URL]) -> Void = { _ in }
        var onTargeted: (Bool) -> Void = { _ in }

        override func hitTest(_ point: NSPoint) -> NSView? { nil }

        override func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation {
            onTargeted(true)
            return .copy
        }

        override func draggingExited(_ sender: NSDraggingInfo?) { onTargeted(false) }
        override func draggingEnded(_ sender: NSDraggingInfo) { onTargeted(false) }

        override func performDragOperation(_ sender: NSDraggingInfo) -> Bool {
            let files = sender.draggingPasteboard.fileURLs
            guard !files.isEmpty else { return false }
            onDrop(files)
            return true
        }
    }
}

extension NSPasteboard {
    /// Files copied in Finder.
    var fileURLs: [URL] {
        readObjects(forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true]) as? [URL] ?? []
    }

    /// A copied picture as PNG, or nil when there is text: a spreadsheet
    /// copies its cells and a picture of them, and the cells are what was
    /// meant.
    var pictureOnly: Data? {
        guard string(forType: .string) == nil else { return nil }
        if let png = data(forType: .png) { return png }
        guard let tiff = data(forType: .tiff) else { return nil }
        return NSBitmapImageRep(data: tiff)?.representation(using: .png, properties: [:])
    }
}
