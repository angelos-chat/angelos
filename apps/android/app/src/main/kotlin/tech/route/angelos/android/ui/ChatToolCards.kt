package tech.route.angelos.android.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.ReadOnlyComposable
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import tech.route.angelos.android.R
import tech.route.angelos.android.core.DurationStyle
import tech.route.angelos.android.core.TodoItem
import tech.route.angelos.android.core.ToolCallState
import tech.route.angelos.android.core.ToolKind
import tech.route.angelos.android.core.ToolPresentation
import tech.route.angelos.android.core.ToolRunHeader
import tech.route.angelos.android.core.ToolRunState
import tech.route.angelos.android.core.toolPresentation
import tech.route.angelos.android.designsystem.PulseDot
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.designsystem.generated.MonoTokens
import tech.route.angelos.android.model.ChatMessage
import tech.route.angelos.android.model.ToolCall
import tech.route.angelos.android.model.ToolCallGroup
import tech.route.angelos.android.model.ToolDisplay
import tech.route.angelos.android.model.state
import java.text.NumberFormat
import kotlin.math.roundToInt
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/**
 * The core's presentations of the open chat's tool calls, kept while it is open: a lazy row
 * forgets its state when it scrolls off, and a run's calls are presented again whenever one of
 * them changes. Made off the main thread; main thread only otherwise.
 */
internal class ToolPresentationCache(private val capacity: Int = 256) {
    private data class Key(
        val name: String,
        val arguments: String,
        val context: String?,
        val output: String?,
        val running: Boolean,
    )

    private val made = object : LinkedHashMap<Key, ToolPresentation>(16, 0.75f, true) {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<Key, ToolPresentation>) = size > capacity
    }

    private fun key(tool: ToolCall) =
        Key(tool.name, tool.arguments, tool.context, tool.output, tool.status == ToolCall.Status.Running)

    /** What is already made, by call id. */
    fun peek(tools: List<ToolCall>): Map<String, ToolPresentation> = buildMap {
        for (tool in tools) made[key(tool)]?.let { put(tool.id, it) }
    }

    suspend fun presentations(tools: List<ToolCall>): Map<String, ToolPresentation> {
        val keys = tools.associate { it.id to key(it) }
        val missing = keys.values.filterNot(made::containsKey).distinct()
        val fresh = if (missing.isEmpty()) emptyMap() else withContext(Dispatchers.Default) {
            missing.associateWith { toolPresentation(it.name, it.arguments, it.context, it.output, it.running) }
        }
        made.putAll(fresh)
        return buildMap { for ((id, key) in keys) (fresh[key] ?: made[key])?.let { put(id, it) } }
    }
}

internal val LocalToolPresentationCache = staticCompositionLocalOf<ToolPresentationCache?> { null }

@Composable
private fun rememberPresentations(tools: List<ToolCall>): Map<String, ToolPresentation> {
    val cache = LocalToolPresentationCache.current ?: remember { ToolPresentationCache() }
    return produceState(remember { cache.peek(tools) }, tools) { value = cache.presentations(tools) }.value
}

/** Which of a run's rows are open. One object per run, so a call opened alone stays open as the run grows. */
@Stable
internal class ToolExpansion(group: Boolean = false, open: Collection<String> = emptyList()) {
    var group by mutableStateOf(group)
    private val open = mutableStateMapOf<String, Boolean>().apply { open.forEach { put(it, true) } }

    fun isOpen(id: String) = open[id] == true

    fun toggle(id: String) {
        if (open.remove(id) == null) open[id] = true
    }

    /** A lone call: the run opens with it, so a second call joining it does not fold it away. */
    fun toggleSingle(id: String) {
        toggle(id)
        group = isOpen(id)
    }

    companion object {
        val Saver = listSaver<ToolExpansion, String>(
            save = { listOf(it.group.toString()) + it.open.keys },
            restore = { ToolExpansion(it.first().toBoolean(), it.drop(1)) },
        )
    }
}

/**
 * A run of tool calls as one card (README §2 Tool calls, owner decision: grouped runs): the header
 * names the step running now (else the last), "N steps", then the run's state (core rule R3); folded,
 * that step's progress line, else its command or preview. Open, every step is a row of the same
 * card. A run of one is that call's own card. [turnIsRunning] marks the run the live turn ends on.
 */
