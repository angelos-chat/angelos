package tech.route.angelos.android.ui

import android.os.Trace
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ColorScheme
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.runtime.withFrameMillis
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.ResolvedTextDirection
import androidx.compose.ui.text.style.TextDirection
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withLink
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp
import tech.route.angelos.android.R
import tech.route.angelos.android.core.markdownTableColumnWidths
import tech.route.angelos.android.designsystem.JetBrainsMonoFontFamily
import tech.route.angelos.android.designsystem.LocalReduceMotion
import tech.route.angelos.android.designsystem.Motion
import tech.route.angelos.android.designsystem.AngelosTheme
import kotlin.math.roundToInt

/**
 * Finished replies parsed once per open chat. A lazy item forgets its state when it scrolls off,
 * so without this a long thread parses each reply again on the way back. Main thread only.
 */
internal class MarkdownCache(private val capacity: Int = 128) {
    private val finished = object : LinkedHashMap<String, List<MarkdownBlock>>(16, 0.75f, true) {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, List<MarkdownBlock>>) = size > capacity
    }

    fun blocks(text: String): List<MarkdownBlock> = finished.getOrPut(text) { ChatMarkdown().parse(text, final = true) }

}

internal val LocalMarkdownCache = staticCompositionLocalOf<MarkdownCache?> { null }

private fun ChatMarkdown.parse(text: String, final: Boolean): List<MarkdownBlock> {
    Trace.beginSection("md.parse")
    try {
        return update(text, final)
    } finally {
        Trace.endSection()
    }
}

@Composable
internal fun ChatMarkdownReply(
    text: String,
    streaming: Boolean,
    /** The reply's first text came while this was on screen (after its reasoning): it fades in too. */
    fadeFirst: Boolean = false,
) {
    val cache = LocalMarkdownCache.current
    val markdown = remember { ChatMarkdown() }
    val blocks = remember(text, streaming) {
        if (!streaming && cache != null) cache.blocks(text) else markdown.parse(text, final = !streaming)
    }
    // Streamed text fades in as it comes (spec §7.7). The blocks on screen when the reply first
    // draws are shown as they are; a block that comes later fades in whole.
    val reveal = streaming && !LocalReduceMotion.current
    val drawnOnce = remember { booleanArrayOf(fadeFirst) }
    val animateNewBlocks = drawnOnce[0]
    SideEffect { drawnOnce[0] = true }
    SelectionContainer {
        // README §2 Assistant reply: paragraph gap 10.
        Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
            blocks.forEachIndexed { index, block ->
                // The caret ends the text while it streams; after a table or code block, on its own line.
                val last = streaming && index == blocks.lastIndex
                key(block.offset) { MarkdownBlockView(block, reveal, animateNewBlocks, caret = last && block.kind.takesInlineCaret) }
                if (last && !block.kind.takesInlineCaret) StreamCaret()
            }
            if (streaming && blocks.isEmpty()) StreamCaret()
        }
    }
}

private val MarkdownKind.takesInlineCaret: Boolean
    get() = this == MarkdownKind.Paragraph || this == MarkdownKind.Heading || this == MarkdownKind.ListItem ||
        this == MarkdownKind.Quote

/**
 * The block caret that ends streaming text (README §1 Motion): 8 × 1 em, TEXT at .8, blinking once a
 * second in two steps; still under reduce motion.
 */
@Composable
private fun StreamCaret(modifier: Modifier = Modifier.size(width = 8.dp, height = 18.dp)) {
    val reduce = LocalReduceMotion.current
    val blink = if (reduce) {
        null
    } else {
        rememberInfiniteTransition(label = "caret").animateFloat(
            0f, 1f, infiniteRepeatable(tween(1_000, easing = LinearEasing)), label = "blink",
        )
    }
    val color = AngelosTheme.colors.text.copy(alpha = 0.8f)
    Box(
        modifier
            // Read while drawing, so a blink never recomposes the reply.
            .graphicsLayer { alpha = if (blink == null || blink.value < 0.5f) 1f else 0f }
            .background(color, RoundedCornerShape(2.dp))
            .testTag("stream-caret"),
    )
}

