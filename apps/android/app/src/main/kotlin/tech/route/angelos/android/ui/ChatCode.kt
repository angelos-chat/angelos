package tech.route.angelos.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.ReadOnlyComposable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextDirection
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import tech.route.angelos.android.R
import tech.route.angelos.android.core.CodeHighlight
import tech.route.angelos.android.core.CodeLanguage
import tech.route.angelos.android.core.CodeTokenKind
import tech.route.angelos.android.core.detectCodeLanguage
import tech.route.angelos.android.core.highlightCode
import tech.route.angelos.android.designsystem.JetBrainsMonoFontFamily
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.platform.copyToClipboard
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext

/**
 * Syntax and diff tints (spec §1: unchanged; desktop `palette.rs` KEYWORD / STRING / NUMBER /
 * ADDED / REMOVED, light and dark). The design kit has no tokens for them.
 */
@Immutable
internal class ChatSyntax(val keyword: Color, val string: Color, val number: Color, val added: Color, val removed: Color) {
    companion object {
        private val Light = ChatSyntax(
            keyword = Color(0xFF7C3AED), string = Color(0xFFB91C1C), number = Color(0xFF1D4ED8),
            added = Color(0x1A15803D), removed = Color(0x18DC2626),
        )
        private val Dark = ChatSyntax(
            keyword = Color(0xFFB892E6), string = Color(0xFFE89B9B), number = Color(0xFFE2C170),
            added = Color(0x2052C597), removed = Color(0x20E87A7A),
        )

        val current: ChatSyntax
            @Composable @ReadOnlyComposable get() = if (AngelosTheme.colors.isDark) Dark else Light
    }
}

/** Highlights made while the chat is open, so a block that scrolls back does not ask the core again. */
private object HighlightCache {
    private const val CAPACITY = 64
    private val made = object : LinkedHashMap<Pair<String, CodeLanguage?>, CodeHighlight>(16, 0.75f, true) {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<Pair<String, CodeLanguage?>, CodeHighlight>) = size > CAPACITY
    }

    @Synchronized fun get(key: Pair<String, CodeLanguage?>) = made[key]

    @Synchronized fun put(key: Pair<String, CodeLanguage?>, value: CodeHighlight) {
        made[key] = value
    }
}

/**
 * [code] coloured by the core's highlighter (`highlightCode`) for the fence's [language], once it
 * is complete ([enabled]): KEYWORD, STRING and NUMBER from [ChatSyntax], comments MUTED, the rest
 * as it is. Null until it is made (off the main thread), or when there is no language.
 */
@Composable
internal fun rememberHighlight(code: String, language: String?, enabled: Boolean = true): AnnotatedString? {
    val syntax = ChatSyntax.current
    val muted = AngelosTheme.colors.muted
    val detected = remember(language) { language?.let { detectCodeLanguage("", it) } }
    if (!enabled || detected == null || code.isEmpty()) return null
    val key = code to detected
    val made by produceState(HighlightCache.get(key), key) {
        if (value == null) {
            value = withContext(Dispatchers.Default) { highlightCode(code, detected) }.also { HighlightCache.put(key, it) }
        }
    }
    val highlight = made ?: return null
    return remember(highlight, syntax, muted) { highlight.annotated(syntax, muted) }
}

/** Maps all 18 core [CodeTokenKind]s onto [ChatSyntax] and existing Mono roles (no new tokens). */
internal fun codeTokenSpanStyle(kind: CodeTokenKind, syntax: ChatSyntax, muted: Color): SpanStyle? = when (kind) {
    CodeTokenKind.KEYWORD, CodeTokenKind.VARIABLE_BUILTIN, CodeTokenKind.TAG -> SpanStyle(color = syntax.keyword)
    CodeTokenKind.STRING -> SpanStyle(color = syntax.string)
    CodeTokenKind.NUMBER, CodeTokenKind.CONSTANT, CodeTokenKind.TYPE -> SpanStyle(color = syntax.number)
    CodeTokenKind.COMMENT -> SpanStyle(color = muted)
    CodeTokenKind.HEADING, CodeTokenKind.STRONG -> SpanStyle(fontWeight = FontWeight.Bold)
    CodeTokenKind.EMPHASIS -> SpanStyle(fontStyle = FontStyle.Italic)
    CodeTokenKind.LINK -> SpanStyle(textDecoration = TextDecoration.Underline)
    CodeTokenKind.PLAIN,
    CodeTokenKind.FUNCTION,
    CodeTokenKind.OPERATOR,
    CodeTokenKind.PUNCTUATION,
    CodeTokenKind.PROPERTY,
    CodeTokenKind.ATTRIBUTE,
    -> null
}

private fun CodeHighlight.annotated(syntax: ChatSyntax, muted: Color): AnnotatedString = buildAnnotatedString {
    lines.forEachIndexed { index, line ->
        if (index > 0) append('\n')
        if (line.spans.isEmpty()) {
            append(line.text)
            return@forEachIndexed
        }
        for (span in line.spans) {
            val start = span.start.toInt().coerceIn(0, line.text.length)
            val end = span.end.toInt().coerceIn(start, line.text.length)
            val style = codeTokenSpanStyle(span.kind, syntax, muted)
            if (style == null) {
                append(line.text, start, end)
            } else {
                withStyle(style) { append(line.text, start, end) }
            }
        }
    }
}

