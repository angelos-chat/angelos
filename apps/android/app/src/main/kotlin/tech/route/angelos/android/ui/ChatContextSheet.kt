package tech.route.angelos.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextDirection
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import tech.route.angelos.android.R
import tech.route.angelos.android.core.ContextBreakdown
import tech.route.angelos.android.core.UsageBar
import tech.route.angelos.android.core.UsageBars
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.ChatController
import tech.route.angelos.android.model.LoadState
import tech.route.angelos.android.model.ProfileScope
import tech.route.angelos.android.model.SessionRef
import tech.route.angelos.android.model.hasBars
import tech.route.angelos.android.model.launchLoadContextBreakdown
import tech.route.angelos.android.model.launchLoadUsage
import tech.route.angelos.android.model.segments
import tech.route.angelos.android.model.shortTokens

/**
 * What fills the chat's context window and what the profile's plan has left (macOS
 * `ContextBreakdownView`), in a bottom sheet. Both are read each time it opens, and again when the
 * chat's context changes under it; a failure shows with Retry.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun ContextUsageHost(chat: ChatController, ref: SessionRef, scope: ProfileScope, onDismiss: () -> Unit) {
    val breakdowns by chat.contextBreakdowns.collectAsStateWithLifecycle()
    val usage by chat.usage.collectAsStateWithLifecycle()
    val breakdown = breakdowns[ref]
    // On opening; a context that changes meanwhile is read again by the controller.
    LaunchedEffect(ref) { chat.launchLoadContextBreakdown(ref) }
    LaunchedEffect(scope) { chat.launchLoadUsage(scope) }
    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
        modifier = Modifier.testTag("context-sheet"),
        scrimColor = AngelosTheme.colors.scrim,
    ) {
        ContextUsageContent(
            context = breakdown,
            usage = usage[scope],
            onRetryContext = { chat.launchLoadContextBreakdown(ref) },
            onRetryUsage = { chat.launchLoadUsage(scope) },
        )
    }
}

/** The sheet's body, from the readings alone: `null` is a reading not started yet (a skeleton, never a figure). */
@Composable
internal fun ContextUsageContent(
    context: LoadState<ContextBreakdown>?,
    usage: LoadState<UsageBars>?,
    onRetryContext: () -> Unit,
    onRetryUsage: () -> Unit,
) {
    Column(
        Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(horizontal = 20.dp).padding(bottom = 24.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text(
            stringResource(R.string.chat_context),
            style = MaterialTheme.typography.titleLarge,
            modifier = Modifier.semantics { heading() },
        )
        when (context) {
            null, LoadState.Loading -> Reading(stringResource(R.string.chat_context_loading), "context-loading")
            is LoadState.Failed -> RetryRow(context.message, onRetryContext, "context-retry")
            is LoadState.Loaded -> BreakdownBody(context.value)
        }
        HorizontalDivider()
        when (usage) {
            null, LoadState.Loading -> Reading(null, "usage-loading")
            is LoadState.Failed -> RetryRow(usage.message, onRetryUsage, "usage-retry")
            is LoadState.Loaded -> UsageBody(usage.value)
        }
    }
}

@Composable
private fun Reading(text: String?, tag: String) {
    Row(Modifier.testTag(tag), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
        if (text != null) Text(text, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}

/** An error line with a Retry button; the message takes the room before the button. */
@Composable
private fun RetryRow(message: String, onRetry: () -> Unit, tag: String) {
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        Text(
            message,
            modifier = Modifier.weight(1f),
            color = MaterialTheme.colorScheme.error,
            style = MaterialTheme.typography.bodyMedium,
        )
        TextButton(onClick = onRetry, modifier = Modifier.testTag(tag)) { Text(stringResource(R.string.chat_retry)) }
    }
}

@Composable
private fun BreakdownBody(breakdown: ContextBreakdown) {
    val segments = breakdown.segments()
    if (segments.isEmpty()) {
        Text(
            stringResource(R.string.chat_context_empty),
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.testTag("context-empty"),
        )
    } else {
        val percent = stringResource(R.string.chat_context_percent, breakdown.contextPercent.toInt())
        Row(
            Modifier.fillMaxWidth().height(8.dp).clip(CircleShape).background(MaterialTheme.colorScheme.surfaceVariant)
                .semantics { contentDescription = percent }.testTag("context-bar"),
        ) {
            for (segment in segments) {
                if (segment.fraction > 0f) Box(Modifier.weight(segment.fraction).height(8.dp).background(swatch(segment.color)))
            }
            val rest = 1f - segments.sumOf { it.fraction.toDouble() }.toFloat()
            if (rest > 0.001f) Spacer(Modifier.weight(rest))
        }
        for (segment in segments) {
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Box(Modifier.size(8.dp).clip(CircleShape).background(swatch(segment.color)))
                Text(segment.label, Modifier.weight(1f), maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodyMedium)
                Text(shortTokens(segment.tokens), color = MaterialTheme.colorScheme.onSurfaceVariant, style = MaterialTheme.typography.bodyMedium)
            }
        }
    }
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
        Text(
            stringResource(
                R.string.chat_context_summary, shortTokens(breakdown.contextUsed), shortTokens(breakdown.contextMax), breakdown.contextPercent.toInt(),
            ),
            style = MaterialTheme.typography.bodySmall.copy(textDirection = TextDirection.ContentOrLtr),
            modifier = Modifier.testTag("context-summary"),
        )
        if (breakdown.contextEstimated) {
            Text(
                stringResource(R.string.chat_context_estimated),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.testTag("context-estimated"),
            )
        }
    }
    if (breakdown.files.isNotEmpty()) {
        Text(
            stringResource(R.string.chat_context_files),
            style = MaterialTheme.typography.labelLarge,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        for (file in breakdown.files) {
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(file.label, Modifier.weight(1f), maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodySmall)
                Text(
                    if (file.loaded) shortTokens(file.estTokens) else file.status,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    style = MaterialTheme.typography.bodySmall,
                )
            }
        }
    }
}