/**
 * The caret drawn just past the end of a streaming block's text (so the text itself, what is read
 * out and copied, stays as it is): 8 wide, a line's text height, TEXT at .8, blinking once a second
 * in two steps; still under reduce motion. [layout] is the block's latest text layout.
 */
@Composable
private fun Modifier.endCaret(layout: Array<TextLayoutResult?>): Modifier {
    val reduce = LocalReduceMotion.current
    val blink = if (reduce) {
        null
    } else {
        rememberInfiniteTransition(label = "caret").animateFloat(
            0f, 1f, infiniteRepeatable(tween(1_000, easing = LinearEasing)), label = "blink",
        )
    }
    val color = AngelosTheme.colors.text.copy(alpha = 0.8f)
    return drawWithContent {
        drawContent()
        val text = layout[0] ?: return@drawWithContent
        if (blink != null && blink.value >= 0.5f) return@drawWithContent
        val end = text.layoutInput.text.length
        val cursor = text.getCursorRect(end)
        val rtl = end > 0 && text.getBidiRunDirection(end - 1) == ResolvedTextDirection.Rtl
        val width = 8.dp.toPx()
        val gap = 3.dp.toPx()
        val line = text.getLineForOffset(end)
        val height = (text.getLineBottom(line) - text.getLineTop(line)).coerceAtMost(text.layoutInput.style.fontSize.toPx() * 1.2f)
        val top = text.getLineBottom(line) - height - (text.getLineBottom(line) - text.getLineBaseline(line)) / 2
        val x = if (rtl) cursor.left - gap - width else cursor.right + gap
        drawRoundRect(color, Offset(x, top), Size(width, height), CornerRadius(2.dp.toPx()))
    }
}

@Composable
private fun MarkdownBlockView(block: MarkdownBlock, reveal: Boolean = false, animateNew: Boolean = false, caret: Boolean = false) {
    when (block.kind) {
        MarkdownKind.Code -> {
            MarkdownCodeBlock(block)
            return
        }
        MarkdownKind.Table -> {
            MarkdownTableView(block.table ?: return)
            return
        }
        MarkdownKind.Rule -> {
            HorizontalDivider(
                Modifier.padding(vertical = 4.dp).testTag("markdown-rule"),
                thickness = 1.dp,
                color = AngelosTheme.colors.border,
            )
            return
        }
        else -> Unit
    }
    val typography = MaterialTheme.typography
    val colors = MaterialTheme.colorScheme
    val mono = AngelosTheme.colors
    val onOpenLink = LocalTimelineActions.current.onOpenLink
    val codeFill = mono.code
    val inline = remember(block, colors, codeFill, onOpenLink) {
        styledSpans(block.inline, colors, onOpenLink, codeFill = codeFill)
    }
    val style = when (block.kind) {
        // README §1: H1 titleLarge 19, H2 titleMedium 16, H3 bodyLarge SemiBold.
        MarkdownKind.Heading -> when (block.level) {
            1 -> typography.titleLarge
            2 -> typography.titleMedium
            else -> typography.bodyLarge.copy(fontWeight = FontWeight.SemiBold)
        }
        MarkdownKind.Quote -> typography.bodyLarge.copy(color = mono.muted)
        else -> typography.bodyLarge
    }
    // Covered with the window behind it: replies have no fill.
    val fade = if (reveal) streamedFade(inline.length, animateNew, mono.window) else null
    val caretLayout = remember { arrayOfNulls<TextLayoutResult>(1) }
    val faded = (fade?.modifier ?: Modifier).then(if (caret) Modifier.endCaret(caretLayout) else Modifier)
    val onLayout: (TextLayoutResult) -> Unit = { result ->
        fade?.onLayout?.invoke(result)
        caretLayout[0] = result
    }
    when (block.kind) {
        MarkdownKind.Heading -> Text(
            inline,
            modifier = Modifier.padding(top = 2.dp).semantics { heading() }.then(faded),
            onTextLayout = onLayout,
            style = style,
        )
        MarkdownKind.ListItem -> {
            // The marker hangs in its own 20 dp column, MUTED and tabular; 20 dp per nesting level.
            Row(Modifier.padding(start = (listDepth(block.level) * 20).dp).testTag("markdown-list-item")) {
                Text(
                    block.marker.orEmpty(),
                    Modifier.widthIn(min = 20.dp).padding(end = 4.dp).testTag("markdown-list-marker"),
                    style = style.copy(color = mono.muted, fontFeatureSettings = "tnum"),
                    maxLines = 1,
                )
                Text(inline, Modifier.weight(1f).then(faded), style = style, onTextLayout = onLayout)
            }
        }
        MarkdownKind.Quote -> {
            // A 3 dp ACCENT_LINE bar at the leading edge, 12 in, MUTED words, no fill.
            val bar = mono.accentLine
            val rtl = LocalLayoutDirection.current == LayoutDirection.Rtl
            Text(
                inline,
                modifier = Modifier
                    .fillMaxWidth()
                    .drawBehind {
                        val width = 3.dp.toPx()
                        drawRect(bar, Offset(if (rtl) size.width - width else 0f, 0f), Size(width, size.height))
                    }
                    .padding(start = 15.dp)
                    .testTag("markdown-quote")
                    .then(faded),
                style = style,
                onTextLayout = onLayout,
                )
        }
        else -> Text(inline, faded, style = style, onTextLayout = onLayout)
    }
}

