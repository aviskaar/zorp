import Foundation

/// A file chosen for the next message. Held in memory and sent with it: the
/// server decides where it is saved.
public struct PendingAttachment: Identifiable, Equatable, Sendable {
    public let id = UUID()
    public let name: String
    public let data: Data

    /// The server's own limits, checked early so a person hears about a file
    /// that is too large before they send. The server checks again.
    public static let maxFiles = 10
    public static let maxFileBytes = 20 * 1024 * 1024
    public static let maxTotalBytes = 50 * 1024 * 1024

    public init(name: String, data: Data) {
        self.name = name
        self.data = data
    }

    /// Whether a chip can show it: the image types a model can be sent.
    public var isPicture: Bool {
        ["png", "jpg", "jpeg", "gif", "webp"].contains((name as NSString).pathExtension.lowercased())
    }
}

extension [PendingAttachment] {
    /// Add what fits. Returns why anything was left out, or nil.
    public mutating func attach(_ file: PendingAttachment) -> String? {
        if count >= PendingAttachment.maxFiles {
            return "\(file.name): a message can carry up to \(PendingAttachment.maxFiles) files."
        }
        if file.data.count > PendingAttachment.maxFileBytes {
            return "\(file.name) is over the 20 MB limit for one file."
        }
        if reduce(file.data.count, { $0 + $1.data.count }) > PendingAttachment.maxTotalBytes {
            return "\(file.name) would take this message over 50 MB."
        }
        append(file)
        return nil
    }

    /// Read files off the disk and add them. The size is checked before the
    /// read, so a disk image dropped by mistake is not loaded to be refused.
    public mutating func attach(contentsOf urls: [URL]) -> String? {
        let refused = urls.compactMap { url -> String? in
            let scoped = url.startAccessingSecurityScopedResource()
            defer { if scoped { url.stopAccessingSecurityScopedResource() } }
            let name = url.lastPathComponent
            guard let facts = try? url.resourceValues(forKeys: [.isRegularFileKey, .fileSizeKey]),
                  facts.isRegularFile == true else {
                return "\(name) is not a file."
            }
            if (facts.fileSize ?? 0) > PendingAttachment.maxFileBytes {
                return "\(name) is over the 20 MB limit for one file."
            }
            guard let data = try? Data(contentsOf: url) else {
                return "\(name) could not be read."
            }
            return attach(PendingAttachment(name: name, data: data))
        }
        return refused.isEmpty ? nil : refused.joined(separator: " ")
    }
}

/// A message typed while a turn was running, with its files.
public struct QueuedMessage: Equatable, Sendable {
    public let text: String
    public var attachments: [PendingAttachment] = []
}
