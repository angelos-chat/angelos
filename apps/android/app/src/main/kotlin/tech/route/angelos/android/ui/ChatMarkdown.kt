package tech.route.angelos.android.ui

import tech.route.angelos.android.core.MessageFileReference
import tech.route.angelos.android.core.PreviewTarget
import tech.route.angelos.android.core.classifyMessageFilePath
import java.io.ByteArrayOutputStream
import java.net.URI
import java.nio.ByteBuffer
import java.nio.charset.CodingErrorAction

internal enum class MarkdownKind { Paragraph, Heading, ListItem, Quote, Code, Table, Rule }

internal enum class TableAlign { Start, Center, End }

/** A GitHub-style pipe table: header cells, column alignments and body rows, each cell parsed inline. */
internal data class MarkdownTable(
    val header: List<List<MarkdownSpan>>,
    val aligns: List<TableAlign>,
    val rows: List<List<List<MarkdownSpan>>>,
)

internal data class MarkdownSpan(
    val text: String,
    val bold: Boolean = false,
    val italic: Boolean = false,
    val code: Boolean = false,
    val url: String? = null,
)

internal data class MarkdownBlock(
    val offset: Int,
    val kind: MarkdownKind,
    val text: String,
    val level: Int = 0,
    val marker: String? = null,
    val copyable: Boolean = false,
    val inline: List<MarkdownSpan> = emptyList(),
    val table: MarkdownTable? = null,
    /** A code block's fence info: its language as written (`python`, `sh`), or null. */
    val language: String? = null,
)

/** Keeps completed lines and blocks across append-only updates. The open block is provisional. */
internal class ChatMarkdown {
    private data class Fence(val offset: Int, val marker: String, val bodyStart: Int, val language: String? = null)
    private class OpenTable(val offset: Int, val header: List<String>, val aligns: List<TableAlign>) {
        val rows = mutableListOf<List<String>>()
    }

    private val settled = mutableListOf<MarkdownBlock>()
    private var settledSnapshot: List<MarkdownBlock> = emptyList()
    private var lineStart = 0
    private var paragraphStart: Int? = null
    private var fence: Fence? = null
    private var table: OpenTable? = null
    /** Where the line before [lineStart] began: a table's header row, once its delimiter row arrives. */
    private var previousLineStart = 0
    private var previous = ""
    private var finished = false
    private var rendered: List<MarkdownBlock> = emptyList()

    fun update(text: String, final: Boolean = false): List<MarkdownBlock> {
        if (text == previous && final == finished) return rendered
        if (finished || !text.startsWith(previous)) {
            settled.clear()
            settledSnapshot = emptyList()
            lineStart = 0
            paragraphStart = null
            fence = null
            table = null
            previousLineStart = 0
        }
        previous = text
        finished = final

        while (lineStart < text.length) {
            val newline = text.indexOf('\n', lineStart)
            if (newline == -1 && !final) break
            val lineEnd = if (newline == -1) text.length else newline
            val next = if (newline == -1) text.length else newline + 1
            consumeLine(text, text.substring(lineStart, lineEnd).removeSuffix("\r"), next)
            previousLineStart = lineStart
            lineStart = next
        }

        if (final) {
            flushTable()
            flushParagraph(text)
            fence?.let { settled += codeBlock(text, it, text.length, copyable = true) }
            fence = null
        }
        if (settledSnapshot.size != settled.size) settledSnapshot = settled.toList()
        val tail = if (final) emptyList() else preview(text)
        rendered = if (tail.isEmpty()) settledSnapshot else settledSnapshot + tail
        return rendered
    }

    private fun consumeLine(text: String, line: String, next: Int) {
        val open = fence
        if (open != null) {
            if (closesFence(line, open.marker)) {
                settled += codeBlock(text, open, lineStart, copyable = true)
                fence = null
            }
            return
        }
        table?.let { open ->
            if (isTableRow(line)) {
                open.rows += splitRow(line)
                return
            }
            flushTable()
        }
        // A delimiter row under a one-line pipe row turns that row into a table header.
        if (paragraphStart != null && previousLineStart >= paragraphStart!!) {
            val aligns = delimiterRow(line)
            val headerLine = text.substring(previousLineStart, lineStart).removeSuffix("\n").removeSuffix("\r")
            val header = if (aligns != null && headerLine.contains('|')) splitRow(headerLine) else null
            if (aligns != null && header != null && header.size == aligns.size) {
                paragraphStart?.let { start -> paragraph(text, start, previousLineStart)?.let(settled::add) }
                paragraphStart = null
                table = OpenTable(previousLineStart, header, aligns)
                return
            }
        }

        val openingMarker = openingFence(line)
        val block = lineBlock(line, lineStart)
        when {
            openingMarker != null -> {
                flushParagraph(text)
                fence = Fence(lineStart, openingMarker, next, fenceLanguage(line, openingMarker))
            }
            block != null -> {
                flushParagraph(text)
                settled += block
            }
            line.isBlank() -> flushParagraph(text)
            paragraphStart == null -> paragraphStart = lineStart
        }
    }