@Composable
internal fun ToolGroupCard(
    group: ToolCallGroup,
    trailingStatusLine: String? = null,
    turnIsRunning: Boolean = false,
    onOpenProcesses: () -> Unit = {},
) {
    val expansion = rememberSaveable(saver = ToolExpansion.Saver) { ToolExpansion() }
    val views = rememberPresentations(group.tools)
    val states = group.tools.map { it.state(views[it.id]?.exitCode, views[it.id]?.errorText) }
    val header = remember(group, states, turnIsRunning) { group.header(states, turnIsRunning) }
    val single = group.single
    if (single != null) {
        ToolCallCard(
            tool = single,
            view = views[single.id],
            state = if (header.state == ToolRunState.RUNNING) ToolCallState.RUNNING else states.single(),
            expanded = expansion.isOpen(single.id),
            onToggle = { expansion.toggleSingle(single.id) },
            trailingStatusLine = trailingStatusLine,
            onOpenProcesses = onOpenProcesses,
        )
        return
    }
    val lead = group.tools[header.lead.toInt().coerceIn(0, group.tools.lastIndex)]
    val leadView = views[lead.id]
    val activeStatus = trailingStatusLine?.trim()?.takeIf { it.isNotEmpty() && !group.isRunning }
    val folded = !expansion.group
    ToolSurface(Modifier.testTag("tool-group")) {
        Column {
            ToolHeader(
                expanded = expansion.group,
                onToggle = { expansion.group = !expansion.group },
                glyph = toolGlyph(lead, leadView),
                title = activeStatus ?: toolTitle(lead, leadView),
                tag = pluralStringResource(R.plurals.chat_tool_steps, group.count, group.count),
                state = { RunState(header, group, finishedHere = rememberFinishedHere(header.state)) },
                sub = when {
                    !folded -> null
                    lead.status == ToolCall.Status.Running && !lead.progressMessage.isNullOrBlank() -> SubLine.Caption(lead.progressMessage!!)
                    else -> rememberPreview(lead, leadView)?.let { SubLine.Preview(it) }
                },
            )
            AnimatedVisibility(expansion.group, enter = springExpand(), exit = springCollapse()) {
                Column {
                    var number = 0
                    group.steps.forEachIndexed { index, step ->
                        // Rules between steps, the ones after the first indented (README §2 "Run").
                        HorizontalDivider(
                            Modifier.padding(start = if (index == 0) 0.dp else 13.dp),
                            color = AngelosTheme.colors.border,
                        )
                        when (step) {
                            is ToolCall -> key(step.id) {
                                number++
                                ToolCallCard(
                                    tool = step,
                                    view = views[step.id],
                                    state = states[group.tools.indexOf(step)],
                                    expanded = expansion.isOpen(step.id),
                                    onToggle = { expansion.toggle(step.id) },
                                    stepNumber = number,
                                    onOpenProcesses = onOpenProcesses,
                                )
                            }
                            is ChatMessage -> key(step.id) {
                                ReasoningDisclosure(
                                    text = step.reasoning.orEmpty(),
                                    streaming = false,
                                    expanded = expansion.isOpen(step.id),
                                    onToggle = { expansion.toggle(step.id) },
                                    modifier = Modifier.padding(start = 14.dp, end = 13.dp).testTag("tool-step-thought"),
                                )
                            }
                            else -> Unit
                        }
                    }
                }
            }
        }
    }
}

/**
 * One tool call (README §2 Tool calls): a header (glyph, title, tag, state and time) and, open, its
 * labelled blocks: the error first, the to-dos, the command or code, the arguments, the changes, the
 * output, standard error, the background process. A [stepNumber] makes it a row of a run.
 */
