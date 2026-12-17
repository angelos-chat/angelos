#if canImport(UIKit) && canImport(Vision)
@preconcurrency import CoreImage
import CoreTransferable
import Foundation
import ImageIO
import PhotosUI
import SwiftUI
import UIKit
import UniformTypeIdentifiers
@preconcurrency import Vision

/// Bounded-memory, bounded-dimension QR decoder for user-chosen photos using ImageIO + Vision
/// `VNDetectBarcodesRequest` (`.qr` only) (D7 / D12).
/// - Photo imports use ONLY `FileRepresentation(importedContentType: .image)`: no unbounded
///   `DataRepresentation` fallback exists. If an item has no bounded file path, it is rejected
///   with a clear unsupported-format error instead of buffering unbounded data in memory.
/// - Reads `received.file` directly inside the `FileRepresentation` import closure via
///   `QrImageDecodeBounds.readBoundedBytes(from:)` after checking `URLResourceValues` size
///   (<= 16 MiB) BEFORE opening or reading any bytes, avoiding redundant temp-file disk copies.
/// - Enforces per-axis (<= 16,384 px) and total pixel (<= 50 MP, supporting 48 MP iPhone photos)
///   bounds BEFORE decoding any bitmap, with `kCGImageSourceShouldCache: false` on the image source.
/// - Downsamples large photos via `CGImageSourceCreateThumbnailAtIndex` (<= 2560 px longest edge,
///   EXIF orientation applied, `kCGImageSourceSubsampleFactor` for large sources).
/// - Falls back to an in-memory color-inverted pass using a shared non-caching `CIContext` whenever
///   the normal pass finds no valid Hermes pairing candidate (including when an unrelated non-Hermes
///   QR is present).
/// - Routes all decoded strings through core's shared `P2pQrBatchEvaluator` and never logs them.
enum QrImageDecoderUIKit {
    private final class SharedCIContext: @unchecked Sendable {
        let context = CIContext(options: [.cacheIntermediates: false])
    }

    private static let ciContextHolder = SharedCIContext()

    private static var sourceOptions: CFDictionary {
        [kCGImageSourceShouldCache: false] as CFDictionary
    }

    static func decode(imageFileURL url: URL, now: Date? = nil) -> QrImageDecodeOutcome {
        let boundedData: Data
        switch QrImageDecodeBounds.readBoundedBytes(from: url) {
        case .success(let data):
            boundedData = data
        case .failure(let rejection):
            return .failed(QrImageDecodeBounds.message(for: rejection))
        }
        return decode(imageData: boundedData, now: now)
    }

    static func decode(imageData: Data, now: Date? = nil) -> QrImageDecodeOutcome {
        if let rejection = QrImageDecodeBounds.validateCompressedSize(imageData.count) {
            return .failed(QrImageDecodeBounds.message(for: rejection))
        }
        guard let source = CGImageSourceCreateWithData(imageData as CFData, sourceOptions) else {
            return .failed(QrImageDecodeBounds.message(for: .unreadable))
        }
        return decode(source: source, now: now)
    }

    private static func decode(source: CGImageSource, now: Date?) -> QrImageDecodeOutcome {
        let cgImage: CGImage
        switch decodeBoundedCGImage(from: source) {
        case .success(let image):
            cgImage = image
        case .failure(let rejection):
            return .failed(QrImageDecodeBounds.message(for: rejection))
        }

        do {
            let normalPayloads = try detectQrPayloads(in: cgImage)
            return try QrImageDecodeBounds.evaluateWithInvertedFallback(
                normalPayloads: normalPayloads,
                now: now
            ) {
                guard let inverted = invertedImage(from: cgImage) else { return [] }
                return try detectQrPayloads(in: inverted)
            }
        } catch {
            return .failed("Could not scan this photo for a QR code.")
        }
    }