    private fun preview(text: String): List<MarkdownBlock> {
        val partialLine = text.substring(lineStart).removeSuffix("\r")
        table?.let { open ->
            val extra = if (isTableRow(partialLine)) listOf(splitRow(partialLine)) else emptyList()
            return listOf(tableBlock(open, open.rows + extra))
        }
        fence?.let { open ->
            val end = if (closesFence(partialLine, open.marker)) lineStart else text.length
            return listOf(codeBlock(text, open, end, copyable = false))
        }
        val openingMarker = openingFence(partialLine)
        val block = if (openingMarker == null) lineBlock(partialLine, lineStart)
        else codeBlock(text, Fence(lineStart, openingMarker, text.length, fenceLanguage(partialLine, openingMarker)), text.length, copyable = false)
        val paragraphEnd = if (block == null) text.length else lineStart
        val start = paragraphStart ?: lineStart
        return listOfNotNull(paragraph(text, start, paragraphEnd), block)
    }

    private fun tableBlock(open: OpenTable, rows: List<List<String>>): MarkdownBlock {
        val width = open.header.size
        val fit = { cells: List<String> -> (cells.take(width) + List((width - cells.size).coerceAtLeast(0)) { "" }) }
        val source = (listOf(open.header) + rows).joinToString("\n") { it.joinToString(" | ", "| ", " |") }
        return MarkdownBlock(
            open.offset, MarkdownKind.Table, source,
            table = MarkdownTable(
                header = open.header.map { inlineSpans(it) },
                aligns = open.aligns,
                rows = rows.map { row -> fit(row).map { inlineSpans(it) } },
            ),
        )
    }

    private fun flushTable() {
        table?.let { settled += tableBlock(it, it.rows.toList()) }
        table = null
    }

    private fun flushParagraph(text: String) {
        paragraphStart?.let { start -> paragraph(text, start, lineStart)?.let(settled::add) }
        paragraphStart = null
    }

    private fun paragraph(text: String, start: Int, end: Int): MarkdownBlock? =
        text.substring(start, end).trim().takeIf { it.isNotEmpty() }?.let {
            textBlock(start, MarkdownKind.Paragraph, it.replace("\r\n", "\n"))
        }

    private fun codeBlock(text: String, open: Fence, end: Int, copyable: Boolean) = MarkdownBlock(
        open.offset, MarkdownKind.Code, text.substring(open.bodyStart.coerceAtMost(end), end),
        copyable = copyable, language = open.language,
    )
}

private fun isTableRow(line: String): Boolean =
    line.isNotBlank() && line.contains('|') && openingFence(line) == null

/** Cells of a pipe row: outer pipes dropped, split on unescaped `|` outside inline code. */
private fun splitRow(line: String): List<String> {
    var body = line.trim()
    if (body.startsWith('|')) body = body.substring(1)
    if (body.endsWith('|') && !body.endsWith("\\|")) body = body.dropLast(1)
    val cells = mutableListOf<String>()
    val cell = StringBuilder()
    var inCode = false
    var index = 0
    while (index < body.length) {
        val char = body[index]
        when {
            char == '\\' && body.getOrNull(index + 1) == '|' -> { cell.append('|'); index++ }
            char == '`' -> { inCode = !inCode; cell.append(char) }
            char == '|' && !inCode -> { cells += cell.toString().trim(); cell.clear() }
            else -> cell.append(char)
        }
        index++
    }
    cells += cell.toString().trim()
    return cells
}

private val delimiterCell = Regex(":?-+:?")

/** The alignments of a delimiter row (`| --- | :-: | --: |`), or null when [line] is not one. */
private fun delimiterRow(line: String): List<TableAlign>? {
    if (!line.contains('|') && !line.contains('-')) return null
    val cells = splitRow(line)
    if (cells.isEmpty() || cells.any { !delimiterCell.matches(it) }) return null
    if (!line.contains('|') && cells.size < 2) return null
    return cells.map {
        when {
            it.startsWith(':') && it.endsWith(':') -> TableAlign.Center
            it.endsWith(':') -> TableAlign.End
            else -> TableAlign.Start
        }
    }
}