@Composable
private fun UsageBody(usage: UsageBars) {
    if (!usage.hasBars) {
        Text(
            stringResource(R.string.chat_usage_none),
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.testTag("usage-none"),
        )
        return
    }
    Column(Modifier.testTag("usage-bars"), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(
            usage.planName?.let { stringResource(R.string.chat_usage_plan_named, it) } ?: stringResource(R.string.chat_usage_plan_usage),
            style = MaterialTheme.typography.labelLarge,
        )
        for (bar in listOfNotNull(usage.planBar, usage.topupBar)) UsageRow(bar)
        usage.renewsDisplay?.let {
            Text(
                stringResource(R.string.chat_usage_renews, it),
                style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.outline,
            )
        }
    }
}

@Composable
private fun UsageRow(bar: UsageBar) {
    val name = stringResource(if (bar.kind == "plan") R.string.chat_usage_plan else R.string.chat_usage_topup)
    val spent = stringResource(R.string.chat_usage_spent, name, bar.spentDisplay, bar.totalDisplay)
    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
        LinearProgressIndicator(
            progress = { bar.fillFraction.toFloat().coerceIn(0f, 1f) },
            modifier = Modifier.fillMaxWidth().semantics { contentDescription = spent },
        )
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
            Text(name, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            Text(
                stringResource(R.string.chat_usage_left, bar.remainingDisplay, bar.totalDisplay),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

/** The owner's `#rrggbb` swatch; the accent when the gateway sends something else. */
@Composable
private fun swatch(hex: String): Color {
    val value = hex.removePrefix("#")
    val rgb = if (value.length == 6) value.toLongOrNull(16) else null
    return if (rgb != null) Color(0xFF000000L or rgb) else MaterialTheme.colorScheme.primary
}
