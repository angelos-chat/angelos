package tech.route.angelos.android.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableDoubleStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import tech.route.angelos.android.R
import tech.route.angelos.android.core.DurationStyle
import tech.route.angelos.android.core.GatewayProcess
import tech.route.angelos.android.designsystem.BusyRing
import tech.route.angelos.android.designsystem.PulseDot
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.ActivityPane
import tech.route.angelos.android.model.BackgroundActivity
import tech.route.angelos.android.model.BackgroundWorkSummary
import tech.route.angelos.android.model.SessionRef
import tech.route.angelos.android.model.SubagentRow
import tech.route.angelos.android.model.commandLine
import tech.route.angelos.android.model.durationSeconds
import tech.route.angelos.android.model.startedEpochSeconds
import kotlinx.coroutines.delay

private val BarShape = RoundedCornerShape(18.dp)

/**
 * This chat's background work over the composer (README §2 "Processes row", the approved mockup's
 * `.work`): a pulsing dot, "1 process running" / "1 process · 1 agent running" (the core's
 * `format_running_summary`), the first process's name and running time in whole seconds (core rule
 * R1) in JetBrains Mono, and a chevron. A tap opens [ProcessesSheet]. Other chats' work is not
 * here: [OtherChatsPill] has it.
 */
@Composable
internal fun ComposerBackgroundBar(
    activity: BackgroundActivity,
    onOpenWorkspace: () -> Unit,
    onStopProcess: (GatewayProcess) -> Unit,
    onStopSubagent: (SubagentRow) -> Unit,
    modifier: Modifier = Modifier,
    onStopAll: () -> Unit = {},
) {
    val summary = ActivityPane.formatRunningSummary(
        processes = activity.processes.size,
        subagents = activity.subagents.size,
        processNoun = "process",
        processPlural = "processes",
        agentNoun = "agent",
        agentPlural = "agents",
    ) ?: return
    var open by rememberSaveable { mutableStateOf(false) }
    val colors = AngelosTheme.colors
    val first = activity.processes.firstOrNull()
    ComposerStackCard(
        modifier = modifier.testTag("composer-background-bar"),
        shape = BarShape,
        onClick = { open = true },
        header = {
            PulseDot()
            Text(
                summary,
                Modifier.weight(1f),
                style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Normal),
                color = colors.text,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (first != null) {
                val started = first.startedEpochSeconds
                Row(verticalAlignment = Alignment.CenterVertically) {
                    val caption = monoStyle(MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Normal))
                    Text(processName(first), style = caption, color = colors.muted, maxLines = 1)
                    if (started != null) {
                        Text(" · ", style = caption, color = colors.muted)
                        LiveDuration((started * 1000).toLong(), DurationStyle.WHOLE, colors.muted, textStyle = caption)
                    }
                }
            }
            Chevron(expanded = false, size = 18.dp, tint = colors.faint)
        },
    )
    if (open) {
        ProcessesSheet(
            activity = activity,
            onDismiss = { open = false },
            onOpenWorkspace = {
                open = false
                onOpenWorkspace()
            },
            onStopProcess = onStopProcess,
            onStopSubagent = onStopSubagent,
            onStopAll = onStopAll,
        )
    }
}

/** A process's short name for the row: its command's first word, without a path. */
internal fun processName(process: GatewayProcess): String =
    process.commandLine.trim().substringBefore(' ').substringAfterLast('/').ifEmpty { process.processId }