private val heading = Regex(" {0,3}(#{1,6})[ \\t]+(.*)")
private val headingEnd = Regex("[ \\t]+#+[ \\t]*$")
private val listItem = Regex("( *)([-+*]|[0-9]{1,9}[.)])[ \\t]+(.*)")
private val quote = Regex(" {0,3}>[ \\t]?(.*)")

/** A thematic break: three or more `-`, `*` or `_`, spaces between allowed. */
private val rule = Regex(" {0,3}([-*_])( *\\1){2,} *")

private fun lineBlock(line: String, offset: Int): MarkdownBlock? {
    if (rule.matches(line)) return MarkdownBlock(offset, MarkdownKind.Rule, "")
    heading.matchEntire(line)?.let { match ->
        return textBlock(
            offset, MarkdownKind.Heading, match.groupValues[2].replace(headingEnd, "").trim(),
            level = match.groupValues[1].length,
        )
    }
    listItem.matchEntire(line)?.let { match ->
        val (indent, marker, body) = match.destructured
        return textBlock(
            offset, MarkdownKind.ListItem, body, level = indent.length,
            marker = if (marker.length == 1) "•" else marker,
        )
    }
    return quote.matchEntire(line)?.let { textBlock(offset, MarkdownKind.Quote, it.groupValues[1]) }
}

private fun openingFence(line: String): String? {
    val body = line.trimStart(' ')
    if (line.length - body.length > 3) return null
    val char = body.firstOrNull() ?: return null
    if (char != '`' && char != '~') return null
    val marker = body.takeWhile { it == char }
    if (marker.length < 3 || (char == '`' && body.indexOf(char, marker.length) >= 0)) return null
    return marker
}

/** The first word of a fence's info string (```python title="x"` → `python`), or null. */
private fun fenceLanguage(line: String, marker: String): String? =
    line.trimStart(' ').drop(marker.length).trim().substringBefore(' ').substringBefore('{').trim().ifEmpty { null }

private fun closesFence(line: String, marker: String): Boolean {
    val body = line.trimStart(' ')
    return line.length - body.length <= 3 && body.startsWith(marker) &&
        body.drop(marker.length).trimEnd(' ', '\t').all { it == marker.first() }
}

private fun textBlock(offset: Int, kind: MarkdownKind, text: String, level: Int = 0, marker: String? = null) =
    MarkdownBlock(offset, kind, text, level, marker, inline = inlineSpans(text))

private data class InlineToken(val end: Int, val spans: List<MarkdownSpan>)

private const val ESCAPABLE = "!\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~"

private fun inlineSpans(text: String, depth: Int = 0): List<MarkdownSpan> {
    if (text.isEmpty()) return emptyList()
    if (depth >= 8) return listOf(MarkdownSpan(text))
    val spans = mutableListOf<MarkdownSpan>()
    val plain = StringBuilder()
    var index = 0
    while (index < text.length) {
        val char = text[index]
        if (char == '\\' && text.getOrNull(index + 1)?.let { it in ESCAPABLE } == true) {
            plain.append(text[index + 1])
            index += 2
            continue
        }
        val token = when (char) {
            '`' -> inlineCode(text, index)
            '[', '!' -> inlineLink(text, index)
            '<' -> autoLink(text, index)
            '*', '_' -> emphasis(text, index, depth)
            else -> null
        }
        if (token == null) {
            val length = if (char == '`' || char == '*' || char == '_') runLength(text, index) else 1
            plain.append(text, index, index + length)
            index += length
        } else {
            if (plain.isNotEmpty()) spans += MarkdownSpan(plain.toString())
            plain.clear()
            spans += token.spans
            index = token.end
        }
    }
    if (plain.isNotEmpty()) spans += MarkdownSpan(plain.toString())
    return spans
}

private fun runLength(text: String, start: Int): Int {
    val char = text[start]
    var end = start + 1
    while (text.getOrNull(end) == char) end++
    return end - start
}

private fun inlineCode(text: String, start: Int): InlineToken? {
    val length = runLength(text, start)
    val body = start + length
    var end = text.indexOf('`', body)
    while (end >= 0) {
        val closingLength = runLength(text, end)
        if (closingLength == length) {
            val raw = text.substring(body, end).replace('\n', ' ')
            val code = if (raw.startsWith(' ') && raw.endsWith(' ') && raw.isNotBlank()) {
                raw.substring(1, raw.length - 1)
            } else raw
            return InlineToken(end + length, listOf(MarkdownSpan(code, code = true)))
        }
        end = text.indexOf('`', end + closingLength)
    }
    return null
}

