package tech.route.angelos.android.ui

import android.view.KeyEvent
import androidx.activity.compose.BackHandler
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.Easing
import androidx.compose.animation.core.FloatSpringSpec
import androidx.compose.animation.core.tween
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectVerticalDragGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.dropShadow
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.shadow.Shadow
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.isTraversalGroup
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.DpOffset
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import tech.route.angelos.android.R
import tech.route.angelos.android.core.PendingPromptKind
import tech.route.angelos.android.core.PromptNoticeTone
import tech.route.angelos.android.core.promptNoticePillWords
import tech.route.angelos.android.core.promptToast
import tech.route.angelos.android.core.promptToastCountWords
import tech.route.angelos.android.designsystem.LocalReduceMotion
import tech.route.angelos.android.designsystem.Motion
import tech.route.angelos.android.designsystem.NavigationLayout
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.designsystem.currentNavigationLayout
import tech.route.angelos.android.designsystem.generated.MonoTokens
import tech.route.angelos.android.model.ChatController
import tech.route.angelos.android.model.ChatPromptNotice

// The top toast: it only tells that a prompt waits in ANOTHER chat ("Approval
// needed · Deploy"); a tap opens that chat at the prompt. The open chat answers in its cards.

internal val PendingPromptKind.glyph: Int
    get() = when (this) {
        PendingPromptKind.APPROVAL -> R.drawable.ic_mono_shield
        PendingPromptKind.CLARIFY -> R.drawable.ic_mono_help
        PendingPromptKind.SUDO -> R.drawable.ic_mono_lock
        PendingPromptKind.SECRET -> R.drawable.ic_secure_key
    }

/** Keys that press a focused button: held, their repeats must not open again and again. */
internal val promptActivationKeys = setOf(
    KeyEvent.KEYCODE_ENTER, KeyEvent.KEYCODE_NUMPAD_ENTER, KeyEvent.KEYCODE_SPACE,
    KeyEvent.KEYCODE_DPAD_CENTER, KeyEvent.KEYCODE_BUTTON_A,
)

@Composable
private fun Modifier.blockRepeatedActivation(): Modifier {
    val keys = remember { PromptKeys(promptActivationKeys) }
    return onPreviewKeyEvent {
        val event = it.nativeKeyEvent
        keys.consume(event.keyCode, event.action == KeyEvent.ACTION_DOWN, event.repeatCount)
    }
}

internal class PromptToastState {
    var motion by mutableStateOf(PromptToastMotion())
    fun expand() { motion = motion.expand() }
    fun minimise() { motion = motion.minimise() }
}

// Sample the design system spring over MOVE, with an explicit end for the open gate.
private val travelSpring = FloatSpringSpec(Motion.SPRING_DAMPING, Motion.SPRING_STIFFNESS)
private val travelEasing = Easing { fraction ->
    if (fraction >= 1f) 1f else travelSpring.getValueFromNanos(
        (fraction * Motion.MOVE_MS * 1_000_000).toLong(), 0f, 1f, 0f,
    )
}

/**
 * The notices of prompts waiting in chats not on screen, newest first ([notices]): the newest one,
 * with lips under it for the rest ("2 waiting"), or a pill once minimised. [covered] while a sheet
 * or overlay is over it: it shows but takes no input.
 */
