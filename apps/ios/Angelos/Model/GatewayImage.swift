import Foundation

/// Images as `image.attach_bytes` takes them: the gateway goes by the file name's suffix and
/// refuses everything but PNG, JPEG, GIF and WebP (`gateway/session_images.py _stage`). An iPhone
/// photo shared or picked as a file is HEIC, so it becomes JPEG first, wherever it came from. The
/// encoding is platform glue (`Platform/GatewayImageUIKit.swift`); without it (the Linux harness)
/// the file goes as it is.
enum GatewayImage {
    private static let takenSuffixes: Set<String> = ["png", "jpg", "jpeg", "gif", "webp"]
    private static let takenTypes: Set<String> = ["image/png", "image/jpeg", "image/gif", "image/webp"]

    /// Whether the gateway would refuse `filename` (`mime` decides for a name without a suffix).
    static func needsJPEG(filename: String, mime: String) -> Bool {
        let suffix = (filename as NSString).pathExtension.lowercased()
        return suffix.isEmpty ? !takenTypes.contains(mime.lowercased()) : !takenSuffixes.contains(suffix)
    }

    static func jpegName(for filename: String) -> String {
        let stem = (filename as NSString).deletingPathExtension
        return "\(stem.isEmpty ? "Photo" : stem).jpg"
    }

    /// `data` as JPEG, or `nil` when it cannot be read as a picture.
    static func jpeg(_ data: Data) -> Data? {
        #if canImport(UIKit)
        return GatewayImageUIKit.jpeg(data)
        #else
        return data
        #endif
    }
}