private fun emphasis(text: String, start: Int, depth: Int): InlineToken? {
    val marker = text[start]
    val length = runLength(text, start)
    if (length > 3) return null
    val body = start + length
    if (text.getOrNull(body)?.isWhitespace() != false) return null
    if (marker == '_' && text.getOrNull(start - 1)?.isLetterOrDigit() == true) return null
    val delimiters = charArrayOf(marker, '`', '[', '!', '<')
    var end = text.indexOfAny(delimiters, body)
    while (end >= 0) {
        val char = text[end]
        if (char != marker) {
            val nested = if (isEscaped(text, end)) null else when (char) {
                '`' -> inlineCode(text, end)
                '[', '!' -> inlineLink(text, end)
                else -> autoLink(text, end)
            }
            end = text.indexOfAny(delimiters, nested?.end ?: end + 1)
            continue
        }
        val closingLength = runLength(text, end)
        val after = end + closingLength
        if ((closingLength == length || closingLength == 3) &&
            end > body && !text[end - 1].isWhitespace() && !isEscaped(text, end) &&
            (marker != '_' || text.getOrNull(after)?.isLetterOrDigit() != true)
        ) {
            val inner = inlineSpans(text.substring(body, after - length), depth + 1)
            return InlineToken(after, inner.map {
                it.copy(bold = it.bold || length >= 2, italic = it.italic || length != 2)
            })
        }
        end = text.indexOfAny(delimiters, after)
    }
    return null
}

private fun isEscaped(text: String, index: Int): Boolean {
    var previous = index - 1
    while (text.getOrNull(previous) == '\\') previous--
    return (index - previous) % 2 == 0
}

private fun inlineLink(text: String, start: Int): InlineToken? {
    val image = text[start] == '!'
    val labelStart = start + if (image) 2 else 1
    if (image && text.getOrNull(start + 1) != '[') return null
    var labelEnd = labelStart
    while (labelEnd < text.length && labelEnd - labelStart < 4096) {
        if (text[labelEnd] in "[]\n") break
        labelEnd++
    }
    if (text.getOrNull(labelEnd) != ']' || text.getOrNull(labelEnd + 1) != '(') return null
    val destination = labelEnd + 2
    var depth = 0
    for (index in destination until text.length.coerceAtMost(destination + 4096)) {
        when (text[index]) {
            '(' -> depth++
            ')' -> if (depth == 0) {
                val label = text.substring(labelStart, labelEnd)
                val dest = text.substring(destination, index)
                val url = dest.trim().takeIf {
                    val target = markdownLinkDestination(it)
                    target != null && (!image || target is MarkdownDestination.PreviewFile)
                }
                return InlineToken(index + 1, listOf(MarkdownSpan(label, url = url)))
            } else depth--
        }
    }
    return null
}

private fun autoLink(text: String, start: Int): InlineToken? {
    if (!text.regionMatches(start + 1, "http://", 0, 7, ignoreCase = true) &&
        !text.regionMatches(start + 1, "https://", 0, 8, ignoreCase = true)
    ) return null
    val end = text.indexOf('>', start + 1)
    if (end < 0) return null
    val url = webUrl(text.substring(start + 1, end)) ?: return null
    return InlineToken(end + 1, listOf(MarkdownSpan(url, url = url)))
}

/** [text] when it is an `http`/`https` link with a host and no user name or password, else `null`. */
internal fun webUrl(text: String): String? {
    if (text.length > 4096 || text.any { it.isWhitespace() || it.isISOControl() || it == '\\' }) return null
    val uri = runCatching { URI(text) }.getOrNull() ?: return null
    val scheme = uri.scheme.orEmpty()
    return text.takeIf {
        (scheme.equals("http", ignoreCase = true) || scheme.equals("https", ignoreCase = true)) &&
            !uri.host.isNullOrEmpty() &&
            uri.rawUserInfo == null &&
            !uri.rawAuthority.orEmpty().contains('@')
    }
}

/** Classification of a safe Markdown link destination (D7). */
internal sealed interface MarkdownDestination {
    data class Web(val url: String) : MarkdownDestination
    data class PreviewFile(val path: String) : MarkdownDestination
    data class PreviewAddress(val target: String) : MarkdownDestination
}