@Composable
internal fun ToolCallCard(
    tool: ToolCall,
    view: ToolPresentation?,
    state: ToolCallState,
    expanded: Boolean,
    onToggle: () -> Unit,
    trailingStatusLine: String? = null,
    stepNumber: Int? = null,
    onOpenProcesses: () -> Unit = {},
) {
    val running = tool.status == ToolCall.Status.Running
    val finishedHere = rememberFinishedHere(state)
    val content = @Composable {
        Column {
            ToolHeader(
                expanded = expanded,
                onToggle = onToggle,
                glyph = toolGlyph(tool, view),
                title = toolTitle(tool, view),
                tag = if (view?.backgroundProcessId != null) stringResource(R.string.chat_tool_background) else null,
                stepNumber = stepNumber,
                state = { CallState(tool, view, state, finishedHere) },
                sub = when {
                    running && !tool.progressMessage.isNullOrBlank() -> SubLine.Caption(tool.progressMessage!!)
                    !running && !trailingStatusLine.isNullOrBlank() -> SubLine.Caption(trailingStatusLine.trim())
                    expanded -> null
                    stepNumber != null -> null
                    else -> rememberPreview(tool, view)?.let { SubLine.Preview(it) }
                },
            )
            AnimatedVisibility(expanded, enter = springExpand(), exit = springCollapse()) {
                ToolDetails(tool, view, state, onOpenProcesses)
            }
        }
    }
    if (stepNumber == null) {
        ToolSurface(Modifier.testTag("tool-card"), content = content)
    } else {
        // A step is a row of its run's card: an open one is set off with HOVER, and a failed one
        // keeps a 2 dp WARNING bar at its leading edge.
        val warning = AngelosTheme.colors.warning
        val hover = AngelosTheme.colors.hover
        val rtl = LocalLayoutDirection.current == LayoutDirection.Rtl
        Box(
            Modifier
                .fillMaxWidth()
                .testTag("tool-step")
                .drawBehind {
                    if (expanded) drawRect(hover)
                    if (state == ToolCallState.FAILED) {
                        val width = 2.dp.toPx()
                        drawRect(warning.copy(alpha = 0.7f), Offset(if (rtl) size.width - width else 0f, 0f), Size(width, size.height))
                    }
                },
        ) { content() }
    }
}

@Composable
private fun ToolSurface(modifier: Modifier = Modifier, content: @Composable () -> Unit) {
    val colors = AngelosTheme.colors
    Surface(
        modifier = modifier.fillMaxWidth(),
        shape = RoundedCornerShape(MonoTokens.TOOL_CARD_RADIUS.dp),
        color = colors.surface,
        border = BorderStroke(1.dp, colors.border),
        content = content,
    )
}

/** What a header shows under its title: a progress line (caption) or a command / preview (JBM caption). */
private sealed interface SubLine {
    val text: String

    data class Caption(override val text: String) : SubLine
    data class Preview(override val text: String) : SubLine
}

