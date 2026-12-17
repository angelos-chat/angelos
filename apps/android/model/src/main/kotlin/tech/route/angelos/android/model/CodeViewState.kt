package tech.route.angelos.android.model

import tech.route.angelos.android.core.CodeHighlight
import tech.route.angelos.android.core.CodeHighlightEngine
import tech.route.angelos.android.core.CodeLine
import tech.route.angelos.android.core.CodeMatch
import tech.route.angelos.android.core.CodeSpan
import tech.route.angelos.android.core.CodeTokenKind
import tech.route.angelos.android.core.DiffGutterKind
import tech.route.angelos.android.core.DiffGutterMark
import tech.route.angelos.android.core.DiffLine
import tech.route.angelos.android.core.DiffLineKind
import tech.route.angelos.android.core.ReviewFile

const val CODE_DISPLAY_LINE_CAP = 10_000
const val CODE_MAX_FIND_MATCHES = 10_000

data class DisplayLine(val text: String, val truncatedChars: Int) {
    val isTruncated: Boolean get() = truncatedChars > 0
    val tailLabel: String get() = if (isTruncated) "… $truncatedChars more chars" else ""
}

/** Caps a rendered row at [cap] UTF-16 units without splitting a surrogate pair. */
fun capDisplayLine(text: String, cap: Int = CODE_DISPLAY_LINE_CAP): DisplayLine {
    if (text.length <= cap) return DisplayLine(text, 0)
    val cut = if (cap > 0 && Character.isHighSurrogate(text[cap - 1]) && Character.isLowSurrogate(text[cap])) cap - 1 else cap
    return DisplayLine(text.substring(0, cut), text.length - cut)
}

/** Immediate plain-text lines while `highlightCode` runs off the main thread. */
fun plainCodeHighlight(text: String): CodeHighlight = CodeHighlight(
    lines = text.split('\n').map { raw ->
        val line = raw.removeSuffix("\r")
        CodeLine(line, if (line.isEmpty()) emptyList() else listOf(CodeSpan(0u, line.length.toUInt(), CodeTokenKind.PLAIN)))
    },
    engine = CodeHighlightEngine.FALLBACK,
)

/** Maps 0-based core gutter marks onto `[0, lineCount)`, dropping any past the shown lines. */
fun gutterMarksByLine(marks: List<DiffGutterMark>, lineCount: Int): Map<Int, DiffGutterKind> = buildMap {
    if (lineCount <= 0) return@buildMap
    for (mark in marks) {
        val line = mark.line.toInt()
        if (line in 0 until lineCount) put(line, mark.kind)
    }
}

/** Working-tree diff (`false`) first, staged-only (`true`) as fallback, `null` if unchanged. */
fun gutterDiffStagedChoice(files: List<ReviewFile>, relativePath: String): Boolean? {
    var hasStaged = false
    for (file in files) {
        if (file.path != relativePath) continue
        if (!file.staged) return false
        hasStaged = true
    }
    return if (hasStaged) true else null
}

fun gutterDigits(maxLine: Int): Int = maxLine.coerceAtLeast(1).toString().length.coerceAtLeast(2)

fun diffSearchText(lines: List<DiffLine>): String = lines.joinToString("\n") { it.text }

fun diffCopyText(lines: List<DiffLine>): String = lines.joinToString("\n") { line ->
    when (line.kind) {
        DiffLineKind.ADDED -> "+${line.text}"
        DiffLineKind.REMOVED -> "-${line.text}"
        DiffLineKind.CONTEXT -> " ${line.text}"
        DiffLineKind.FILE, DiffLineKind.META, DiffLineKind.HUNK -> line.text
    }
}

sealed interface GoToLineResult {
    data class Valid(val lineIndex: Int) : GoToLineResult
    data class Invalid(val message: String) : GoToLineResult
}

/** Validates a 1-based line number against `[1, max(1, lineCount)]` and returns a 0-based index. */
fun parseGoToLine(input: String, lineCount: Int): GoToLineResult {
    val maxLine = lineCount.coerceAtLeast(1)
    val parsed = input.trim().toIntOrNull() ?: return GoToLineResult.Invalid("Enter a line number (1–$maxLine).")
    return if (parsed in 1..maxLine) GoToLineResult.Valid(parsed - 1)
    else GoToLineResult.Invalid("Line must be between 1 and $maxLine.")
}