private fun isLoopbackIpv4(host: String): Boolean {
    val parts = host.split('.')
    if (parts.size != 4 || parts[0] != "127") return false
    return parts.all { part ->
        part.isNotEmpty() &&
            (part.length == 1 || !part.startsWith('0')) &&
            part.all { it in '0'..'9' } &&
            part.toIntOrNull()?.let { it in 0..255 } == true
    }
}

internal fun isLoopbackWebUrl(url: String): Boolean {
    val safe = webUrl(url) ?: return false
    val host = runCatching { URI(safe).host }.getOrNull()?.trim('[', ']')?.lowercase() ?: return false
    return host == "localhost" ||
        (host.endsWith(".localhost") && host.length > ".localhost".length) ||
        host == "::1" ||
        host == "0.0.0.0" ||
        isLoopbackIpv4(host)
}

internal fun untrustedPreviewWebUrl(target: PreviewTarget): String? = when (target) {
    is PreviewTarget.Web -> target.url.takeUnless(::isLoopbackWebUrl)
    is PreviewTarget.External -> target.url.takeUnless(::isLoopbackWebUrl)
    else -> null
}

private fun decodePercentStrict(raw: String): String? {
    val bytes = raw.toByteArray(Charsets.UTF_8)
    val out = ByteArrayOutputStream(bytes.size)
    var i = 0
    while (i < bytes.size) {
        if (bytes[i] == '%'.code.toByte()) {
            if (i + 2 >= bytes.size) return null
            val hi = Character.digit(bytes[i + 1].toInt() and 0xff, 16)
            val lo = Character.digit(bytes[i + 2].toInt() and 0xff, 16)
            if (hi < 0 || lo < 0) return null
            out.write((hi shl 4) or lo)
            i += 3
        } else {
            out.write(bytes[i].toInt() and 0xff)
            i++
        }
    }
    return runCatching {
        Charsets.UTF_8.newDecoder()
            .onMalformedInput(CodingErrorAction.REPORT)
            .onUnmappableCharacter(CodingErrorAction.REPORT)
            .decode(ByteBuffer.wrap(out.toByteArray()))
            .toString()
    }.getOrNull()
}

private fun isGatewayFileLink(path: String): Boolean {
    val ref = classifyMessageFilePath(path)
    return ref == MessageFileReference.GATEWAY_ABSOLUTE || ref == MessageFileReference.GATEWAY_RELATIVE
}

/**
 * Classifies a Markdown link destination: safe `http(s)` web links, `#media:<path>`,
 * `#preview:<target>`, or safe gateway file paths (no `..`, no `file:` / `javascript:` / `data:`).
 */
internal fun markdownLinkDestination(raw: String): MarkdownDestination? {
    val trimmed = raw.trim()
    if (trimmed.isEmpty() || trimmed.length > 4096 || trimmed.any { it.isISOControl() || it == '\\' }) return null
    webUrl(trimmed)?.let { return MarkdownDestination.Web(it) }
    if (trimmed.startsWith("#media:")) {
        val decoded = decodePercentStrict(trimmed.removePrefix("#media:")) ?: return null
        return if (isGatewayFileLink(decoded)) MarkdownDestination.PreviewFile(decoded) else null
    }
    if (trimmed.startsWith("#preview:")) {
        val decoded = decodePercentStrict(trimmed.removePrefix("#preview:"))?.trim() ?: return null
        val lower = decoded.lowercase()
        if (decoded.isEmpty() ||
            lower.startsWith("file:") ||
            lower.startsWith("javascript:") ||
            lower.startsWith("data:") ||
            lower.startsWith("about:")
        ) {
            return null
        }
        return MarkdownDestination.PreviewAddress(decoded)
    }
    val lower = trimmed.lowercase()
    if (trimmed.startsWith("#") ||
        trimmed.contains("://") ||
        trimmed.any { it.isWhitespace() } ||
        lower.startsWith("file:") ||
        lower.startsWith("javascript:") ||
        lower.startsWith("data:") ||
        lower.startsWith("mailto:") ||
        lower.startsWith("tel:")
    ) {
        return null
    }
    val bare = trimmed.substringBefore('?').substringBefore('#')
    val name = bare.substringAfterLast('/')
    val dot = name.lastIndexOf('.')
    val hasExtension = dot > 0 && dot < name.length - 1 && (name.length - dot - 1) <= 10
    return if (hasExtension && isGatewayFileLink(trimmed)) {
        MarkdownDestination.PreviewFile(trimmed)
    } else {
        null
    }
}