/**
 * The tappable header of a card or step (README §2): at least 48 dp, [stepNumber] in an 18 circle,
 * the kind's glyph in MUTED, the title in JetBrains Mono (left to right in any locale), an optional
 * [tag] pill, the [state] and a FAINT chevron. Wraps rather than squeezing the title away at large
 * text sizes.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun ToolHeader(
    expanded: Boolean,
    onToggle: () -> Unit,
    glyph: Int,
    title: String,
    tag: String?,
    state: @Composable () -> Unit,
    sub: SubLine?,
    stepNumber: Int? = null,
) {
    val colors = AngelosTheme.colors
    val typography = MaterialTheme.typography
    val openState = stringResource(if (expanded) R.string.chat_section_expanded else R.string.chat_section_collapsed)
    val rtl = LocalLayoutDirection.current == LayoutDirection.Rtl
    Column(
        Modifier
            .fillMaxWidth()
            .heightIn(min = if (stepNumber != null) 44.dp else 48.dp)
            .clickable(onClick = onToggle)
            .semantics(mergeDescendants = true) { stateDescription = openState }
            .padding(horizontal = 14.dp, vertical = if (stepNumber != null) 7.dp else 10.dp),
        verticalArrangement = Arrangement.Center,
    ) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(9.dp)) {
            if (stepNumber != null) {
                Box(
                    Modifier.size(18.dp).background(colors.surfaceAlt, CircleShape),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        "$stepNumber",
                        style = typography.labelSmall.copy(fontSize = 10.5.sp, lineHeight = 12.sp, fontFeatureSettings = "tnum"),
                        fontWeight = FontWeight.SemiBold,
                        color = colors.muted,
                    )
                }
            }
            Icon(painterResource(glyph), null, Modifier.size(15.dp), tint = colors.muted)
            FlowRow(
                Modifier.weight(1f),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalArrangement = Arrangement.spacedBy(2.dp),
                itemVerticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    title,
                    Modifier.weight(1f, fill = false).testTag("tool-title"),
                    style = monoStyle(typography.labelLarge.copy(fontSize = 13.sp, fontWeight = FontWeight.Normal))
                        .copy(textAlign = if (rtl) TextAlign.Right else TextAlign.Left),
                    color = colors.text,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                if (tag != null) Tag(tag)
                state()
            }
            Chevron(expanded, size = 18.dp, tint = colors.faint)
        }
        if (sub != null) {
            val caption = typography.labelMedium.copy(fontWeight = FontWeight.Normal)
            Text(
                sub.text,
                Modifier
                    .padding(start = (if (stepNumber != null) 27 else 0).dp + 24.dp, top = 2.dp)
                    .testTag(if (sub is SubLine.Preview) "tool-preview" else "tool-caption"),
                style = if (sub is SubLine.Preview) {
                    monoStyle(caption).copy(textAlign = if (rtl) TextAlign.Right else TextAlign.Left)
                } else {
                    caption
                },
                color = colors.muted,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

/** A caption pill on SURFACE_ALT: "background", "3 steps". */
@Composable
private fun Tag(text: String) {
    val colors = AngelosTheme.colors
    Text(
        text,
        Modifier.background(colors.surfaceAlt, CircleShape).padding(horizontal = 8.dp, vertical = 1.dp),
        style = MaterialTheme.typography.labelSmall.copy(lineHeight = 18.sp),
        fontWeight = FontWeight.Medium,
        color = colors.muted,
        maxLines = 1,
    )
}

/**
 * A call's state and time (README §2, core rule R4): running, a pulsing dot and the live time (R1)
 * or "42%"; done, a ✓ that pops if it finished on screen and the duration; failed, the WARNING
 * triangle and "exit 1 · 3.0s"; stopped, a MUTED square and "Stopped · 4.2s", no tint.
 */
@Composable
private fun CallState(tool: ToolCall, view: ToolPresentation?, state: ToolCallState, finishedHere: Boolean) {
    val colors = AngelosTheme.colors
    val duration = tool.duration?.takeUnless { tool.resultNotStored }?.let { finishedDuration(it) }
    StateRow(
        description = stringResource(
            when (state) {
                ToolCallState.RUNNING -> R.string.chat_tool_running
                ToolCallState.DONE -> R.string.chat_tool_completed
                ToolCallState.FAILED -> R.string.chat_tool_failed
                ToolCallState.STOPPED -> R.string.chat_tool_interrupted
            },
        ),
    ) {
        when (state) {
            ToolCallState.RUNNING -> {
                PulseDot()
                val percent = tool.percent
                if (percent != null) {
                    StateText(percentText(percent))
                } else {
                    LiveDuration(startedMs(tool.startedAt), DurationStyle.TENTHS, colors.muted, textStyle = stateStyle())
                }
            }
            ToolCallState.DONE -> {
                Icon(painterResource(R.drawable.ic_mono_check), null, Modifier.size(13.dp).popIn(finishedHere), tint = colors.text)
                duration?.let { StateText(it) }
            }
            ToolCallState.FAILED -> {
                Icon(painterResource(R.drawable.ic_mono_warn), null, Modifier.size(13.dp), tint = colors.warning)
                val exit = view?.exitCode?.takeIf { it != 0L }?.let { stringResource(R.string.chat_tool_exit, it) }
                listOfNotNull(exit, duration).takeIf { it.isNotEmpty() }?.let { StateText(it.joinToString(" · ")) }
            }
            ToolCallState.STOPPED -> {
                Icon(painterResource(R.drawable.ic_mono_stop), null, Modifier.size(9.dp), tint = colors.muted)
                StateText(listOfNotNull(stringResource(R.string.chat_tool_stopped), duration).joinToString(" · "))
            }
        }
    }
}