    private static func decodeBoundedCGImage(from source: CGImageSource) -> Result<CGImage, QrImageDecodeBounds.Rejection> {
        guard let properties = CGImageSourceCopyPropertiesAtIndex(source, 0, sourceOptions) as? [CFString: Any],
              let width = properties[kCGImagePropertyPixelWidth] as? Int,
              let height = properties[kCGImagePropertyPixelHeight] as? Int
        else { return .failure(.unreadable) }

        if let rejection = QrImageDecodeBounds.validateSourceDimensions(width: width, height: height) {
            return .failure(rejection)
        }

        let targetMaxEdge = min(max(width, height), QrImageDecodeBounds.maxDecodePixelSize)
        var options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceShouldCacheImmediately: true,
            kCGImageSourceThumbnailMaxPixelSize: targetMaxEdge,
        ]
        if let subsample = QrImageDecodeBounds.subsampleFactor(width: width, height: height) {
            options[kCGImageSourceSubsampleFactor] = subsample
        }
        guard let image = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary),
              image.width > 0, image.height > 0
        else { return .failure(.unreadable) }
        return .success(image)
    }

    private static func detectQrPayloads(in cgImage: CGImage) throws -> [String] {
        let request = VNDetectBarcodesRequest()
        request.symbologies = [.qr]
        let handler = VNImageRequestHandler(cgImage: cgImage, options: [:])
        try handler.perform([request])
        return (request.results ?? []).compactMap { observation in
            guard observation.symbology == .qr,
                  let payload = observation.payloadStringValue,
                  !payload.isEmpty
            else { return nil }
            return payload
        }
    }

    static func invertedImage(from cgImage: CGImage) -> CGImage? {
        guard let filter = CIFilter(name: "CIColorInvert") else { return nil }
        let input = CIImage(cgImage: cgImage)
        filter.setValue(input, forKey: kCIInputImageKey)
        guard let output = filter.outputImage else { return nil }
        return ciContextHolder.context.createCGImage(output, from: input.extent)
    }
}

/// Strictly bounded `Transferable` photo importer shared between `GatewayEditorView` and
/// `QrScannerSheet` (Codex 1 / Claude 7 / Agy 2):
/// - Uses ONLY `FileRepresentation(importedContentType: .image)`, reading `received.file` directly
///   via `QrImageDecodeBounds.readBoundedBytes(from:)` inside the import closure after checking
///   `URLResourceValues` size (<= 16 MiB) BEFORE opening or reading any bytes (zero redundant disk
///   copy or app-owned temp file).
/// - Deliberately omits `DataRepresentation`, which would materialize unbounded binary payloads in
///   memory before size checks can run.
struct QrBoundedPhotoTransfer: Transferable, Sendable {
    let result: Result<Data, QrImageDecodeBounds.Rejection>

    static var transferRepresentation: some TransferRepresentation {
        FileRepresentation(importedContentType: .image) { received in
            QrBoundedPhotoTransfer(
                result: QrImageDecodeBounds.readBoundedBytes(from: received.file)
            )
        }
    }
}

/// Shared bounded `PhotosPickerItem` QR loader used by both `GatewayEditorView` and
/// `QrScannerSheet` (Claude 4 / Claude 7 / Codex 1 / Codex 3 / Agy 8 / Agy 2).
enum QrPhotoPickerLoader {
    static func loadAndDecode(_ item: PhotosPickerItem) async -> QrImageDecodeOutcome {
        do {
            guard let transfer = try await item.loadTransferable(type: QrBoundedPhotoTransfer.self) else {
                return .failed(QrImageDecodeBounds.message(for: .unsupportedType))
            }
            switch transfer.result {
            case .failure(let rejection):
                return .failed(QrImageDecodeBounds.message(for: rejection))
            case .success(let boundedData):
                if Task.isCancelled {
                    return .failed(QrImageDecodeBounds.message(for: .unreadable))
                }
                return await Task.detached(priority: .userInitiated) {
                    QrImageDecoderUIKit.decode(imageData: boundedData)
                }.value
            }
        } catch {
            if error is CancellationError || Task.isCancelled {
                return .failed(QrImageDecodeBounds.message(for: .unreadable))
            }
            if !item.supportedContentTypes.contains(where: { $0.conforms(to: .image) }) {
                return .failed(QrImageDecodeBounds.message(for: .unsupportedType))
            }
            return .failed(QrImageDecodeBounds.message(for: .unreadable))
        }
    }
}
#endif
