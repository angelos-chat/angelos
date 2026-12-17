import Foundation

/// PDF pages as PNG images, for messaging chats via `image.attach_bytes` (local chats send whole
/// PDFs via `file.attach`). The rendering itself is platform glue (`Platform/PDFPagesUIKit.swift`,
/// PDFKit + UIKit); where that is unavailable (the Linux harness) a PDF yields no pages unless a
/// test installs overrides.
enum PDFPages {
    /// Most pages sent with one prompt (matches gateway `_ATTACHMENT_LIMIT = 10`).
    static let maxPages = ComposerAttachment.maxImages
    /// Render scale over the page's 72-dpi media box (≈108 dpi).
    static let scale: CGFloat = 1.5
    /// Cap longest rendered pixel dimension to prevent OOM on poster/CAD pages.
    static let maxPixelDimension: CGFloat = 2048

    private static let lock = NSLock()
    private static var _pageCounterOverride: (@Sendable (Data) -> Int)?
    private static var _pageRendererOverride: (@Sendable (Data, Int) -> [Data])?

    /// Test-only seam so Linux XCTests can exercise PDF messaging attachment paths without PDFKit.
    static func setTestHooks(
        pageCount: (@Sendable (Data) -> Int)?,
        render: (@Sendable (Data, Int) -> [Data])?
    ) {
        lock.withLock {
            _pageCounterOverride = pageCount
            _pageRendererOverride = render
        }
    }

    static func pageCount(_ data: Data) -> Int {
        if let hook = lock.withLock({ _pageCounterOverride }) {
            return hook(data)
        }
        #if canImport(PDFKit) && canImport(UIKit)
        return PDFPagesUIKit.pageCount(data)
        #else
        return 0
        #endif
    }

    /// PNG data of the first `maxPages` pages; empty when the data is not a readable PDF (or on a
    /// platform without PDFKit).
    static func render(_ data: Data, maxPages: Int = PDFPages.maxPages) -> [Data] {
        guard maxPages > 0 else { return [] }
        if let hook = lock.withLock({ _pageRendererOverride }) {
            return hook(data, maxPages)
        }
        #if canImport(PDFKit) && canImport(UIKit)
        return PDFPagesUIKit.render(data, maxPages: maxPages, scale: scale, maxPixelDimension: maxPixelDimension)
        #else
        return []
        #endif
    }
}