/**
 * A run's state (core rule R3): a live dot and the time since its first call began (or the lead's
 * percent); "Stopped"; "⚠ 1 failed · 34.2s"; or ✓ and the total.
 */
@Composable
private fun RunState(header: ToolRunHeader, group: ToolCallGroup, finishedHere: Boolean) {
    val colors = AngelosTheme.colors
    val total = header.totalSeconds?.let { finishedDuration(it) }
    val failed = pluralStringResource(R.plurals.chat_tool_failed_count, header.failed.toInt(), header.failed.toInt())
    StateRow(
        description = when (header.state) {
            ToolRunState.RUNNING -> stringResource(R.string.chat_tool_running)
            ToolRunState.STOPPED -> stringResource(R.string.chat_tool_interrupted)
            ToolRunState.FAILED -> failed
            ToolRunState.DONE -> stringResource(R.string.chat_tool_completed)
        },
    ) {
        when (header.state) {
            ToolRunState.RUNNING -> {
                PulseDot()
                val percent = header.percent
                if (percent != null) {
                    StateText(percentText(percent))
                } else {
                    val began = group.tools.minOf { minOf(it.startedAt, it.finishedAt ?: it.startedAt) }
                    LiveDuration(startedMs(began), DurationStyle.TENTHS, colors.muted, textStyle = stateStyle())
                }
            }
            ToolRunState.STOPPED -> {
                Icon(painterResource(R.drawable.ic_mono_stop), null, Modifier.size(9.dp), tint = colors.muted)
                StateText(stringResource(R.string.chat_tool_stopped))
            }
            ToolRunState.FAILED -> {
                Icon(painterResource(R.drawable.ic_mono_warn), null, Modifier.size(13.dp), tint = colors.warning)
                StateText(listOfNotNull(failed, total).joinToString(" · "))
            }
            ToolRunState.DONE -> {
                Icon(painterResource(R.drawable.ic_mono_check), null, Modifier.size(13.dp).popIn(finishedHere), tint = colors.text)
                total?.let { StateText(it) }
            }
        }
    }
}

@Composable
private fun StateRow(description: String, content: @Composable () -> Unit) {
    Row(
        Modifier.semantics { contentDescription = description }.testTag("tool-state"),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) { content() }
}

@Composable
private fun stateStyle() = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Normal, fontFeatureSettings = "tnum")

@Composable
private fun StateText(text: String) {
    Text(text, style = stateStyle(), color = AngelosTheme.colors.muted, maxLines = 1)
}

private fun percentText(percent: Double) = "${percent.coerceIn(0.0, 100.0).roundToInt()}%"

/** A call's start as wall-clock milliseconds, for its live time. */
private fun startedMs(seconds: Double) = (seconds * 1000).toLong()

/** Whether a state this row has shown running has finished since: the ✓ pops only then. */
@Composable
private fun rememberFinishedHere(state: Any): Boolean = remember { FinishWatch(state) }.finishedHere(state)

/** A plain record, read while composing. */
private class FinishWatch(private var last: Any) {
    private var finished = false

    fun finishedHere(state: Any): Boolean {
        val running = last == ToolCallState.RUNNING || last == ToolRunState.RUNNING
        if (running && (state == ToolCallState.DONE || state == ToolRunState.DONE)) finished = true
        last = state
        return finished
    }
}

/** The kind's glyph (README §2): `>_` shell, `</>` code, a file, a fork for delegation, a checklist for to-dos, a wrench otherwise. */
private fun toolGlyph(tool: ToolCall, view: ToolPresentation?): Int {
    val kind = view?.kind ?: when (tool.name) {
        "terminal" -> ToolKind.SHELL
        "execute_code" -> ToolKind.CODE
        else -> ToolKind.GENERIC
    }
    return when (kind) {
        ToolKind.SHELL -> R.drawable.ic_mono_term
        ToolKind.CODE -> R.drawable.ic_mono_code
        ToolKind.GENERIC -> when (ToolDisplay.knownTool(tool.name)) {
            ToolDisplay.KnownTool.ReadFile, ToolDisplay.KnownTool.WriteFile, ToolDisplay.KnownTool.EditFile,
            ToolDisplay.KnownTool.SearchFiles,
            -> R.drawable.ic_mono_file
            ToolDisplay.KnownTool.Delegate -> R.drawable.ic_mono_fork
            ToolDisplay.KnownTool.Todo -> R.drawable.ic_mono_list
            ToolDisplay.KnownTool.WebSearch, ToolDisplay.KnownTool.ReadWebPage, ToolDisplay.KnownTool.Browser -> R.drawable.ic_mono_globe
            else -> R.drawable.ic_mono_wrench
        }
    }
}