/** How deep a list item sits from its indent: two spaces a level, at most four. */
private fun listDepth(indent: Int): Int = ((indent + 1) / 2).coerceAtMost(4)
/** A block's fade: the modifier that draws it and the text layout it needs. */
private class StreamedFade(val modifier: Modifier, val onLayout: (TextLayoutResult) -> Unit)

/**
 * Fades in the text a streaming block gains, chunk by chunk ([StreamReveal]), by covering each
 * new chunk with the [cover] colour behind it, clearing over [Motion.WORD_MS]. Drawn only: the
 * text is laid out once per chunk, as before, and a frame of the fade never recomposes it.
 */
@Composable
private fun streamedFade(length: Int, animateInitial: Boolean, cover: Color): StreamedFade {
    val reveal = remember { StreamReveal(length, animateInitial) }
    reveal.update(length)
    val layout = remember { arrayOfNulls<TextLayoutResult>(1) }
    var frame by remember { mutableLongStateOf(0L) }
    LaunchedEffect(length) {
        do {
            val time = withFrameMillis { it }
            val fading = reveal.advance(time)
            frame = time
        } while (fading)
    }
    val modifier = Modifier.drawWithContent {
        drawContent()
        val text = layout[0] ?: return@drawWithContent
        val time = frame
        for (chunk in reveal.chunks) {
            val end = minOf(chunk.end, text.layoutInput.text.length)
            if (chunk.start >= end) continue
            val hidden = 1f - reveal.opacity(chunk, time)
            if (hidden > 0f) drawPath(text.getPathForRange(chunk.start, end), cover.copy(alpha = cover.alpha * hidden))
        }
    }
    return StreamedFade(modifier) { layout[0] = it }
}

/**
 * A fenced code block (README §2): SURFACE_ALT in a BORDER r12 frame; a header with the language
 * (caption MUTED, "text" when none) and Copy, no divider; the code in JetBrains Mono 13.5 / 20,
 * highlighted by the core once the block is complete, always left to right, at most 240 tall and
 * scrolling both ways.
 */
@Composable
private fun MarkdownCodeBlock(block: MarkdownBlock) {
    val colors = AngelosTheme.colors
    val code = block.text.removeSuffix("\n").removeSuffix("\r")
    val highlighted = rememberHighlight(code, block.language, enabled = block.copyable)
    Surface(
        modifier = Modifier.fillMaxWidth().testTag("markdown-code"),
        shape = RoundedCornerShape(12.dp),
        color = colors.surfaceAlt,
        border = BorderStroke(1.dp, colors.border),
    ) {
        CompositionLocalProvider(LocalLayoutDirection provides LayoutDirection.Ltr) {
            Column {
                Row(
                    Modifier.fillMaxWidth().padding(start = 12.dp, end = 2.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        block.language ?: stringResource(R.string.chat_code_plain),
                        Modifier.weight(1f).testTag("markdown-code-language"),
                        style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Normal),
                        color = colors.muted,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    CopyButton(block.text, "code", enabled = block.copyable, description = stringResource(R.string.chat_copy_code))
                }
                Box(
                    Modifier
                        .fillMaxWidth()
                        .heightIn(max = 240.dp)
                        .verticalScroll(rememberScrollState())
                        .horizontalScroll(rememberScrollState())
                        .padding(start = 12.dp, end = 12.dp, top = 2.dp, bottom = 12.dp),
                ) {
                    Text(
                        highlighted ?: AnnotatedString(code),
                        style = MaterialTheme.typography.bodyMedium.copy(
                            fontFamily = JetBrainsMonoFontFamily,
                            fontSize = 13.5.sp,
                            lineHeight = 20.sp,
                            textDirection = TextDirection.Ltr,
                            color = colors.text,
                        ),
                        softWrap = false,
                    )
                }
            }
        }
    }
}
/**
 * A run of parsed spans as styled text. A tap on a link calls [onOpenLink], which opens it or asks
 * first ([TimelineActions.onOpenLink]); it never opens on its own.
 */
