#if canImport(UIKit)
import Foundation
import UIKit

/// iOS glue for `GatewayImage`: UIKit reads the picture (HEIC, TIFF, …) and encodes it as JPEG
/// without the photo's metadata. `jpegData` alone keeps the pixels as the camera stored them and
/// notes the turn in the file, which a model may ignore; a turned photo is drawn upright first.
enum GatewayImageUIKit {
    static func jpeg(_ data: Data) -> Data? {
        autoreleasepool {
            guard let image = UIImage(data: data) else { return nil }
            guard image.imageOrientation != .up else { return image.jpegData(compressionQuality: 0.9) }
            let format = UIGraphicsImageRendererFormat()
            format.scale = image.scale
            format.opaque = true
            return UIGraphicsImageRenderer(size: image.size, format: format).jpegData(withCompressionQuality: 0.9) { _ in
                image.draw(at: .zero)
            }
        }
    }
}
#endif