@Composable
private fun ToolDetails(tool: ToolCall, view: ToolPresentation?, state: ToolCallState, onOpenProcesses: () -> Unit) {
    val generic = view?.kind == ToolKind.GENERIC
    val colors = AngelosTheme.colors
    val typography = MaterialTheme.typography
    val small = typography.labelLarge.copy(fontWeight = FontWeight.Normal)
    Column(
        Modifier.fillMaxWidth().padding(start = 14.dp, end = 14.dp, top = 2.dp, bottom = 14.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        // The error leads the details.
        view?.errorText?.takeIf { state == ToolCallState.FAILED }?.let { error ->
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Icon(painterResource(R.drawable.ic_mono_warn), null, Modifier.padding(top = 2.dp).size(14.dp), tint = colors.warning)
                SelectionContainer { Text(error, style = small, color = colors.text) }
            }
        }
        tool.todos?.takeIf { it.isNotEmpty() }?.let { TodoRows(it) }
        tool.context?.takeIf { generic && it.isNotBlank() }?.let {
            SelectionContainer { Text(it, style = small, color = colors.muted) }
        }
        view?.command?.takeIf { it.isNotEmpty() }?.let { command ->
            val shell = view.kind == ToolKind.SHELL
            val label = if (shell) stringResource(R.string.chat_tool_command) else stringResource(R.string.chat_tool_code, view.codeLanguage ?: "code")
            val shown = if (shell) "$ $command" else command
            LabelledCodeBlock(
                label, shown, Modifier.testTag("tool-command"), copyText = command,
                annotated = rememberHighlight(shown, if (shell) "sh" else view.codeLanguage),
            )
        }
        // A command already says what ran; only other tools show their raw arguments.
        if (view != null && (generic || view.command == null) && tool.arguments.isNotBlank() && tool.arguments.trim() != "{}") {
            ArgumentsRow(view.arguments)
        }
        tool.inlineDiff?.takeIf { it.isNotEmpty() }?.let { DiffBlock(it) }
        view?.output?.let { output ->
            if (view.omittedCharacters > 0uL) {
                val omitted = remember(view.omittedCharacters) {
                    NumberFormat.getIntegerInstance().format(view.omittedCharacters.toLong())
                }
                Text(stringResource(R.string.chat_tool_omitted, omitted), style = typography.labelMedium, color = colors.muted)
            }
            LabelledCodeBlock(
                stringResource(if (tool.name == "delegate_task" || generic) R.string.chat_tool_result else R.string.chat_tool_output),
                output, Modifier.testTag("tool-output"), copyText = view.fullOutput ?: output, tail = true,
            )
        }
        view?.stderr?.let {
            LabelledCodeBlock(
                stringResource(R.string.chat_tool_stderr), it, Modifier.testTag("tool-stderr"),
                copyText = view.fullStderr ?: it, tail = true,
            )
        }
        view?.backgroundProcessId?.let { BackgroundProcessLine(it, onOpenProcesses) }
        when {
            state == ToolCallState.STOPPED -> Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                Icon(painterResource(R.drawable.ic_mono_stop), null, Modifier.size(12.dp), tint = colors.muted)
                Text(stringResource(R.string.chat_tool_stopped_details), style = small, color = colors.text)
            }
            tool.resultNotStored -> Text(stringResource(R.string.chat_tool_result_not_stored), style = typography.labelMedium, color = colors.muted)
            tool.status == ToolCall.Status.Running && view?.command.isNullOrEmpty() && view?.output == null && tool.todos.isNullOrEmpty() ->
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                    PulseDot()
                    Text(stringResource(R.string.chat_tool_running_now), style = small, color = colors.muted)
                }
            tool.status == ToolCall.Status.Completed && view != null && view.output == null && view.stderr == null &&
                tool.inlineDiff == null && view.errorText == null ->
                Text(stringResource(R.string.chat_tool_no_output), style = typography.labelMedium, color = colors.muted)
        }
    }
}

