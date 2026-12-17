#if canImport(CoreGraphics)
import CoreGraphics
import Foundation

/// macOS glue for `ScreenCanvas`: its `B G R X` buffer as a `CGImage` (32-bit little-endian,
/// first byte skipped: the byte order the core's pixel format lands in).
extension ScreenCanvas {
    /// Called from a view's body, it also reads `revision`, so the view redraws on every update.
    func makeImage() -> CGImage? {
        _ = revision
        guard width > 0, height > 0,
              let provider = CGDataProvider(data: Data(pixels) as CFData),
              let space = CGColorSpace(name: CGColorSpace.sRGB) else { return nil }
        let info = CGBitmapInfo(rawValue: CGBitmapInfo.byteOrder32Little.rawValue | CGImageAlphaInfo.noneSkipFirst.rawValue)
        return CGImage(width: width, height: height, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: width * 4,
                       space: space, bitmapInfo: info, provider: provider, decode: nil, shouldInterpolate: true,
                       intent: .defaultIntent)
    }
}
#endif