/**
 * Copy (README §2): the copy glyph and, [labelled], the word; once pressed, a ✓ that pops and
 * "Copied" for 1.5 s, in TEXT (no SUCCESS tint). [what] names it for the screen reader.
 */
@Composable
internal fun CopyButton(
    text: String,
    what: String,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    labelled: Boolean = true,
    /** What the screen reader says before it is pressed; "Copy [what]" by default. */
    description: String? = null,
) {
    val context = LocalContext.current
    val colors = AngelosTheme.colors
    var copied by remember { mutableStateOf(false) }
    LaunchedEffect(copied) {
        if (copied) {
            delay(1_500)
            copied = false
        }
    }
    val said = when {
        copied -> stringResource(R.string.chat_copied)
        description != null -> description
        else -> stringResource(R.string.chat_copy_what, what)
    }
    val ink = when {
        !enabled -> colors.muted.copy(alpha = 0.5f)
        copied -> colors.text
        else -> colors.muted
    }
    Row(
        modifier
            .heightIn(min = 48.dp)
            .clip(RoundedCornerShape(8.dp))
            .clickable(enabled = enabled) {
                copyToClipboard(context, what, text)
                copied = true
            }
            .semantics(mergeDescendants = true) { contentDescription = said }
            .padding(horizontal = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(5.dp),
    ) {
        if (copied) {
            Icon(painterResource(R.drawable.ic_mono_check), null, Modifier.size(12.dp).popIn(true), tint = ink)
        } else {
            Icon(painterResource(R.drawable.ic_mono_copy), null, Modifier.size(13.dp), tint = ink)
        }
        if (labelled) {
            Text(
                stringResource(if (copied) R.string.chat_copied else R.string.chat_copy),
                style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Normal),
                color = ink,
                maxLines = 1,
            )
        }
    }
}

/**
 * One labelled block of a card (README §2 Tool calls, "Opened"): "Label ··· Copy", then a SURFACE_ALT
 * r10 box in JetBrains Mono, left to right in any locale, at most [maxHeight] and scrolling. A
 * [tail] block opens at its end, where a command's result is.
 */
@Composable
internal fun LabelledCodeBlock(
    label: String?,
    text: String,
    modifier: Modifier = Modifier,
    copyText: String = text,
    copyLabel: String = label.orEmpty(),
    tail: Boolean = false,
    annotated: AnnotatedString? = null,
    maxHeight: Dp = 180.dp,
    wrap: Boolean = false,
    /** Drawn under the text, a line at a time: a diff's tints. */
    lineTints: List<Color>? = null,
) {
    val colors = AngelosTheme.colors
    Column(modifier.fillMaxWidth()) {
        Row(Modifier.fillMaxWidth().padding(bottom = 1.dp), verticalAlignment = Alignment.CenterVertically) {
            Text(
                label.orEmpty(), Modifier.weight(1f),
                style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Normal),
                color = colors.muted, maxLines = 1, overflow = TextOverflow.MiddleEllipsis,
            )
            CopyButton(copyText, copyLabel, labelled = false)
        }
        // The scroll state takes its end when it learns its range, so a tail opens there.
        val vertical = rememberScrollState(if (tail) Int.MAX_VALUE else 0)
        val horizontal = rememberScrollState()
        val style = monoStyle(MaterialTheme.typography.bodySmall.copy(fontSize = 13.sp, lineHeight = 20.8.sp), colors.text)
        CompositionLocalProvider(LocalLayoutDirection provides LayoutDirection.Ltr) {
            Box(
                Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(10.dp))
                    .background(colors.surfaceAlt)
                    .heightIn(max = maxHeight)
                    .verticalScroll(vertical)
                    .then(if (wrap) Modifier else Modifier.horizontalScroll(horizontal))
                    .padding(horizontal = 12.dp, vertical = 9.dp),
            ) {
                SelectionContainer {
                    val shown = annotated ?: AnnotatedString(text)
                    if (lineTints == null) {
                        Text(shown, style = style, softWrap = wrap)
                    } else {
                        DiffLines(shown, lineTints, style)
                    }
                }
            }
        }
    }
}

/** A diff a line at a time, each on its tint, the text staying TEXT (README §2: MUTED on the tints fails AA). */
@Composable
private fun DiffLines(text: AnnotatedString, tints: List<Color>, style: TextStyle) {
    Column(Modifier.width(IntrinsicSize.Max)) {
        var start = 0
        text.text.split('\n').forEachIndexed { index, line ->
            val end = start + line.length
            val tint = tints.getOrNull(index) ?: Color.Transparent
            Text(
                text.subSequence(start, end).takeIf { it.isNotEmpty() } ?: AnnotatedString(" "),
                Modifier.fillMaxWidth().background(tint),
                style = style,
                softWrap = false,
            )
            start = end + 1
        }
    }
}

/** JetBrains Mono, always left to right: code reads the same in an Arabic interface. */
internal fun monoStyle(base: TextStyle, color: Color = Color.Unspecified) =
    base.copy(fontFamily = JetBrainsMonoFontFamily, textDirection = TextDirection.Ltr, color = color)