@Composable
private fun ArgumentsRow(arguments: String) {
    var open by rememberSaveable { mutableStateOf(false) }
    val openState = stringResource(if (open) R.string.chat_section_expanded else R.string.chat_section_collapsed)
    val label = stringResource(R.string.chat_tool_arguments)
    val colors = AngelosTheme.colors
    Column(Modifier.testTag("tool-arguments")) {
        Row(
            Modifier
                .fillMaxWidth()
                .heightIn(min = 48.dp)
                .clickable { open = !open }
                .semantics(mergeDescendants = true) { stateDescription = openState },
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            Chevron(open, size = 16.dp, tint = colors.muted)
            Text(label, style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Normal), color = colors.muted)
        }
        if (open) LabelledCodeBlock(null, arguments, copyLabel = label)
    }
}

/**
 * Code or output in a labelled block, as [LabelledCodeBlock]; kept under this name for the secure
 * prompt's command.
 */
@Composable
internal fun ToolCodeBlock(
    label: String?,
    text: String,
    modifier: Modifier = Modifier,
    copyText: String = text,
    copyLabel: String = label.orEmpty(),
    tail: Boolean = false,
    annotated: AnnotatedString? = null,
) = LabelledCodeBlock(label, text, modifier, copyText, copyLabel, tail, annotated)

/**
 * A unified diff (README §2 "Changes · path"): `+` lines on ADDED, `−` lines on REMOVED, `@@`, `---`
 * and `+++` in MUTED; the text itself stays TEXT.
 */
@Composable
private fun DiffBlock(diff: String) {
    val syntax = ChatSyntax.current
    val muted = AngelosTheme.colors.muted
    val lines = remember(diff) { diff.lines() }
    val annotated = remember(diff, muted) {
        buildAnnotatedString {
            lines.forEachIndexed { index, line ->
                if (index > 0) append('\n')
                val meta = line.startsWith("+++") || line.startsWith("---") || line.startsWith("@@")
                if (meta) withStyle(SpanStyle(color = muted)) { append(line) } else append(line)
            }
        }
    }
    val tints = remember(diff, syntax) {
        lines.map { line ->
            when {
                line.startsWith("+++") || line.startsWith("---") || line.startsWith("@@") -> Color.Transparent
                line.startsWith('+') -> syntax.added
                line.startsWith('-') -> syntax.removed
                else -> Color.Transparent
            }
        }
    }
    val path = remember(diff) { diffPath(diff) }
    val label = path?.let { stringResource(R.string.chat_tool_changes_path, it) } ?: stringResource(R.string.chat_tool_changes)
    LabelledCodeBlock(label, diff, Modifier.testTag("tool-diff"), copyLabel = stringResource(R.string.chat_tool_changes), annotated = annotated, lineTints = tints)
}

/** The file a unified diff changes: its `+++` line, without the `b/` prefix. */
internal fun diffPath(diff: String): String? = diff.lineSequence()
    .firstOrNull { it.startsWith("+++ ") }
    ?.removePrefix("+++ ")?.trim()?.removePrefix("b/")
    ?.takeIf { it.isNotEmpty() && it != "/dev/null" }

/** The to-do rows a `todo` call carries, as the panel over the composer draws them. */
@Composable
internal fun TodoRows(todos: List<TodoItem>, modifier: Modifier = Modifier) {
    Column(modifier, verticalArrangement = Arrangement.spacedBy(6.dp)) {
        for (todo in todos) TodoRow(todo)
    }
}