@Composable
internal fun PromptNoticeToast(
    state: PromptToastState,
    notices: List<ChatPromptNotice>,
    onOpen: (ChatPromptNotice) -> Unit,
    modifier: Modifier = Modifier,
    covered: Boolean = false,
    preferMinimised: Boolean = false,
) {
    val reduced = LocalReduceMotion.current
    val frame = state.motion.sync(notices, reduced, preferMinimised)
    SideEffect { state.motion = frame }
    val interactive = frame.showing && !covered
    BackHandler(enabled = interactive && !frame.minimised, onBack = state::minimise)
    if (frame.snapshot.isEmpty()) return
    val toast = remember(frame.snapshot, frame.minimised) {
        requireNotNull(promptToast(frame.snapshot.map { it.notice.kind }, frame.minimised))
    }
    val current = frame.snapshot[toast.target.toInt()]
    val view = LocalView.current
    LaunchedEffect(frame.active?.notice?.identity) {
        // A fresh generation with the same title is still announced, exactly once.
        @Suppress("DEPRECATION")
        frame.active?.let { view.announceForAccessibility(it.notice.title) }
    }
    val travel = remember { Animatable(0f) }
    LaunchedEffect(frame.showing, reduced) {
        travel.animateTo(
            if (frame.showing) 1f else 0f,
            if (reduced) Motion.reducedFade() else tween(Motion.MOVE_MS, easing = travelEasing),
        )
        state.motion = state.motion.moved()
    }
    // A pill can reopen while entry or a swap is still running. Each gate finishes on its own.
    val expansion = remember(frame.expanding) { Animatable(if (frame.expanding) 0f else 1f) }
    LaunchedEffect(expansion, reduced) {
        if (frame.expanding) {
            expansion.animateTo(1f, if (reduced) Motion.reducedFade() else Motion.smooth())
            state.motion = state.motion.copy(expanding = false)
        }
    }
    val swap = remember(current.notice.identity, frame.outgoing) { Animatable(if (frame.outgoing == null) 1f else 0f) }
    LaunchedEffect(swap) {
        if (frame.outgoing != null) {
            swap.animateTo(1f, Motion.smooth())
            state.motion = state.motion.copy(outgoing = null)
        }
    }
    val isPhone = currentNavigationLayout() == NavigationLayout.BottomBar
    val pillLayout = minimisedPillLayout(LocalConfiguration.current.screenWidthDp.toFloat(), isPhone)
    val inset = if (frame.minimised) 0.dp else MonoTokens.TOAST_PHONE_INSET.dp
    val maxWidth = if (frame.minimised) pillLayout.maxWidthDp.dp else MonoTokens.TOAST_MAX_WIDTH.dp
    val layer = modifier.windowInsetsPadding(WindowInsets.safeDrawing)
        .padding(start = inset, end = inset, top = MonoTokens.TOAST_TOP.dp)
        .widthIn(max = maxWidth)
        .graphicsLayer {
            // The layer knows its measured height before its first draw.
            alpha = expansion.value * if (reduced) travel.value.coerceIn(0f, 1f) else 1f
            if (!reduced) translationY = -(size.height + MonoTokens.TOAST_ENTER_EXTRA.dp.toPx()) * (1f - travel.value)
        }
        .blockRepeatedActivation()
        .then(if (frame.showing) Modifier else Modifier.clearAndSetSemantics {})
    val pill = remember(toast, current) { if (toast.minimised) promptNoticePillWords(toast, current.notice.title) else null }
    NoticeSurface(
        pill = pill,
        pillNotice = current,
        pillCompact = pillLayout.compact,
        pillCount = toast.count.toInt(),
        lips = frame.lips,
        interactive = interactive,
        onMinimise = state::minimise,
        onExpand = state::expand,
        onOpen = { if (interactive && frame.canOpen(current)) onOpen(current) },
        modifier = layer,
    ) {
        for (item in listOfNotNull(frame.outgoing, current)) {
            key(item.notice.identity) {
                val shown = item == current
                Box(
                    Modifier.graphicsLayer { alpha = if (shown) swap.value else 1f - swap.value }
                        .then(if (shown) Modifier else Modifier.clearAndSetSemantics {}),
                ) {
                    NoticeRow(item, count = if (shown) promptToastCountWords(toast) else null)
                }
            }
        }
    }
}

/** Swiping the notice up puts it away, as the chevron does. It holds nothing that scrolls. */
@Composable
private fun Modifier.swipeToMinimise(onMinimise: () -> Unit): Modifier {
    val threshold = with(LocalDensity.current) { 32.dp.toPx() }
    return pointerInput(onMinimise, threshold) {
        var drag = 0f
        detectVerticalDragGestures(
            // Every press starts from nothing: a cancelled drag never carries over.
            onDragStart = { drag = 0f },
            onDragEnd = { if (drag < -threshold) onMinimise() },
            onDragCancel = { drag = 0f },
            onVerticalDrag = { _, delta -> drag += delta },
        )
    }
}

/** A keyboard's focus shows as a ring. */
@Composable
private fun Modifier.noticeFocus(shape: Shape, ring: Color): Modifier {
    var focused by remember { mutableStateOf(false) }
    return onFocusChanged { focused = it.isFocused }.then(if (focused) Modifier.border(2.dp, ring, shape) else Modifier)
}