/**
 * "Agents & processes" (README §2): a sheet with one row per process (`$`, its command, "Running ·
 * 2m 10s", Stop in DANGER) and per subagent (a small ring, its goal, its current tool, Stop), then
 * Open in Workspace and Stop all.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun ProcessesSheet(
    activity: BackgroundActivity,
    onDismiss: () -> Unit,
    onOpenWorkspace: () -> Unit,
    onStopProcess: (GatewayProcess) -> Unit,
    onStopSubagent: (SubagentRow) -> Unit,
    onStopAll: () -> Unit,
) {
    val colors = AngelosTheme.colors
    ModalBottomSheet(
        onDismissRequest = onDismiss,
        modifier = Modifier.testTag("processes-sheet"),
        containerColor = colors.surface,
        scrimColor = colors.scrim,
        shape = RoundedCornerShape(topStart = 28.dp, topEnd = 28.dp),
    ) {
        Column(
            Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(start = 16.dp, end = 16.dp, bottom = 16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Text(
                    stringResource(R.string.chat_processes_title),
                    style = MaterialTheme.typography.titleMedium,
                    color = colors.text,
                    modifier = Modifier.semantics { heading() },
                )
                Text(stringResource(R.string.chat_processes_subtitle), style = MaterialTheme.typography.bodyMedium, color = colors.muted)
            }
            Surface(shape = RoundedCornerShape(14.dp), color = colors.surfaceAlt) {
                Column {
                    if (activity.processes.isEmpty() && activity.subagents.isEmpty()) {
                        Text(
                            stringResource(R.string.chat_processes_none),
                            Modifier.padding(14.dp),
                            style = MaterialTheme.typography.bodyMedium,
                            color = colors.muted,
                        )
                    }
                    // The running time ticks while the sheet is open.
                    var now by remember { mutableDoubleStateOf(System.currentTimeMillis() / 1000.0) }
                    LaunchedEffect(Unit) {
                        while (true) {
                            delay(1_000)
                            now = System.currentTimeMillis() / 1000.0
                        }
                    }
                    val resources = LocalContext.current.resources
                    for (process in activity.processes) {
                        val running = process.durationSeconds(now)?.let { durationText(resources, it, DurationStyle.WHOLE) }
                        ProcessRow(
                            leading = { Text("$", style = monoStyle(MaterialTheme.typography.labelLarge), color = colors.muted) },
                            title = process.commandLine,
                            monospace = true,
                            detail = running?.let { stringResource(R.string.chat_processes_running_for, it) },
                            stopLabel = stringResource(R.string.chat_background_stop_process, process.commandLine),
                            onStop = { onStopProcess(process) },
                            modifier = Modifier.testTag("background-process-${process.processId}"),
                        )
                    }
                    for (agent in activity.subagents) {
                        ProcessRow(
                            leading = { BusyRing(size = 14.dp) },
                            title = agent.goal,
                            monospace = false,
                            detail = agent.currentTool,
                            stopLabel = stringResource(R.string.chat_background_stop_agent, agent.goal),
                            onStop = { onStopSubagent(agent) },
                            modifier = Modifier.testTag("background-agent-${agent.id}"),
                        )
                    }
                }
            }
            Row(verticalAlignment = Alignment.CenterVertically) {
                Surface(
                    onClick = onOpenWorkspace,
                    shape = CircleShape,
                    color = colors.surfaceAlt,
                    contentColor = colors.text,
                    modifier = Modifier.heightIn(min = 40.dp).testTag("composer-background-open"),
                ) {
                    Row(
                        Modifier.padding(horizontal = 16.dp, vertical = 10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(7.dp),
                    ) {
                        Icon(painterResource(R.drawable.ic_mono_folder), null, Modifier.size(15.dp))
                        Text(stringResource(R.string.chat_processes_open_workspace), style = MaterialTheme.typography.labelLarge)
                    }
                }
                Spacer(Modifier.weight(1f))
                TextButton(onClick = onStopAll, modifier = Modifier.testTag("processes-stop-all")) {
                    Text(stringResource(R.string.chat_processes_stop_all), color = colors.danger, style = MaterialTheme.typography.labelLarge)
                }
            }
        }
    }
}

@Composable
private fun ProcessRow(
    leading: @Composable () -> Unit,
    title: String,
    monospace: Boolean,
    detail: String?,
    stopLabel: String,
    onStop: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = AngelosTheme.colors
    Row(
        modifier.fillMaxWidth().heightIn(min = 56.dp).padding(start = 14.dp, end = 4.dp, top = 6.dp, bottom = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Box(Modifier.widthIn(min = 16.dp), contentAlignment = Alignment.Center) { leading() }
        Column(Modifier.weight(1f)) {
            Text(
                title,
                style = if (monospace) {
                    monoStyle(MaterialTheme.typography.labelLarge)
                } else {
                    MaterialTheme.typography.labelLarge
                },
                color = colors.text,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (!detail.isNullOrBlank()) {
                Text(
                    detail,
                    style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Normal, fontFeatureSettings = "tnum"),
                    color = colors.muted,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
        TextButton(onClick = onStop, modifier = Modifier.semantics { contentDescription = stopLabel }) {
            Text(stringResource(R.string.chat_processes_stop), color = colors.danger, style = MaterialTheme.typography.labelLarge)
        }
    }
}

/** One other chat that is busy: its title, and whether it waits for the reader. */
internal data class OtherChat(val ref: SessionRef, val title: String, val waiting: Boolean)

