import Foundation
import XCTest
@testable import Angelos

final class ShareItemSelectionTests: XCTestCase {
    let doc = "org.openxmlformats.wordprocessingml.document"

    private func select(_ types: [String], after attempts: [ShareLoadAction] = []) -> ShareLoadAction {
        selectShareLoadAction(registeredTypeIdentifiers: types, attempted: attempts) { id, parent in
            if parent == "public.image" { return ["public.heic", "public.png"].contains(id) }
            return parent == "public.data" && ["public.heic", "public.png", "com.adobe.pdf", self.doc,
                                                "public.plain-text", "public.url", "public.file-url"].contains(id)
        }
    }

    private func file(_ type: String, _ name: String, ext: String? = nil) -> ShareFileInfo {
        ShareFileInfo(suggestedName: name, source: URL(fileURLWithPath: "/tmp/uuid"), typeId: type,
                      fallback: .otherFile, preferredExtension: ext, preferredMIME: nil,
                      mimeForExtension: { _ in nil })
    }

    func testProviderRows() {
        XCTAssertEqual(select(["public.heic"]), .fileRepresentation("public.heic", .image))
        XCTAssertEqual(file("public.heic", "IMG_1", ext: "heic").name, "IMG_1.heic")
        XCTAssertEqual(select(["com.adobe.pdf"]), .fileRepresentation("com.adobe.pdf", .pdf))
        XCTAssertEqual(select(["public.file-url"]), .fileURLItem)
        XCTAssertEqual(file("", "logs.zip").name, "logs.zip")
        XCTAssertEqual(file("", "logs.zip").mime, "application/zip")
        XCTAssertEqual(select(["public.plain-text", "public.file-url"]), .fileURLItem)
        XCTAssertEqual(file("", "notes.txt").kind, .document)
        XCTAssertEqual(select(["public.url", "public.plain-text"]), .webURL)
        XCTAssertEqual(select(["public.plain-text"]), .plainText("public.plain-text"))
        XCTAssertEqual(select(["public.plain-text", "public.utf8-plain-text"], after: [.plainText("public.plain-text")]),
                       .plainText("public.utf8-plain-text"))
        XCTAssertNil(shareWebLink("hello"))
        XCTAssertEqual(shareWebLink("https://example.com")?.host, "example.com")
        XCTAssertEqual(select(["public.data", "public.url"]), .fileRepresentation("public.data", .otherFile))
        XCTAssertEqual([[doc, "public.url"], ["public.png"]].map { select($0) },
                       [.fileRepresentation(doc, .document), .fileRepresentation("public.png", .image)])
        for generic in ["public.movie", "public.audio", "public.image"] {
            XCTAssertEqual(select(["public.data", "public.url", generic]),
                           .fileRepresentation(generic, generic == "public.image" ? .image : .otherFile))
        }
    }

    func testZipWinsAndNeverFallsThroughToLink() {
        let zip = "public.zip-archive"
        let first = ShareLoadAction.fileRepresentation(zip, .otherFile)
        for sibling in ["public.url", "public.file-url"] {
            XCTAssertEqual(select([zip, sibling]), first)
            let row = file(zip, "x")
            XCTAssertEqual(row.name, "x.zip")
            XCTAssertEqual(row.mime, "application/zip")
            XCTAssertEqual(row.kind, .otherFile)
        }
        XCTAssertEqual(file(zip, "report.v1").name, "report.v1.zip")
        XCTAssertEqual(file(zip, "../report.zip").name, "report.zip")
        XCTAssertEqual(selectShareLoadAction(registeredTypeIdentifiers: ["public.archive", zip]) { id, parent in
            parent == "public.data" || (id == zip && parent == "public.archive")
        }, first)
        let types = [zip, "public.file-url", "public.url", "public.plain-text"]
        XCTAssertEqual(select(types, after: [first]), .fileURLItem)
        XCTAssertEqual(select(types, after: [first, .fileURLItem]), .error("Couldn't read file"))
        XCTAssertEqual(select([zip, "public.url"], after: [first]), .error("Couldn't read file"))
    }

    func testVisibleFailures() {
        XCTAssertEqual(shareFileFailure(isDirectory: true, size: nil, remaining: 100), "Folders can't be added")
        XCTAssertNil(shareFileFailure(isDirectory: false, size: nil, remaining: 100), "Try the next representation")
        XCTAssertNotNil(shareFileFailure(isDirectory: false, size: 101, remaining: 100))
        XCTAssertNotNil(shareFileFailure(isDirectory: false, size: 26 * 1024 * 1024, remaining: Int.max))
        XCTAssertNil(shareFileFailure(isDirectory: false, size: 100, remaining: 100))
    }
}