@Composable
private fun NoticeSurface(
    pill: String?,
    pillNotice: ChatPromptNotice,
    pillCompact: Boolean,
    pillCount: Int,
    lips: Int,
    interactive: Boolean,
    onMinimise: () -> Unit,
    onExpand: () -> Unit,
    onOpen: () -> Unit,
    modifier: Modifier,
    body: @Composable () -> Unit,
) {
    val colors = AngelosTheme.colors
    val shape = if (pill == null) RoundedCornerShape(MonoTokens.TOAST_RADIUS.dp) else CircleShape
    val shadow = if (colors.isDark) {
        Shadow(MonoTokens.TOAST_SHADOW_DARK_BLUR.dp, Color.Black.copy(alpha = MonoTokens.TOAST_SHADOW_DARK_OPACITY),
            offset = DpOffset(0.dp, MonoTokens.TOAST_SHADOW_DARK_Y.dp))
    } else {
        Shadow(MonoTokens.TOAST_SHADOW_LIGHT_BLUR.dp, Color.Black.copy(alpha = MonoTokens.TOAST_SHADOW_LIGHT_OPACITY),
            offset = DpOffset(0.dp, MonoTokens.TOAST_SHADOW_LIGHT_Y.dp))
    }
    val label = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.SemiBold)
    Box(modifier.dropShadow(shape, shadow)) {
        if (pill != null) {
            Surface(
                onClick = { if (interactive) onExpand() },
                enabled = interactive,
                shape = shape,
                color = colors.surface,
                border = BorderStroke(1.dp, colors.border),
                modifier = Modifier.noticeFocus(shape, colors.accent)
                    .semantics { contentDescription = pill }
                    .testTag("prompt-pill"),
            ) {
                Row(
                    Modifier.padding(start = 5.dp, end = if (pillCompact) 10.dp else 12.dp, top = 5.dp, bottom = 5.dp),
                    horizontalArrangement = Arrangement.spacedBy(if (pillCompact) 6.dp else 8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    NoticeGlyph(pillNotice.notice.kind, pillNotice.notice.tone, 22.dp)
                    if (pillCompact) {
                        Text(
                            pillCount.toString(),
                            style = label.copy(fontFeatureSettings = "tnum"),
                            color = colors.text,
                            maxLines = 1,
                        )
                    } else {
                        Text(pill, style = label, color = colors.text, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    }
                }
            }
            return@Box
        }
        for (index in lips downTo 1) {
            Box(Modifier.matchParentSize().padding(horizontal = (14 * index).dp)
                .offset(y = if (index == 1) 7.dp else 13.dp)
                .background(colors.surfaceAlt.copy(alpha = if (index == 1) 0.85f else 0.45f), shape))
        }
        Surface(
            onClick = onOpen,
            enabled = interactive,
            shape = shape, color = colors.surface, border = BorderStroke(1.dp, colors.border),
            modifier = Modifier.fillMaxWidth().noticeFocus(shape, colors.accent).testTag("prompt-toast")
                .semantics { isTraversalGroup = true }
                .then(if (interactive) Modifier.swipeToMinimise(onMinimise) else Modifier),
        ) {
            Row(
                Modifier.heightIn(min = 56.dp).padding(start = 10.dp, end = 6.dp, top = 8.dp, bottom = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Box(Modifier.weight(1f)) { body() }
                Text(stringResource(R.string.chat_notice_open), style = label, color = colors.accent, maxLines = 1)
                val minimise = stringResource(R.string.chat_toast_minimise)
                Box(
                    Modifier.size(32.dp).clip(CircleShape).noticeFocus(CircleShape, colors.accent)
                        .clickable(enabled = interactive, role = Role.Button) { if (interactive) onMinimise() }
                        .semantics { contentDescription = minimise }.testTag("prompt-minimise"),
                    contentAlignment = Alignment.Center,
                ) {
                    Chevron(true, Modifier.rotate(180f), size = 18.dp)
                }
            }
        }
    }
}

/** The glyph in its tone, the title ("Approval needed · Deploy") and how many wait. */
@Composable
private fun NoticeRow(item: ChatPromptNotice, count: String?) {
    val colors = AngelosTheme.colors
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        NoticeGlyph(item.notice.kind, item.notice.tone, 30.dp)
        Column(Modifier.weight(1f, fill = false)) {
            Text(
                item.notice.title, Modifier.semantics { heading() },
                style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.SemiBold),
                color = colors.text, maxLines = 2, overflow = TextOverflow.Ellipsis,
            )
            if (count != null) {
                Text(count, style = MaterialTheme.typography.labelMedium.copy(fontFeatureSettings = "tnum"),
                    color = colors.faint, maxLines = 1)
            }
        }
    }
}

/**
 * The kind's glyph on a soft disc in the notice's tone (core `prompt_notice_tone`): an approval in
 * WARNING, a password or secret in DANGER, a question on the accent's soft fill.
 */
@Composable
private fun NoticeGlyph(kind: PendingPromptKind, tone: PromptNoticeTone, diameter: Dp) {
    val colors = AngelosTheme.colors
    val (fill, ink) = when (tone) {
        PromptNoticeTone.WARNING -> colors.warning.copy(alpha = 0.16f) to colors.warning
        PromptNoticeTone.DANGER -> colors.danger.copy(alpha = 0.16f) to colors.danger
        PromptNoticeTone.NEUTRAL -> colors.accentSoft to colors.text
    }
    Box(Modifier.size(diameter).background(fill, CircleShape), contentAlignment = Alignment.Center) {
        Icon(painterResource(kind.glyph), null, Modifier.size(15.dp), tint = ink)
    }
}

/**
 * A dialog of the controller's stands over the toast. Each source is observed, so opening and
 * dismissing both recompose it: reading [ChatController.hasOpenSheet] alone only samples them.
 */
@Composable
internal fun ChatController.dialogCoversToast(): Boolean {
    val open = listOf(
        pendingConfirmation.collectAsStateWithLifecycle().value != null,
        renameRequest.collectAsStateWithLifecycle().value != null,
        projectEditor.collectAsStateWithLifecycle().value != null,
        projectFolders.collectAsStateWithLifecycle().value != null,
        repoReview.collectAsStateWithLifecycle().value != null,
        archivedChatsShown.collectAsStateWithLifecycle().value,
        messageFiles.playing.collectAsStateWithLifecycle().value != null,
        messageFiles.unopenable.collectAsStateWithLifecycle().value != null,
        trustedLinks.pending.collectAsStateWithLifecycle().value != null,
    )
    return open.any { it } || hasOpenSheet
}