/** The chats other than [current] that run a turn or wait for an answer; waiting ones first. */
internal fun otherChats(work: BackgroundWorkSummary, current: SessionRef, titleFor: (SessionRef) -> String): List<OtherChat> {
    val waiting = work.waitingRefs.filter { it != current }.distinct()
    val running = work.runningRefs.filter { it != current && it !in waiting }.distinct()
    return waiting.map { OtherChat(it, titleFor(it), true) } + running.map { OtherChat(it, titleFor(it), false) }
}

/**
 * Other chats at work, at the top of the open chat: a small pill ("2 other chats running ·
 * 1 waiting") whose popup lists them; a tap on one opens it.
 */
@Composable
internal fun OtherChatsPill(
    chats: List<OtherChat>,
    onOpen: (SessionRef) -> Unit,
    modifier: Modifier = Modifier,
) {
    if (chats.isEmpty()) return
    var shown by remember { mutableStateOf(false) }
    val running = chats.count { !it.waiting }
    val waiting = chats.count { it.waiting }
    val label = listOfNotNull(
        if (running > 0) pluralStringResource(R.plurals.chat_other_chats_running, running, running) else null,
        if (waiting > 0) pluralStringResource(R.plurals.chat_other_chats_waiting, waiting, waiting) else null,
    ).joinToString(" · ")
    Box(modifier) {
        Surface(
            onClick = { shown = true },
            // The reconnecting pill's shape (README §2 Notices and banners): SURFACE_ALT on BORDER.
            shape = RoundedCornerShape(50),
            color = AngelosTheme.colors.surfaceAlt,
            contentColor = AngelosTheme.colors.muted,
            border = BorderStroke(1.dp, AngelosTheme.colors.border),
            modifier = Modifier.testTag("other-chats-pill"),
        ) {
            Row(
                Modifier.padding(start = 10.dp, end = 6.dp, top = 6.dp, bottom = 6.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                // A small ring while they run; a TEXT dot when one waits for the reader.
                if (waiting > 0) {
                    Box(Modifier.size(8.dp).background(AngelosTheme.colors.text, CircleShape))
                } else {
                    BusyRing(size = 12.dp)
                }
                Text(label, style = MaterialTheme.typography.labelMedium, maxLines = 1)
                Icon(Icons.Filled.KeyboardArrowDown, contentDescription = null, modifier = Modifier.size(16.dp))
            }
        }
        DropdownMenu(expanded = shown, onDismissRequest = { shown = false }, modifier = Modifier.testTag("other-chats-popup")) {
            for (other in chats) {
                DropdownMenuItem(
                    text = {
                        Column(Modifier.widthIn(max = 260.dp)) {
                            Text(other.title, maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodyMedium)
                            Text(
                                stringResource(if (other.waiting) R.string.chat_other_waiting_one else R.string.chat_other_running_one),
                                style = MaterialTheme.typography.labelSmall,
                                color = if (other.waiting) MaterialTheme.colorScheme.tertiary else MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    },
                    leadingIcon = {
                        if (other.waiting) {
                            Box(Modifier.size(8.dp).background(MaterialTheme.colorScheme.tertiary, CircleShape))
                        } else {
                            BusyRing(size = 14.dp)
                        }
                    },
                    onClick = {
                        shown = false
                        onOpen(other.ref)
                    },
                )
            }
        }
    }
}
