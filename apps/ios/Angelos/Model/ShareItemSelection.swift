import Foundation

enum StagedShareKind: Sendable {
    case image, pdf, document, otherFile, link, text
}

enum ShareLoadAction: Equatable, Sendable {
    case fileRepresentation(String, StagedShareKind)
    case fileURLItem
    case webURL
    case plainText(String)
    case error(String)
}

/// Only registered identifiers count as file offers. URLs and strings also conform to data.
func selectShareLoadAction(
    registeredTypeIdentifiers types: [String],
    attempted: [ShareLoadAction] = [],
    conformsTo: (String, String) -> Bool
) -> ShareLoadAction {
    let generic = ["public.image", "public.movie", "public.audio", "public.data"]
    let text = ["public.text", "public.plain-text", "public.utf8-plain-text", "public.utf16-plain-text",
                "public.utf16-external-plain-text"]
    let excluded = generic + text + ["public.url", "public.file-url", "public.item", "public.content",
                                     "com.apple.property-list"]
    func isType(_ id: String, _ parent: String) -> Bool { id == parent || conformsTo(id, parent) }
    let concrete = types.filter { id in
        !excluded.contains(id) && !isType(id, "public.url") &&
            (id == "public.zip-archive" || isType(id, "public.data") || isType(id, "public.content"))
    }
    func rank(_ id: String) -> Int {
        if isType(id, "public.image") { return 0 }
        if id == "com.adobe.pdf" { return 1 }
        if isType(id, "public.movie") || isType(id, "public.audio") { return 2 }
        return 3
    }
    // A provider can register a parent alongside its subtype, e.g. archive and ZIP.
    let ordered = concrete.sorted { lhs, rhs in
        let left = rank(lhs), right = rank(rhs)
        if left != right { return left < right }
        let leftParents = concrete.filter { $0 != lhs && conformsTo(lhs, $0) }
        let rightParents = concrete.filter { $0 != rhs && conformsTo(rhs, $0) }
        return leftParents.count > rightParents.count
    }
    var files: [ShareLoadAction] = []
    for id in ordered {
        let kind: StagedShareKind
        switch rank(id) {
        case 0: kind = .image
        case 1: kind = .pdf
        case 2: kind = .otherFile
        default: kind = id.contains("zip-archive") ? .otherFile : .document
        }
        files.append(.fileRepresentation(id, kind))
    }
    if types.contains("public.file-url") { files.append(.fileURLItem) }
    for id in generic where types.contains(id) {
        files.append(.fileRepresentation(id, id == "public.image" ? .image : .otherFile))
    }
    if !files.isEmpty {
        return files.first { !attempted.contains($0) } ?? .error("Couldn't read file")
    }
    if types.contains("public.url"), !attempted.contains(.webURL) { return .webURL }
    if let id = types.first(where: {
        !attempted.contains(.plainText($0)) && (text.contains($0) || conformsTo($0, "public.plain-text"))
    }) { return .plainText(id) }
    return .error("Couldn't read shared item")
}

struct ShareFileInfo: Equatable {
    let name: String
    let mime: String
    let kind: StagedShareKind

    init(suggestedName: String?, source: URL, typeId: String, fallback: StagedShareKind,
         preferredExtension: String?, preferredMIME: String?, mimeForExtension: (String) -> String?) {
        let suggested = (suggestedName ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        var base = (suggested as NSString).lastPathComponent
        if ["", ".", "..", "/"].contains(base) { base = source.lastPathComponent }
        if ["", ".", "..", "/"].contains(base) { base = "Attachment" }
        let zip = typeId == "public.zip-archive" || typeId == "com.pkware.zip-archive"
        let suffix = zip ? "zip" : (preferredExtension ?? source.pathExtension)
        let existing = (base as NSString).pathExtension.lowercased()
        if existing == "tmp" && !suffix.isEmpty && suffix != "tmp" {
            base = (base as NSString).deletingPathExtension
        }
        if !suffix.isEmpty && ((base as NSString).pathExtension.isEmpty || (zip && existing != "zip")) {
            base += "." + suffix
        }
        name = base
        let ext = (base as NSString).pathExtension.lowercased()
        let contentType = zip || ext == "zip" ? "application/zip" :
            (preferredMIME ?? mimeForExtension(ext) ?? "application/octet-stream")
        mime = contentType
        if contentType.hasPrefix("image/") { kind = .image }
        else if contentType == "application/pdf" { kind = .pdf }
        else if contentType.hasPrefix("text/") || ext == "txt" { kind = .document }
        else { kind = fallback }
    }
}

func shareWebLink(_ text: String) -> URL? {
    guard !text.contains(where: { $0.isWhitespace }), let url = URL(string: text),
          let scheme = url.scheme?.lowercased(), ["http", "https"].contains(scheme),
          url.host != nil else { return nil }
    return url
}

func shareFileFailure(isDirectory: Bool, size: Int?, remaining: Int) -> String? {
    if isDirectory { return "Folders can't be added" }
    guard let size, size >= 0 else { return nil }
    if size > 25 * 1024 * 1024 { return "Exceeds the 25 MB file limit" }
    if size > remaining { return "Exceeds the 50 MB total limit" }
    return nil
}
