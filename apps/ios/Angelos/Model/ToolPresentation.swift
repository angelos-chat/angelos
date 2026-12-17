import CoreFoundation
import Foundation
import HermesCore

/// What a tool card shows. The rules live in the core (`core/src/tool_presentation.rs`, desktop's
/// tool view): the command or code, the output tails, the strict exit code, failures and a
/// process left running in the background.
extension ToolPresentation {
    /// The card shows at most this much output; the rest stays in the session (Copy takes all).
    /// The core's `MAX_OUTPUT_CHARACTERS`, used here only for the "Showing the last …" line.
    static let maxOutputCharacters = 64_000

    init(_ tool: ToolCall) {
        self = toolPresentation(
            name: tool.name, arguments: tool.arguments, context: tool.context,
            output: tool.output, running: tool.status == .running
        )
    }

    private final class CacheEntry: NSObject {
        let presentation: ToolPresentation
        init(_ presentation: ToolPresentation) { self.presentation = presentation }
    }

    private static let cache: NSCache<NSString, CacheEntry> = {
        let c = NSCache<NSString, CacheEntry>()
        c.countLimit = 512
        return c
    }()

    /// Memoized presentation for SwiftUI tool cards so redraws and scrolling never re-parse JSON.
    static func cached(_ tool: ToolCall) -> ToolPresentation {
        let key = cacheKey(for: tool)
        if let hit = cache.object(forKey: key) {
            return hit.presentation
        }
        let built = ToolPresentation(tool)
        cache.setObject(CacheEntry(built), forKey: key)
        return built
    }

    private static func cacheKey(for tool: ToolCall) -> NSString {
        var hasher = Hasher()
        hasher.combine(tool.id)
        hasher.combine(tool.name)
        hasher.combine(tool.status)
        hasher.combine(tool.arguments)
        hasher.combine(tool.output)
        hasher.combine(tool.context)
        let digest = hasher.finalize()
        let outLen = tool.output?.utf8.count ?? -1
        return "\(tool.id)|\(tool.status)|\(tool.arguments.utf8.count)|\(outLen)|\(digest)" as NSString
    }
}

/// A generic tool's call on one line, for the collapsed tool card and a collapsed group's preview.
/// Text only, so it lives with the model, where the Linux tests reach it.
extension ToolPresentation {
    /// What a generic tool's card says about the call on one line: the gateway's summary or
    /// preview, else the arguments, each read as words (the gateway's preview of a call can be
    /// the arguments' JSON itself, `{"name":"…"}`).
    static func preview(for tool: ToolCall) -> String? {
        for text in [tool.summary, tool.preview].compactMap({ $0 }) {
            if let line = readable(text, toolName: tool.name) { return line }
        }
        return argumentPreview(for: tool)
    }

    /// Compact one-line form of the arguments for the collapsed header.
    static func argumentPreview(for tool: ToolCall) -> String? {
        readable(tool.arguments, toolName: tool.name)
    }

    /// Text on one line, as Android shows a tool's arguments (`ToolDisplay.argumentPreview`): a
    /// JSON object's text, number and flag values in the order they were sent
    /// (`/tmp/shot.png · What is on screen?`), never the escaped JSON; a clarify call's questions.
    /// Text that is not an object is flattened as it is.
    static func readable(_ text: String, toolName: String) -> String? {
        let limit = 160
        let flat: String
        if let object = (try? JSONSerialization.jsonObject(with: Data(text.utf8))) as? [String: Any] {
            if toolName == "clarify" {
                let questions = (object["questions"] as? [[String: Any]]) ?? [object]
                flat = questions.compactMap { firstLine($0["question"] as? String) }.joined(separator: " · ")
            } else {
                // JSONSerialization drops the key order: read it back from where each key first appears.
                let keys = object.keys.sorted {
                    (text.range(of: "\"\($0)\"")?.lowerBound ?? text.endIndex)
                        < (text.range(of: "\"\($1)\"")?.lowerBound ?? text.endIndex)
                }
                flat = keys.compactMap { key -> String? in
                    switch object[key] {
                    case let value as String: firstLine(value)
                    case let number as NSNumber where CFGetTypeID(number) == CFBooleanGetTypeID(): number.boolValue ? "true" : "false"
                    case let number as NSNumber: number.stringValue
                    default: nil
                    }
                }.joined(separator: " · ")
            }
        } else {
            flat = text.replacingOccurrences(of: "\n", with: " ").trimmingCharacters(in: .whitespaces)
        }
        guard !flat.isEmpty, flat != "{}" else { return nil }
        return flat.count <= limit ? flat : String(flat.prefix(limit - 1)).trimmingCharacters(in: .whitespaces) + "…"
    }

    private static func firstLine(_ text: String?) -> String? {
        text?.split(whereSeparator: \.isNewline)
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .first { !$0.isEmpty }
    }
}

/// How a code / output block scrolls: both ways inside a bounded height, so a long output is
/// reachable past its first lines (a horizontal-only scroll view clipped it at the height bound).
enum OutputBlockLayout {
    static let maxHeight = 280.0
    static let scrollsHorizontally = true
    static let scrollsVertically = true
}
