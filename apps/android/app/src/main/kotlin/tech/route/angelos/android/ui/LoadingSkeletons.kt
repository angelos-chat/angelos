package tech.route.angelos.android.ui

import tech.route.angelos.android.designsystem.AngelosTheme
import android.provider.Settings
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.State
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.drawOutline
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.SemanticsPropertyKey
import androidx.compose.ui.semantics.SemanticsPropertyReceiver
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.unit.dp
import tech.route.angelos.android.R

/** Whether loading placeholders pulse; `null` follows the system's animator duration scale. */
internal val LocalSkeletonMotion = staticCompositionLocalOf<Boolean?> { null }

/** On a placeholder's one semantics node: `true` while it pulses, `false` when it stands still. */
internal val SkeletonAnimated = SemanticsPropertyKey<Boolean>("SkeletonAnimated")
private var SemanticsPropertyReceiver.skeletonAnimated by SkeletonAnimated

/**
 * The chat list while nothing (cached or live) is there yet: rows shaped like [RecentSessionRow],
 * an icon, a title and a subtitle bar, and the time. Read as one "Loading chats" progress node, with
 * nothing to focus or tap.
 */
@Composable
internal fun ChatListSkeleton(modifier: Modifier = Modifier, rows: Int = 7) {
    Skeleton(stringResource(R.string.chat_loading_chats), modifier.testTag("chat-list-skeleton")) { color, pulse ->
        Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
            repeat(rows) { SessionRowSkeleton(color, pulse, TITLE_WIDTHS[it % TITLE_WIDTHS.size]) }
        }
    }
}

/**
 * A chat while its history loads with nothing cached, in the thread's geometry (README §2 Loading):
 * SURFACE bars, a bubble 40 high at the end, then the orb's circle and reply lines 12 high, indented
 * as a turn's parts are.
 */
@Composable
internal fun ThreadSkeleton(
    modifier: Modifier = Modifier,
    contentPadding: PaddingValues = PaddingValues(start = 16.dp, end = 16.dp, top = 10.dp, bottom = 14.dp),
) {
    Skeleton(
        stringResource(R.string.chat_loading_conversation),
        modifier.padding(contentPadding).testTag("thread-skeleton"),
        color = AngelosTheme.colors.surface,
    ) { color, pulse ->
        Column(verticalArrangement = Arrangement.spacedBy(22.dp)) {
            for ((bubble, lines) in THREAD_TURNS) {
                Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.CenterEnd) {
                    Spacer(Modifier.fillMaxWidth(bubble).height(40.dp).placeholder(color, pulse, UserBubbleShape))
                }
                Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Spacer(Modifier.size(22.dp).placeholder(color, pulse, CircleShape))
                    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(9.dp)) {
                        for (width in lines) Spacer(Modifier.fillMaxWidth(width).height(12.dp).placeholder(color, pulse, LINE_SHAPE))
                    }
                }
            }
        }
    }
}

/** A few short rows where a section's list will be: projects, search results, archived chats. */
@Composable
internal fun SectionSkeleton(description: String, modifier: Modifier = Modifier, rows: Int = 2) {
    Skeleton(description, modifier.padding(horizontal = 12.dp, vertical = 6.dp).testTag("section-skeleton")) { color, pulse ->
        Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
            repeat(rows) {
                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Spacer(Modifier.fillMaxWidth(TITLE_WIDTHS[it % TITLE_WIDTHS.size]).height(12.dp).placeholder(color, pulse))
                    Spacer(Modifier.fillMaxWidth(0.4f).height(8.dp).placeholder(color, pulse))
                }
            }
        }
    }
}

@Composable
private fun SessionRowSkeleton(color: Color, pulse: State<Float>, titleWidth: Float) {
    Row(
        Modifier.fillMaxWidth().heightIn(min = 68.dp).padding(start = 12.dp, end = 4.dp, top = 8.dp, bottom = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Spacer(Modifier.size(36.dp).placeholder(color, pulse, CircleShape))
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Spacer(Modifier.fillMaxWidth(titleWidth).height(14.dp).placeholder(color, pulse))
            Spacer(Modifier.fillMaxWidth(titleWidth * 0.75f).height(10.dp).placeholder(color, pulse))
        }
        Spacer(Modifier.width(32.dp).height(10.dp).placeholder(color, pulse))
        // Where the row's actions button sits, so a real row takes the skeleton's place exactly.
        Spacer(Modifier.size(48.dp))
    }
}

/**
 * One placeholder's frame: a single semantics node for TalkBack, and one shared pulse for all its
 * bars. Bars read the pulse only while drawing, so it redraws them without recomposing or measuring
 * any row. When animations are off the placeholder stands still.
 */
@Composable
private fun Skeleton(
    description: String,
    modifier: Modifier,
    color: Color = MaterialTheme.colorScheme.surfaceContainerHighest,
    content: @Composable (Color, State<Float>) -> Unit,
) {
    val animated = skeletonAnimates()
    val pulse = if (animated) {
        rememberInfiniteTransition(label = "skeleton").animateFloat(
            initialValue = 0.45f,
            targetValue = 1f,
            animationSpec = infiniteRepeatable(tween(PULSE_MS, easing = LinearEasing), RepeatMode.Reverse),
            label = "skeleton-pulse",
        )
    } else {
        remember { mutableFloatStateOf(STILL_ALPHA) }
    }
    Box(
        modifier.fillMaxWidth().clearAndSetSemantics {
            contentDescription = description
            progressBarRangeInfo = ProgressBarRangeInfo.Indeterminate
            skeletonAnimated = animated
        },
    ) {
        content(color, pulse)
    }
}

/** Off when the user removed animations (Settings ▸ Accessibility, or developer options). */
@Composable
private fun skeletonAnimates(): Boolean {
    LocalSkeletonMotion.current?.let { return it }
    val resolver = LocalContext.current.contentResolver
    return remember(resolver) {
        Settings.Global.getFloat(resolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f) > 0f
    }
}

private fun Modifier.placeholder(color: Color, pulse: State<Float>, shape: Shape = BAR_SHAPE): Modifier =
    drawWithCache {
        val outline = shape.createOutline(size, layoutDirection, this)
        onDrawBehind { drawOutline(outline, color, alpha = pulse.value) }
    }

private val BAR_SHAPE = RoundedCornerShape(4.dp)
private val TITLE_WIDTHS = listOf(0.72f, 0.5f, 0.84f, 0.62f, 0.44f, 0.78f, 0.56f)
/** The mockup's three turns: each bubble's width and its reply lines'. */
private val THREAD_TURNS = listOf(
    0.55f to listOf(0.92f, 0.85f, 0.6f),
    0.4f to listOf(0.95f, 0.9f, 0.88f, 0.4f),
    0.62f to listOf(0.8f, 0.55f),
)
private val LINE_SHAPE = RoundedCornerShape(6.dp)
private const val PULSE_MS = 900
private const val STILL_ALPHA = 0.7f
