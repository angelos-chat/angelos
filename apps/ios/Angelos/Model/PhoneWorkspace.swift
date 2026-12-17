import Foundation
import HermesCore

// The phone's workspace screen (`WorkspaceView`) and the strips over a chat: the rows and words
// they show, on the rail's state (`WorkspaceRail.swift`). The model's part is
// `HermesAppModel+PhoneWorkspace.swift`.

extension RailPane {
    /// The panes the phone's workspace offers, in its order: the chat's files, what changed in its
    /// repository, what it left running, and Preview. The Mac rail's other panes are not on the phone.
    static let phone: [RailPane] = [.files, .review, .activity, .preview]

    /// Files and Changes show only a stored project's folders, so only for a chat in one.
    static let projectPanes: [RailPane] = [.files, .review]

    /// The panes the phone offers a chat: outside a stored project, Processes and Preview.
    static func phone(inProject: Bool) -> [RailPane] {
        phone.filter { inProject || !projectPanes.contains($0) }
    }

    /// The name on the phone's segmented control, shorter than the rail's.
    var phoneTitle: String {
        switch self {
        case .review: "Changes"
        case .activity: "Processes"
        default: title
        }
    }
}

// MARK: - Project

/// The stored project a chat belongs to, and the folders the workspace's Files and Changes may
/// root at: never the chat's working folder or the gateway's home folder.
/// Paths are the gateway host's, compared by the core's rules (`workspaceContains`).
struct ProjectFolders: Equatable, Sendable {
    let id: String
    let name: String
    /// The primary folder first, then the others: no blanks, no repeats, never empty.
    let folders: [String]

    /// The folder picker's names: each folder's last segment, or its whole path where two share one.
    var labels: [String] {
        let names = folders.map { folder -> String in
            var trimmed = Substring(folder)
            while trimmed.hasSuffix("/") { trimmed = trimmed.dropLast() }
            let name = trimmed.split(separator: "/", omittingEmptySubsequences: false).last.map(String.init) ?? ""
            return name.isEmpty ? folder : name
        }
        return zip(folders, names).map { folder, name in
            names.filter { $0 == name }.count > 1 ? folder : name
        }
    }

    /// One folder on the gateway host, however it is spelled (`/a/` and `/a` are the same).
    static func same(_ a: String, _ b: String) -> Bool {
        a == b || (workspaceContains(root: a, path: b) && workspaceContains(root: b, path: a))
    }
}

extension ProjectFolders {
    /// The project of the chat named by `sessionIds` (its runtime id and its stored one: the tree
    /// may list either). Only a stored project the owner made counts, while it is listed, not
    /// archived, and has a folder; an auto (git root) project and "No project" are none.
    init?(sessionIds: [String], tree: ProjectTree?, stored: [ProjectInfo]?) {
        guard let tree, let stored,
              let node = tree.projects.first(where: { node in
                  !node.isAuto && !node.isNoProject && node.sessionIds.contains { !$0.isEmpty && sessionIds.contains($0) }
              }),
              let info = stored.first(where: { $0.id == node.id && !$0.archived })
        else { return nil }
        let candidates = (info.primaryPath.map { [$0] } ?? []) + info.folders
        var folders: [String] = []
        for candidate in candidates {
            let folder = candidate.trimmingCharacters(in: .whitespacesAndNewlines)
            if !folder.isEmpty, !folders.contains(where: { Self.same($0, folder) }) { folders.append(folder) }
        }
        guard !folders.isEmpty else { return nil }
        self.init(id: info.id, name: info.name, folders: folders)
    }
}

/// The project folder a chat's Files and Changes show.
struct ProjectRoot: Equatable, Sendable {
    var project: ProjectFolders
    var folder: String

    /// The folder a chat shows once it or its project changed (`previous`: what the same chat
    /// showed). The same project keeps its folder while it still lists it, else goes to the
    /// primary; another project starts at the innermost folder holding the chat's `cwd`, else the
    /// primary; no project shows none.
    static func folder(after previous: ProjectRoot?, in project: ProjectFolders?, cwd: String?) -> String? {
        guard let project else { return nil }
        if let previous, previous.project.id == project.id {
            return project.folders.first { ProjectFolders.same($0, previous.folder) } ?? project.folders[0]
        }
        let holding = cwd.map { cwd in project.folders.filter { workspaceContains(root: $0, path: cwd) } } ?? []
        let innermost = holding.reduce(nil as String?) { best, folder -> String? in
            if let best, best.count >= folder.count { return best }
            return folder
        }
        return innermost ?? project.folders[0]
    }
}

// MARK: - Files

/// One row of the phone's file tree (Android's `FileTreeRow`): an entry at its depth, or what a
/// folder shows while it has no entries to list.
enum FileTreeRow: Identifiable, Equatable, Sendable {
    case entry(FsEntry, depth: Int)
    case loading(folder: String, depth: Int)
    /// An open folder with nothing in it.
    case empty(folder: String, depth: Int)
    case failed(folder: String, depth: Int, message: String)