data class IndexedCodeMatch(val index: Int, val match: CodeMatch)

/** Pure viewer state for Find, Go to line, Wrap, and revision-gated async results. */
data class CodeViewState(
    val documentKey: String = "",
    val revision: Long = 0L,
    val wrap: Boolean = false,
    val findOpen: Boolean = false,
    val query: String = "",
    val caseSensitive: Boolean = false,
    val findRevision: Long = 0L,
    val findPending: Boolean = false,
    val matches: List<CodeMatch> = emptyList(),
    val matchesByLine: Map<Int, List<IndexedCodeMatch>> = emptyMap(),
    val activeMatchIndex: Int = -1,
    val gotoOpen: Boolean = false,
    val gotoInput: String = "",
    val gotoError: String? = null,
    val highlightedLine: Int? = null,
) {
    val activeMatch: CodeMatch? get() = matches.getOrNull(activeMatchIndex)
    val matchCountLabel: String
        get() = when {
            query.isEmpty() || findPending -> ""
            matches.isEmpty() -> "0/0"
            else -> "${activeMatchIndex + 1}/${if (matches.size >= CODE_MAX_FIND_MATCHES) "10,000+" else matches.size}"
        }

    fun forDocument(docKey: String, docRevision: Long): CodeViewState = when {
        docKey == documentKey && docRevision == revision -> this
        docKey != documentKey -> CodeViewState(documentKey = docKey, revision = docRevision)
        else -> resetFind(query, caseSensitive).copy(revision = docRevision, highlightedLine = null)
    }

    fun toggleWrap(): CodeViewState = copy(wrap = !wrap)
    fun openFind(): CodeViewState = copy(findOpen = true, gotoOpen = false, gotoError = null)
    fun closeFind(): CodeViewState = resetFind("", caseSensitive).copy(findOpen = false)
    fun setQuery(next: String): CodeViewState = if (next == query) this else resetFind(next, caseSensitive)
    fun toggleCaseSensitive(): CodeViewState = resetFind(query, !caseSensitive)

    /** Applies async `findInCode` results only if document, revision, and query revision still match. */
    fun applyFindResults(docKey: String, docRevision: Long, queryRevision: Long, results: List<CodeMatch>): CodeViewState {
        if (docKey != documentKey || docRevision != revision || queryRevision != findRevision) return this
        val grouped = HashMap<Int, MutableList<IndexedCodeMatch>>()
        results.forEachIndexed { i, m -> grouped.getOrPut(m.line.toInt()) { mutableListOf() }.add(IndexedCodeMatch(i, m)) }
        return copy(findPending = false, matches = results, matchesByLine = grouped, activeMatchIndex = if (results.isEmpty()) -1 else 0)
    }

    fun nextMatch(): CodeViewState = if (matches.isEmpty()) this else copy(activeMatchIndex = (activeMatchIndex + 1) % matches.size)
    fun previousMatch(): CodeViewState = if (matches.isEmpty()) this else copy(activeMatchIndex = (activeMatchIndex - 1 + matches.size) % matches.size)
    fun openGoTo(): CodeViewState = closeFind().copy(gotoOpen = true, gotoError = null)
    fun closeGoTo(): CodeViewState = copy(gotoOpen = false, gotoInput = "", gotoError = null)
    fun setGoToInput(input: String): CodeViewState = copy(gotoInput = input, gotoError = null)

    fun submitGoTo(lineCount: Int): Pair<CodeViewState, Int?> = when (val result = parseGoToLine(gotoInput, lineCount)) {
        is GoToLineResult.Valid -> closeFind().copy(gotoOpen = false, gotoError = null, highlightedLine = result.lineIndex) to result.lineIndex
        is GoToLineResult.Invalid -> copy(gotoError = result.message) to null
    }

    private fun resetFind(nextQuery: String, nextCase: Boolean): CodeViewState = copy(
        query = nextQuery, caseSensitive = nextCase, findRevision = findRevision + 1,
        findPending = nextQuery.isNotEmpty() && '\n' !in nextQuery,
        matches = emptyList(), matchesByLine = emptyMap(), activeMatchIndex = -1,
    )
}