@Composable
private fun BackgroundProcessLine(process: String, onOpenProcesses: () -> Unit) {
    val colors = AngelosTheme.colors
    Row(
        Modifier.fillMaxWidth().testTag("tool-background-line"),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        PulseDot()
        Column(Modifier.weight(1f)) {
            Text(
                stringResource(R.string.chat_tool_running_background),
                style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Normal),
                color = colors.text,
            )
            Text(
                process, style = monoStyle(MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Normal)),
                color = colors.muted, maxLines = 1, overflow = TextOverflow.Ellipsis,
            )
        }
        TextButton(onClick = onOpenProcesses, modifier = Modifier.testTag("tool-open-processes")) {
            Text(
                stringResource(R.string.chat_tool_open_processes),
                style = MaterialTheme.typography.labelLarge.copy(textDecoration = TextDecoration.Underline),
                color = colors.text,
            )
        }
    }
}

/**
 * The core's title, in the app's language. For a tool without a dedicated view the core gives the
 * identifier: a known one reads as a phrase, any other as words.
 */
@Composable
internal fun toolTitle(tool: ToolCall, view: ToolPresentation?): String {
    val running = tool.status == ToolCall.Status.Running
    // Until the core's presentation arrives, the two dedicated tools keep their own titles so the
    // header does not change when it does.
    val kind = view?.kind ?: when (tool.name) {
        "terminal" -> ToolKind.SHELL
        "execute_code" -> ToolKind.CODE
        else -> ToolKind.GENERIC
    }
    return when (kind) {
        ToolKind.SHELL -> stringResource(
            when {
                running -> R.string.chat_tool_running_command
                view?.backgroundProcessId != null -> R.string.chat_tool_started_background
                else -> R.string.chat_tool_ran_command
            },
        )
        ToolKind.CODE -> stringResource(if (running) R.string.chat_tool_running_code else R.string.chat_tool_ran_code)
        ToolKind.GENERIC -> ToolDisplay.knownTool(tool.name)?.let { stringResource(it.title) }
            ?: ToolDisplay.humanName(tool.name, stringResource(R.string.chat_tool))
    }
}

private val ToolDisplay.KnownTool.title: Int
    get() = when (this) {
        ToolDisplay.KnownTool.ReadFile -> R.string.chat_tool_read_file
        ToolDisplay.KnownTool.WriteFile -> R.string.chat_tool_write_file
        ToolDisplay.KnownTool.EditFile -> R.string.chat_tool_edit_file
        ToolDisplay.KnownTool.SearchFiles -> R.string.chat_tool_search_files
        ToolDisplay.KnownTool.WebSearch -> R.string.chat_tool_web_search
        ToolDisplay.KnownTool.ReadWebPage -> R.string.chat_tool_read_web_page
        ToolDisplay.KnownTool.AnalyzeImage -> R.string.chat_tool_analyze_image
        ToolDisplay.KnownTool.GenerateImage -> R.string.chat_tool_generate_image
        ToolDisplay.KnownTool.Browser -> R.string.chat_tool_browser
        ToolDisplay.KnownTool.Todo -> R.string.chat_tool_todo
        ToolDisplay.KnownTool.Memory -> R.string.chat_tool_memory
        ToolDisplay.KnownTool.SearchChats -> R.string.chat_tool_search_chats
        ToolDisplay.KnownTool.Delegate -> R.string.chat_tool_delegate
        ToolDisplay.KnownTool.Process -> R.string.chat_tool_process
        ToolDisplay.KnownTool.Skills -> R.string.chat_tool_skills
    }

/** The collapsed card's second line: the command, or what a generic tool worked on. */
@Composable
private fun rememberPreview(tool: ToolCall, view: ToolPresentation?): String? =
    remember(tool.summary, tool.preview, tool.context, tool.arguments, view) {
        val command = view?.command?.takeIf { it.isNotBlank() }
        if (command != null) {
            ToolDisplay.commandLine(command, shell = view.kind == ToolKind.SHELL)
        } else {
            listOf(tool.summary, tool.preview, tool.context).firstOrNull { !it.isNullOrBlank() }
                ?.lineSequence()?.map { it.trim() }?.firstOrNull { it.isNotEmpty() }
                ?: ToolDisplay.argumentPreview(tool.arguments)
        }
    }


/** The WARNING token (spec §1): a failed call, an approval's card. */
@Composable
@ReadOnlyComposable
internal fun warningColor() = AngelosTheme.colors.warning

/** Monospaced and always left to right: code reads the same in an Arabic interface. */
internal fun codeStyle(base: TextStyle) = monoStyle(base)