    var id: String {
        switch self {
        case .entry(let entry, _): "entry:\(entry.path)"
        case .loading(let folder, _): "loading:\(folder)"
        case .empty(let folder, _): "empty:\(folder)"
        case .failed(let folder, _, _): "failed:\(folder)"
        }
    }

    var depth: Int {
        switch self {
        case .entry(_, let depth), .loading(_, let depth), .empty(_, let depth), .failed(_, let depth, _): depth
        }
    }
}

extension FilesPane {
    /// The tree as the phone lists it, top to bottom: the root folder's entries in the gateway's
    /// order, an open folder's entries under it one level deeper, and a loading, empty or failed
    /// row where a folder has no entries to list (Android's `flattenVisibleTree`). Empty until the
    /// root is known.
    func visibleRows() -> [FileTreeRow] {
        guard let root = rootPath else { return [] }
        var rows: [FileTreeRow] = []
        var listed: Set<String> = []
        appendRows(of: root, depth: 0, to: &rows, listed: &listed)
        return rows
    }

    private func appendRows(of folder: String, depth: Int, to rows: inout [FileTreeRow], listed: inout Set<String>) {
        // A folder the gateway lists inside itself shows once.
        guard listed.insert(folder).inserted else { return }
        switch listings[folder] {
        case .none, .loading?:
            rows.append(.loading(folder: folder, depth: depth))
        case .failed(let message)?:
            rows.append(.failed(folder: folder, depth: depth, message: message))
        case .loaded(let entries)?:
            if entries.isEmpty { rows.append(.empty(folder: folder, depth: depth)) }
            for entry in entries {
                rows.append(.entry(entry, depth: depth))
                if entry.isDirectory, expanded.contains(entry.path) {
                    appendRows(of: entry.path, depth: depth + 1, to: &rows, listed: &listed)
                }
            }
        }
    }
}

// MARK: - Changes

extension GitRepoStatus {
    /// "main ↑2 ↓1": the branch, and how many commits it is ahead of and behind its upstream.
    var branchSummary: String {
        var parts = [detached ? "Detached HEAD" : (branch ?? "No branch")]
        if ahead > 0 { parts.append("↑\(ahead)") }
        if behind > 0 { parts.append("↓\(behind)") }
        return parts.joined(separator: " ")
    }

    /// "1 staged · 2 unstaged · 3 untracked": the counts that are not zero, as Android's Review
    /// header says them.
    var countsSummary: String {
        let counts = [(staged, "staged"), (unstaged, "unstaged"), (untracked, "untracked"), (conflicted, "conflicted")]
        let parts = counts.filter { $0.0 > 0 }.map { "\($0.0) \($0.1)" }
        return parts.isEmpty ? "No uncommitted changes" : parts.joined(separator: " · ")
    }
}

extension ReviewFile {
    /// The status letter in words, for VoiceOver and the diff page.
    var statusName: String {
        switch status {
        case "M": "Modified"
        case "A": "Added"
        case "D": "Deleted"
        case "R": "Renamed"
        case "C": "Copied"
        case "T": "Type changed"
        case "U": "Conflicted"
        case "?", "??": "Untracked"
        default: status
        }
    }

    /// The file's own name.
    var fileName: String { path.split(separator: "/").last.map(String.init) ?? path }

    /// The folder it is in, from the top of the repository ("" for a file at the top).
    var folder: String {
        guard let slash = path.lastIndex(of: "/") else { return "" }
        return String(path[..<slash])
    }
}

extension DiffLine {
    /// The lines a file's diff page shows: its hunks and the notes about the file (a new mode, a
    /// rename, no newline at the end, lines left out), without the `diff --git`, `index`, `---` and
    /// `+++` headers the page's title already names.
    static func fileDiffRows(_ lines: [DiffLine]) -> [DiffLine] {
        lines.filter { line in
            switch line.kind {
            case .file: false
            case .meta: !["index ", "--- ", "+++ "].contains { line.text.hasPrefix($0) }
            case .hunk, .context, .added, .removed: true
            }
        }
    }

    /// How many digits the widest line number in `lines` has, for `gutter(digits:)`.
    static func gutterDigits(_ lines: [DiffLine]) -> Int {
        let widest = lines.reduce(UInt32(0)) { max($0, $1.oldLine ?? 0, $1.newLine ?? 0) }
        return String(widest).count
    }

    /// The old and new line numbers, each right-aligned in `digits` columns for a monospaced font
    /// and blank on the side a line is not on: " 9  9" for a context line, "10   " for a removed
    /// one, "   10" for an added one.
    func gutter(digits: Int) -> String {
        func column(_ number: UInt32?) -> String {
            let text = number.map(String.init) ?? ""
            return String(repeating: " ", count: max(0, digits - text.count)) + text
        }
        return column(oldLine) + " " + column(newLine)
    }