internal fun styledSpans(
    spans: List<MarkdownSpan>,
    colors: ColorScheme,
    onOpenLink: (String) -> Unit,
    prefix: String? = null,
    /** Inline code's fill: the CODE token. */
    codeFill: Color = colors.surfaceContainerHighest,
): AnnotatedString = buildAnnotatedString {
    if (prefix != null) append(prefix)
    for (span in spans) {
        val style = SpanStyle(
            fontWeight = if (span.bold) FontWeight.SemiBold else null,
            fontStyle = if (span.italic) FontStyle.Italic else null,
            fontFamily = if (span.code) JetBrainsMonoFontFamily else null,
            // README §1: inline code at .86 em on CODE.
            fontSize = if (span.code) 0.86.em else TextUnit.Unspecified,
            color = if (span.code && span.url == null) colors.onSurface else Color.Unspecified,
            background = if (span.code) codeFill else Color.Unspecified,
        )
        withStyle(style) {
            val url = span.url
            if (url == null) {
                append(span.text)
            } else {
                withLink(LinkAnnotation.Url(
                    url,
                    // No accent hue in Mono: a link is the text's colour, underlined (spec §7.10).
                    TextLinkStyles(style = SpanStyle(
                        color = colors.onSurface,
                        textDecoration = TextDecoration.Underline,
                    )),
                ) {
                    // Only validated HTTP(S) or Preview file/address destinations reach the tap.
                    if (markdownLinkDestination(url) != null) onOpenLink(url)
                }) { append(span.text) }
            }
        }
    }
}

/**
 * A pipe table (README §2): a BORDER r12 frame, the header row on SURFACE_ALT in SemiBold, rules
 * between rows only, cells 7 × 12, aligned as the delimiter row says (numbers right, tabular).
 * Column widths use CSS `table-layout: auto` via core's `markdownTableColumnWidths`: narrow tables
 * grow to fill the reply column, wide tables wrap cells onto multiple lines without scrolling, and
 * tables with too many columns to fit their minimum widths fall back to horizontal scrolling inside
 * the frame.
 */
