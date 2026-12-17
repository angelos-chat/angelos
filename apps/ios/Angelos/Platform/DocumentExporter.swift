#if canImport(UIKit)
import UIKit

/// The model's `FileSaving` on iOS: the Files picker in export mode, over whatever the app shows on
/// top. It saves a copy; the file handed in stays where it was (the caller removes its own
/// temporary copies).
@MainActor
final class DocumentExporter: NSObject, FileSaving, UIDocumentPickerDelegate, UIAdaptivePresentationControllerDelegate {
    private var waiting: CheckedContinuation<FileSaveOutcome, Never>?

    func save(_ data: Data, suggestedName: String, contentType: String) async -> FileSaveOutcome {
        let folder = FileManager.default.temporaryDirectory
            .appendingPathComponent("Hermes Exports", isDirectory: true)
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        defer { try? FileManager.default.removeItem(at: folder) }
        let url = folder.appendingPathComponent(SafeFileName.sanitize(suggestedName))
        do {
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
            try data.write(to: url)
        } catch {
            return .failed(error.localizedDescription)
        }
        return await export(url)
    }

    func export(_ file: URL) async -> FileSaveOutcome {
        guard waiting == nil else { return .failed("Another file is being saved.") }
        guard let presenter = Self.topViewController(),
              presenter.presentedViewController == nil,
              !presenter.isBeingPresented,
              !presenter.isBeingDismissed else {
            return .failed("Could not show the Files picker right now.")
        }
        let picker = UIDocumentPickerViewController(forExporting: [file], asCopy: true)
        picker.delegate = self
        picker.presentationController?.delegate = self
        return await withCheckedContinuation { continuation in
            waiting = continuation
            presenter.present(picker, animated: true)
        }
    }

    func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
        finish(urls.first.map(FileSaveOutcome.saved) ?? .cancelled)
    }

    func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) {
        finish(.cancelled)
    }

    func presentationControllerDidDismiss(_ presentationController: UIPresentationController) {
        finish(.cancelled)
    }

    private func finish(_ outcome: FileSaveOutcome) {
        waiting?.resume(returning: outcome)
        waiting = nil
    }

    /// The view controller on top of the key window: a sheet's when one shows.
    private static func topViewController() -> UIViewController? {
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        let window = scenes.flatMap(\.windows).first { $0.isKeyWindow } ?? scenes.first?.windows.first
        var top = window?.rootViewController
        while let presented = top?.presentedViewController, !presented.isBeingDismissed {
            top = presented
        }
        return top
    }
}
#endif
