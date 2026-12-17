import Foundation
import HermesCore

/// A small, line-based highlighter for the read-only file viewer. The language comes from the
/// gateway (`/api/fs/read-text` `language`, `files.py:131` `_FS_PREVIEW_LANGUAGE_BY_EXT`). The
/// rules live in the core (`core/src/workspace_rail.rs` `highlight_syntax`): keywords, strings,
/// line comments and numbers, one-line block comments, and plain lines past the first 5 000.
enum SyntaxHighlighter {
    /// `text` split into lines of tokens.
    static func highlight(_ text: String, language: String) -> [[SyntaxToken]] {
        highlightSyntax(text: text, language: language)
    }
}