@Composable
private fun MarkdownTableView(table: MarkdownTable) {
    val columns = table.header.size
    if (columns == 0) return
    val colors = MaterialTheme.colorScheme
    val mono = AngelosTheme.colors
    val typography = MaterialTheme.typography
    val onOpenLink = LocalTimelineActions.current.onOpenLink
    val codeFill = mono.code
    val cells = remember(table, colors, codeFill, onOpenLink) {
        (listOf(table.header) + table.rows).map { row ->
            row.map { styledSpans(it, colors, onOpenLink, codeFill = codeFill) }
        }
    }
    val geometry = remember { TableGeometry() }
    val rule = mono.border
    val headerFill = mono.surfaceAlt
    val shape = RoundedCornerShape(12.dp)
    var needsScroll by remember { mutableStateOf(false) }
    val scrollState = rememberScrollState()

    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val availablePx = if (constraints.hasBoundedWidth) constraints.maxWidth else 0
        val frameModifier = Modifier
            .clip(shape)
            .border(1.dp, rule, shape)
            // Never scroll under an unbounded width (Compose throws for an infinite scroll axis).
            .then(if (needsScroll && availablePx > 0) Modifier.horizontalScroll(scrollState) else Modifier)
            .testTag("markdown-table")

        Box(frameModifier) {
            Layout(
                content = {
                    cells.forEachIndexed { r, row ->
                        row.forEachIndexed { c, text ->
                            Text(
                                text,
                                style = typography.bodyMedium.copy(
                                    fontWeight = if (r == 0) FontWeight.SemiBold else null,
                                    fontFeatureSettings = "tnum",
                                ),
                                textAlign = when (table.aligns.getOrNull(c)) {
                                    TableAlign.Center -> TextAlign.Center
                                    TableAlign.End -> TextAlign.End
                                    else -> TextAlign.Start
                                },
                                softWrap = true,
                                modifier = Modifier.padding(horizontal = 12.dp, vertical = 7.dp),
                            )
                        }
                    }
                },
                modifier = Modifier.drawBehind {
                    val g = geometry
                    if (g.rowBottoms.isEmpty()) return@drawBehind
                    drawRect(headerFill, size = Size(g.width.toFloat(), g.rowBottoms[0].toFloat()))
                    for (bottom in g.rowBottoms.dropLast(1)) {
                        drawLine(rule, Offset(0f, bottom.toFloat()), Offset(g.width.toFloat(), bottom.toFloat()), strokeWidth = 1.dp.toPx())
                    }
                },
            ) { measurables, measureConstraints ->
                val minPx = IntArray(columns)
                val maxPx = IntArray(columns)
                measurables.forEachIndexed { i, m ->
                    val c = i % columns
                    minPx[c] = maxOf(minPx[c], m.minIntrinsicWidth(Constraints.Infinity))
                    maxPx[c] = maxOf(maxPx[c], m.maxIntrinsicWidth(Constraints.Infinity))
                }
                val densityD = density.toDouble()
                val availableDp = if (availablePx > 0) availablePx / densityD else 0.0
                val layoutWidths = markdownTableColumnWidths(
                    min = minPx.map { it / densityD },
                    max = maxPx.map { it / densityD },
                    available = availableDp,
                )
                if (needsScroll != layoutWidths.scrolls) {
                    needsScroll = layoutWidths.scrolls
                }
                val widths = if (!layoutWidths.scrolls && availablePx > 0) {
                    var cum = 0.0
                    var prevPx = 0
                    IntArray(columns) { c ->
                        cum += layoutWidths.widths[c]
                        val nextPx = if (c == columns - 1) {
                            availablePx
                        } else {
                            (cum * densityD).roundToInt().coerceIn(prevPx, availablePx)
                        }
                        val w = (nextPx - prevPx).coerceAtLeast(0)
                        prevPx = nextPx
                        w
                    }
                } else {
                    IntArray(columns) { (layoutWidths.widths[it] * densityD).roundToInt().coerceAtLeast(0) }
                }
                val placeables = measurables.mapIndexed { i, m ->
                    val w = widths[i % columns]
                    m.measure(Constraints(minWidth = w, maxWidth = w))
                }
                val rows = placeables.chunked(columns)
                val heights = rows.map { row -> row.maxOf { it.height } }
                val width = widths.sum()
                val height = heights.sum()
                geometry.width = width
                geometry.columnRights = widths.toList().runningReduce(Int::plus)
                geometry.rowBottoms = heights.runningReduce(Int::plus)
                // Before the scroll modifier attaches (first pass of a scrolling table), report at
                // most the bounded width so Compose doesn't centre the oversized content; the
                // overflow is clipped by the frame, and the next pass measures under the scroll.
                val layoutWidth = if (measureConstraints.hasBoundedWidth) {
                    width.coerceAtMost(measureConstraints.maxWidth)
                } else {
                    width
                }
                layout(layoutWidth, height) {
                    var y = 0
                    rows.forEachIndexed { r, row ->
                        var x = 0
                        row.forEachIndexed { c, placeable ->
                            placeable.placeRelative(x, y)
                            x += widths[c]
                        }
                        y += heights[r]
                    }
                }
            }
        }
    }
}

/** Where the last layout put the rules; read only while drawing that layout. */
private class TableGeometry {
    var width = 0
    var columnRights: List<Int> = emptyList()
    var rowBottoms: List<Int> = emptyList()
}
