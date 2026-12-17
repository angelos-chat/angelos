#if canImport(PDFKit) && canImport(UIKit)
import Foundation
import PDFKit
import UIKit

/// iOS glue for `PDFPages`: PDFKit reads the document and draws each page, UIKit encodes it as
/// PNG (as the Mac's AppKit glue did).
enum PDFPagesUIKit {
    static func pageCount(_ data: Data) -> Int {
        PDFDocument(data: data)?.pageCount ?? 0
    }

    static func render(_ data: Data, maxPages: Int, scale: CGFloat, maxPixelDimension: CGFloat = 2048) -> [Data] {
        guard maxPages > 0, let document = PDFDocument(data: data) else { return [] }
        var pages: [Data] = []
        for index in 0..<min(document.pageCount, maxPages) {
            autoreleasepool {
                guard let page = document.page(at: index) else { return }
                let bounds = page.bounds(for: .mediaBox)
                guard bounds.width > 0, bounds.height > 0 else { return }
                var width = bounds.width * scale
                var height = bounds.height * scale
                let longest = max(width, height)
                if longest > maxPixelDimension {
                    let clampScale = maxPixelDimension / longest
                    width *= clampScale
                    height *= clampScale
                }
                let size = CGSize(width: max(1, width.rounded()), height: max(1, height.rounded()))
                guard let png = page.thumbnail(of: size, for: .mediaBox).pngData() else { return }
                pages.append(png)
            }
        }
        return pages
    }
}
#endif
