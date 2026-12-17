#if canImport(UIKit)
import CoreImage
import SafariServices
import UIKit
import UniformTypeIdentifiers

/// Where the admin screens send a web page the model validated (a sign-in, a provider's docs, the
/// billing portal or its step-up): Safari inside the app, as a sheet over whatever shows (Android's
/// Custom Tab). The app stays in front, so its connection stays up and a sign-in it follows keeps
/// polling; the screen under the sheet stays as it was. Anything not `http`/`https` goes to the
/// system.
enum AdminWebPage {
    @MainActor
    static func open(_ url: URL) {
        guard let scheme = url.scheme?.lowercased(), scheme == "http" || scheme == "https" else {
            return
        }
        guard let presenter = topViewController(),
              presenter.presentedViewController == nil,
              !presenter.isBeingPresented,
              !presenter.isBeingDismissed else {
            UIApplication.shared.open(url)
            return
        }
        let safari = SFSafariViewController(url: url)
        safari.modalPresentationStyle = .pageSheet
        presenter.present(safari, animated: true)
    }

    /// The view controller on top of the key window: a sheet's when one shows.
    @MainActor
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

/// Copies from the admin screens.
enum AdminClipboard {
    /// A secret (a revealed key, a webhook's signing secret): it stays on this device (no Universal
    /// Clipboard) and leaves the clipboard after two minutes. iOS has no flag that hides a copied
    /// value's preview, as Android's `EXTRA_IS_SENSITIVE` does.
    @MainActor
    static func copySecret(_ text: String) {
        UIPasteboard.general.setItems(
            [[UTType.utf8PlainText.identifier: text]],
            options: [.localOnly: true, .expirationDate: Date().addingTimeInterval(120)]
        )
    }

    /// Anything else: a command, a code, an address.
    @MainActor
    static func copy(_ text: String) {
        UIPasteboard.general.string = text
    }
}

/// The QR code Telegram's setup shows, drawn large enough to stay sharp full screen.
enum AdminQRCode {
    @MainActor private static let context = CIContext()

    @MainActor
    static func image(_ payload: String) -> UIImage? {
        guard !payload.isEmpty, let filter = CIFilter(name: "CIQRCodeGenerator") else { return nil }
        filter.setValue(Data(payload.utf8), forKey: "inputMessage")
        filter.setValue("M", forKey: "inputCorrectionLevel")
        guard let output = filter.outputImage?.transformed(by: CGAffineTransform(scaleX: 12, y: 12)),
              let image = context.createCGImage(output, from: output.extent)
        else { return nil }
        return UIImage(cgImage: image)
    }
}
#endif
