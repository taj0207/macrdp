import PhotosUI
import SwiftUI
import UniformTypeIdentifiers

/// Temporary folders for files on their way to or from the Mac: one for each time, because the Mac may
/// still be pasting an earlier one. Emptied at launch and when the user disconnects.
enum Folders {
    static let root = FileManager.default.temporaryDirectory.appendingPathComponent("mac-files", isDirectory: true)

    static func clear() { try? FileManager.default.removeItem(at: root) }

    static func new() -> URL? {
        let folder = root.appendingPathComponent(UUID().uuidString, isDirectory: true)
        do { try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true) } catch { return nil }
        return folder
    }

    static func contents(_ folder: URL) -> [URL] {
        (try? FileManager.default.contentsOfDirectory(at: folder, includingPropertiesForKeys: nil)) ?? []
    }

    /// Not on the main thread: the files may be large, or still in iCloud.
    static func copy(_ files: [URL], to folder: URL) async throws {
        try await Task.detached {
            for file in files {
                let scoped = file.startAccessingSecurityScopedResource()
                defer { if scoped { file.stopAccessingSecurityScopedResource() } }
                var error: NSError?
                var copied = Result<Void, Error>.success(())
                NSFileCoordinator().coordinate(readingItemAt: file, error: &error) { source in
                    copied = Result { try FileManager.default.copyItem(at: source, to: free(file.lastPathComponent, in: folder)) }
                }
                if let error { throw error }
                try copied.get()
            }
        }.value
    }

    /// "a.jpg", or "a 2.jpg" when there already is one.
    private static func free(_ name: String, in folder: URL) -> URL {
        let base = (name as NSString).deletingPathExtension, ext = (name as NSString).pathExtension
        var url = folder.appendingPathComponent(name)
        var n = 2
        while FileManager.default.fileExists(atPath: url.path) {
            url = folder.appendingPathComponent(ext.isEmpty ? "\(base) \(n)" : "\(base) \(n).\(ext)")
            n += 1
        }
        return url
    }
}

/// A picked photo or video as a file, with its own name.
struct PickedPhoto: Transferable {
    let file: URL
    static var transferRepresentation: some TransferRepresentation {
        FileRepresentation(importedContentType: .item) { received in
            guard let folder = Folders.new() else { throw CocoaError(.fileWriteUnknown) }
            let copy = folder.appendingPathComponent(received.file.lastPathComponent) // `received.file` goes away
            try FileManager.default.copyItem(at: received.file, to: copy)
            return PickedPhoto(file: copy)
        }
    }
}

struct Received: Identifiable {
    let id = UUID()
    let files: [URL]
}

struct ShareSheet: UIViewControllerRepresentable {
    let files: [URL]
    func makeUIViewController(context: Context) -> UIActivityViewController { UIActivityViewController(activityItems: files, applicationActivities: nil) }
    func updateUIViewController(_: UIActivityViewController, context: Context) {}
}