    /// The `+`, `-` or space a unified diff puts before the line; nothing before a header.
    var marker: String {
        switch kind {
        case .added: "+"
        case .removed: "-"
        case .context: " "
        case .file, .meta, .hunk: ""
        }
    }

    /// `lines` as unified diff text again, for Copy.
    static func unifiedText(_ lines: [DiffLine]) -> String {
        lines.map { $0.marker + $0.text }.joined(separator: "\n")
    }
}

// MARK: - Processes

/// A background process's output as the phone's output page shows it.
struct ProcessOutput: Equatable, Sendable {
    /// The process as `process.list` last gave it; nil when only its live stream is known.
    let process: GatewayProcess?
    /// What it printed, as plain lines (`TerminalText`).
    let lines: [String]
    let isRunning: Bool

    /// Everything it printed, for Copy.
    var text: String { lines.joined(separator: "\n") }
}

/// Terminal output as plain lines for a text view. The gateway sends what a process wrote, escape
/// sequences and all: colours and the other escape sequences go, a carriage return starts its line
/// over (so a progress bar shows its last state), a backspace takes back the character before it,
/// and the other control characters go. Tabs stay.
enum TerminalText {
    static func lines(_ raw: String) -> [String] {
        guard !raw.isEmpty else { return [] }
        let scalars = Array(raw.unicodeScalars)
        var lines: [String] = []
        var line = String.UnicodeScalarView()
        var i = 0
        while i < scalars.count {
            let scalar = scalars[i]
            switch scalar {
            case "\u{1B}":
                i = endOfEscape(scalars, from: i)
            case "\n":
                lines.append(String(line))
                line = String.UnicodeScalarView()
            case "\r":
                // `\r\n` ends the line at its `\n`; a `\r` alone writes the line again.
                let endsLine = i + 1 < scalars.count && scalars[i + 1] == "\n"
                if !endsLine { line = String.UnicodeScalarView() }
            case "\u{08}":
                if !line.isEmpty { line.removeLast() }
            case "\t":
                line.append(scalar)
            default:
                let isControl = scalar.value < 0x20 || scalar.value == 0x7F || (0x80...0x9F).contains(scalar.value)
                if !isControl { line.append(scalar) }
            }
            i += 1
        }
        lines.append(String(line))
        // Output that ends with a newline has no line after it.
        if lines.count > 1, lines.last?.isEmpty == true { lines.removeLast() }
        return lines
    }

    /// Where the escape sequence starting at `start` (an ESC) ends: a CSI (`ESC [` up to a final
    /// byte `@`…`~`), an OSC (`ESC ]` up to a BEL or `ESC \`), a character set choice (`ESC (` and
    /// one more), or `ESC` and one character. A sequence cut off by the end of the text ends there.
    private static func endOfEscape(_ scalars: [Unicode.Scalar], from start: Int) -> Int {
        var i = start + 1
        guard i < scalars.count else { return start }
        switch scalars[i] {
        case "[":
            i += 1
            while i < scalars.count, !(0x40...0x7E).contains(scalars[i].value) { i += 1 }
            return min(i, scalars.count - 1)
        case "]":
            i += 1
            while i < scalars.count {
                if scalars[i] == "\u{07}" { return i }
                if scalars[i] == "\u{1B}", i + 1 < scalars.count, scalars[i + 1] == "\\" { return i + 1 }
                i += 1
            }
            return scalars.count - 1
        case "(", ")", "*", "+":
            return min(i + 1, scalars.count - 1)
        default:
            return i
        }
    }
}

// MARK: - Other chats at work

/// Another open chat that works or waits on the owner, for the strip over a chat (Android's
/// `OtherChat`).
struct OtherChat: Identifiable, Equatable, Sendable {
    let tabId: HermesAppModel.ChatTab.ID
    let ref: SessionRef
    let title: String
    /// A request waits on the owner (an approval, a question, a password); otherwise a turn runs.
    let waiting: Bool

    var id: HermesAppModel.ChatTab.ID { tabId }
}

/// The open chats besides the one on screen that run a turn or wait on the owner, waiting ones
/// first (`HermesAppModel.chatsAtWork(besides:)`).
struct ChatsAtWork: Equatable, Sendable {
    var chats: [OtherChat] = []

    var isEmpty: Bool { chats.isEmpty }

    /// "2 other chats running · 1 waiting for you" (Android's words); nil when there are none.
    var summary: String? {
        let waiting = chats.filter(\.waiting).count
        let running = chats.count - waiting
        func others(_ count: Int) -> String { count == 1 ? "1 other chat" : "\(count) other chats" }
        switch (running, waiting) {
        case (0, 0): return nil
        case (0, _): return "\(others(waiting)) waiting for you"
        case (_, 0): return "\(others(running)) running"
        default: return "\(others(running)) running · \(waiting) waiting for you"
        }
    }
}
