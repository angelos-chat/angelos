package tech.route.angelos.android.ui

import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.animation.Crossfade
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material3.FilledIconButton
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButtonDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.foundation.layout.height
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.draw.dropShadow
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.shadow.Shadow
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.isAltPressed
import androidx.compose.ui.input.key.isCtrlPressed
import androidx.compose.ui.input.key.isShiftPressed
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.layout.Measurable
import androidx.compose.ui.layout.MeasurePolicy
import androidx.compose.ui.layout.MeasureResult
import androidx.compose.ui.layout.MeasureScope
import androidx.compose.ui.layout.layoutId
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.res.vectorResource
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.DpOffset
import androidx.compose.ui.unit.dp
import tech.route.angelos.android.R
import tech.route.angelos.android.designsystem.Motion
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.designsystem.generated.MonoTokens
import tech.route.angelos.android.model.ChatAttachmentChip
import tech.route.angelos.android.model.ChatAttachmentDraft

/** What the composer's controls offer right now; [composerActions] decides it. */
internal data class ComposerActions(
    val canSend: Boolean,
    val showSend: Boolean,
    val send: SendKind,
    val showStop: Boolean,
    val showCancelUpload: Boolean,
    val cancelEnabled: Boolean,
    val attachEnabled: Boolean,
    val attachmentsEditable: Boolean,
    /** Steer the running turn with the draft (macOS's Steer beside Stop). */
    val showSteer: Boolean = false,
    val steerEnabled: Boolean = false,
) {
    /**
     * [Queue]: the send goes behind the running turn. [Loading]: the chat's new messages are on
     * their way (§3o.C); a loading mark stands in Send's place and nothing can be sent.
     */
    enum class SendKind { Send, Sending, Retry, Queue, Loading }
}

/**
 * Build 5's rules, with macOS's Steer and queue. A running turn always shows Stop. With an empty
 * draft it is the only control; a plain text draft adds Steer (into the turn) and Queue (after it);
 * a `/command` stays sendable beside Stop. Files wait for the turn to end. While staged
 * attachments prepare to send, one Cancel replaces everything. While the chat's new messages load
 * ([loading], §3o.C) the loading mark takes Send's place, beside Stop when a turn runs.
 */
internal fun composerActions(
    draft: String,
    attachments: ChatAttachmentDraft,
    connected: Boolean,
    transcriptReady: Boolean,
    running: Boolean,
    awaitingTurn: Boolean,
    sending: Boolean,
    steering: Boolean = false,
    loading: Boolean = false,
): ComposerActions {
    val composerConnected = connected && transcriptReady
    val isCommand = draft.trimStart().startsWith("/")
    val duringTurn = running && !isCommand && draft.isNotBlank() && attachments.items.isEmpty()
    val canSend = composerConnected && when {
        isCommand -> attachments.commandsAllowed
        running -> duringTurn && !sending && attachments.canSend
        else -> !sending && attachments.canSend && (draft.isNotBlank() || attachments.items.isNotEmpty())
    }
    val canStop = connected && (running || awaitingTurn)
    val retry = !isCommand && attachments.items.isNotEmpty() && (attachments.error != null ||
        attachments.items.any { it.stage == ChatAttachmentChip.Stage.Failed && it.total > 0 })
    val editable = !sending && !attachments.preparingSend && !attachments.blocked
    return ComposerActions(
        canSend = canSend && !loading,
        showSend = !attachments.preparingSend && (loading || !canStop || isCommand || duringTurn),
        send = when {
            loading -> ComposerActions.SendKind.Loading
            sending && !canStop && !isCommand -> ComposerActions.SendKind.Sending
            retry -> ComposerActions.SendKind.Retry
            duringTurn -> ComposerActions.SendKind.Queue
            else -> ComposerActions.SendKind.Send
        },
        showStop = !attachments.preparingSend && canStop,
        showCancelUpload = attachments.preparingSend,
        cancelEnabled = !attachments.cancelling,
        attachEnabled = composerConnected && editable && !attachments.picking,
        attachmentsEditable = editable,
        showSteer = !attachments.preparingSend && duringTurn,
        steerEnabled = composerConnected && !steering,
    )
}

/**
 * The one-to-one chat composer, shaped like the ChatGPT and Claude mobile composers: a single
 * rounded container docked above the keyboard, staged [attachments] on top, the field (up to six
 * lines, then it scrolls) in the middle, and a row with [attachButton] at the start and Steer and
 * the round Send / Stop at the end. The [pills] (profile, model, approval mode) sit in that row
 * between them where they fit beside the widest controls a turn shows (Steer, Stop, Queue); on a
 * narrower composer, under [PILLS_INLINE_MIN_WIDTH] or with longer pills, they take a row of their
 * own above the field, so neither the pills nor the controls are ever squeezed or covered
 * ([ComposerLayout]). Either row scrolls sideways if it must. Enter sends from a hardware keyboard;
 * Shift+Enter adds a line; Ctrl+V goes to [onPasteKey] first, which takes it when the clipboard
 * holds an image. A group room uses it too, with no pills, its own [placeholder] and [fieldTag],
 * and [enabled] off while its send is unconfirmed.
 */
@Composable
internal fun ChatComposerBox(
    draft: String,
    onDraftChange: (String) -> Unit,
    actions: ComposerActions,
    onSend: () -> Unit,
    onStop: () -> Unit,
    onCancelUpload: () -> Unit,
    attachButton: @Composable () -> Unit,
    modifier: Modifier = Modifier,
    focusRequester: FocusRequester = remember { FocusRequester() },
    attachments: @Composable () -> Unit = {},
    placeholder: String = stringResource(R.string.chat_message),
    fieldTag: String = "chat-composer",
    enabled: Boolean = true,
    pills: @Composable RowScope.() -> Unit = {},
    onSteer: () -> Unit = {},
    onPasteKey: () -> Boolean = { false },
    draftSending: Boolean = false,
) {
    // The pill (spec §7.2): SURFACE on a hairline, a soft shadow beneath; focused, the line
    // turns to the accent's and a faint ring glows around it.
    val colors = AngelosTheme.colors
    var focused by remember { mutableStateOf(false) }
    val glow by animateFloatAsState(if (focused) 1f else 0f, Motion.smooth(Motion.QUICK_MS), label = "composer-glow")
    val line by animateColorAsState(if (focused) colors.accentLine else colors.border, Motion.smooth(Motion.QUICK_MS), label = "composer-line")
    // Buttons that come once the composer is on screen pop in; the ones it opens with do not.
    var settled by remember { mutableStateOf(false) }
    LaunchedEffect(Unit) { settled = true }
    Surface(
        modifier = modifier.fillMaxWidth().padding(start = 12.dp, end = 12.dp, top = ComposerTopInset, bottom = 8.dp)
            .dropShadow(ComposerShape, if (colors.isDark) DarkComposerShadow else LightComposerShadow)
            .dropShadow(ComposerShape) {
                radius = 24.dp.toPx()
                spread = 2.dp.toPx()
                color = colors.accentSoft
                alpha = glow
            }
            .testTag("chat-composer-box"),
        shape = ComposerShape,
        color = colors.surface,
        border = BorderStroke(1.dp, line),
    ) {
        // The widest controls a turn shows: Steer, then Stop and Queue (48dp targets each).
        val steerLabel = stringResource(R.string.chat_composer_steer)
        val buttonText = MaterialTheme.typography.labelLarge
        val measurer = rememberTextMeasurer()
        val density = LocalDensity.current
        val widestControls = remember(steerLabel, buttonText, density) {
            val steer = maxOf(
                measurer.measure(steerLabel, buttonText, maxLines = 1).size.width + with(density) { 28.dp.roundToPx() },
                with(density) { 58.dp.roundToPx() },
            )
            steer + with(density) { (2 * 48 + 2 * 4).dp.roundToPx() }
        }
        val measurePolicy = remember(widestControls) { ComposerLayout(widestControls) }
        Layout(
            content = {
                Column(Modifier.layoutId(ComposerSlot.Attachments)) { attachments() }
                // Never wider than the room it is given: the field and the controls keep their place.
                Row(
                    Modifier.layoutId(ComposerSlot.Pills).composerScroll().testTag("composer-pills"),
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    content = pills,
                )
                val textStyle = MaterialTheme.typography.bodyLarge.copy(color = MaterialTheme.colorScheme.onSurface)
                BasicTextField(
                    value = draft,
                    onValueChange = onDraftChange,
                    modifier = Modifier.layoutId(ComposerSlot.Field).fillMaxWidth().focusRequester(focusRequester)
                        .alpha(if (draftSending) 0.55f else 1f)
                        .onFocusChanged { focused = it.isFocused }
                        .onPreviewKeyEvent { event ->
                            val paste = (event.key == Key.V && event.isCtrlPressed && !event.isAltPressed) ||
                                (event.key == Key.Insert && event.isShiftPressed)
                            if (paste) return@onPreviewKeyEvent event.type == KeyEventType.KeyDown && onPasteKey()
                            val enter = event.key == Key.Enter || event.key == Key.NumPadEnter
                            if (!enter || event.isShiftPressed || event.isCtrlPressed || event.isAltPressed) {
                                return@onPreviewKeyEvent false
                            }
                            if (event.type == KeyEventType.KeyDown && actions.canSend && !draftSending) onSend()
                            true
                        }
                        .testTag(fieldTag),
                    enabled = enabled,
                    readOnly = draftSending,
                    textStyle = textStyle,
                    // Sentences start with a capital, as in any messaging app; Enter stays a new line.
                    keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Sentences),
                    cursorBrush = SolidColor(MaterialTheme.colorScheme.primary),
                    maxLines = 6,
                    decorationBox = { field ->
                        Box(Modifier.padding(start = 18.dp, end = 18.dp, top = 14.dp, bottom = 4.dp)) {
                            if (draft.isEmpty()) {
                                Text(
                                    placeholder,
                                    style = textStyle,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                            field()
                        }
                    },
                )
                Box(Modifier.layoutId(ComposerSlot.Attach)) { attachButton() }
                Row(
                    Modifier.layoutId(ComposerSlot.Actions),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    if (actions.showSteer) {
                        // README §2: a SURFACE_ALT pill, 32 high, caption SemiBold, with the steer glyph;
                        // a finger still gets 48.
                        Surface(
                            onClick = onSteer,
                            enabled = actions.steerEnabled,
                            shape = CircleShape,
                            color = colors.surfaceAlt,
                            contentColor = if (actions.steerEnabled) colors.text else colors.muted,
                            modifier = Modifier.height(32.dp).testTag("composer-steer"),
                        ) {
                            Row(
                                Modifier.padding(horizontal = 12.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(5.dp),
                            ) {
                                Icon(painterResource(R.drawable.ic_mono_steer), null, Modifier.size(14.dp))
                                Text(steerLabel, maxLines = 1, style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.SemiBold))
                            }
                        }
                    }
                    if (actions.showCancelUpload) {
                        val label = if (actions.cancelEnabled) R.string.chat_attachment_cancel_upload else R.string.chat_attachment_cancelling
                        ComposerCircleButton(Icons.Filled.Close, stringResource(label), actions.cancelEnabled, onCancelUpload, enter = settled)
                    }
                    if (actions.showStop) {
                        ComposerCircleButton(
                            ImageVector.vectorResource(R.drawable.ic_chat_stop), stringResource(R.string.chat_composer_stop), true, onStop,
                            Modifier.testTag("composer-stop"), enter = settled, halo = true,
                        )
                    }
                    if (actions.showSend || draftSending) {
                        val reduceMotion = AngelosTheme.reduceMotion
                        // §3o.C: while new messages load, the same ring stands in Send's place.
                        val loadingNew = !draftSending && actions.showSend && actions.send == ComposerActions.SendKind.Loading
                        val loadingLabel = stringResource(R.string.chat_composer_loading)
                        Crossfade(
                            targetState = draftSending || loadingNew,
                            animationSpec = tween(durationMillis = if (reduceMotion) 120 else 150),
                            label = "draft-send-morph",
                        ) { sending ->
                            if (sending) {
                                Box(
                                    modifier = Modifier.size(48.dp)
                                        .then(
                                            if (loadingNew) {
                                                Modifier.semantics { contentDescription = loadingLabel }.testTag("composer-send-loading")
                                            } else {
                                                Modifier.testTag("composer-send-ring")
                                            },
                                        ),
                                    contentAlignment = Alignment.Center,
                                ) {
                                if (reduceMotion) {
                                    CircularProgressIndicator(
                                        progress = { 0.72f },
                                        modifier = Modifier.size(20.dp),
                                        strokeWidth = 2.dp,
                                        color = colors.accent,
                                    )
                                } else {
                                    CircularProgressIndicator(
                                        modifier = Modifier.size(20.dp),
                                        strokeWidth = 2.dp,
                                        color = colors.accent,
                                    )
                                }
                                }
                            } else {
                                val (icon, label) = when (actions.send) {
                                    ComposerActions.SendKind.Retry -> Icons.Filled.Refresh to R.string.chat_retry
                                    ComposerActions.SendKind.Sending -> ImageVector.vectorResource(R.drawable.ic_chat_send) to R.string.chat_composer_sending
                                    ComposerActions.SendKind.Send -> ImageVector.vectorResource(R.drawable.ic_chat_send) to R.string.chat_send
                                    ComposerActions.SendKind.Queue -> ImageVector.vectorResource(R.drawable.ic_chat_send) to R.string.chat_composer_queue
                                    ComposerActions.SendKind.Loading -> ImageVector.vectorResource(R.drawable.ic_chat_send) to R.string.chat_composer_loading
                                }
                                ComposerCircleButton(icon, stringResource(label), actions.canSend, onSend, Modifier.testTag("composer-send"), enter = settled)
                            }
                        }
                    }
                }
            },
            measurePolicy = measurePolicy,
        )
    }
}

/** Surface already clips both rows to ComposerShape. Mask only the scrollable content. */
@Composable
internal fun Modifier.composerScroll(): Modifier {
    val scroll = rememberScrollState()
    return scrollFades(scroll).horizontalScroll(scroll)
}

internal fun Modifier.scrollFades(scroll: androidx.compose.foundation.gestures.ScrollableState): Modifier =
    graphicsLayer { compositingStrategy = CompositingStrategy.Offscreen }
        .drawWithContent {
            drawContent()
            val rtl = layoutDirection == LayoutDirection.Rtl
            val fade = minOf(14.dp.toPx(), size.width / 2)
            if (fade > 0 && (if (rtl) scroll.canScrollForward else scroll.canScrollBackward)) {
                drawRect(
                    Brush.horizontalGradient(listOf(Color.Transparent, Color.Black), endX = fade),
                    blendMode = BlendMode.DstIn,
                )
            }
            if (fade > 0 && (if (rtl) scroll.canScrollBackward else scroll.canScrollForward)) {
                drawRect(
                    Brush.horizontalGradient(listOf(Color.Black, Color.Transparent), startX = size.width - fade),
                    blendMode = BlendMode.DstIn,
                )
            }
        }

/** Below this the pills always take their own row: two pills and a turn's controls cannot share it. */
internal val PILLS_INLINE_MIN_WIDTH = 360.dp

internal val ComposerTopInset = 4.dp

private enum class ComposerSlot { Attachments, Pills, Field, Attach, Actions }

/**
 * [ChatComposerBox]'s rows. The pills share the bottom row only when their natural width fits
 * beside attach and [widestControls] (so typing during a turn, which adds Steer, never moves them)
 * on a composer at least [PILLS_INLINE_MIN_WIDTH] wide; otherwise they go on a row above the field.
 * Placed relative to the layout direction, so right to left mirrors it.
 */
private class ComposerLayout(private val widestControls: Int) : MeasurePolicy {
    override fun MeasureScope.measure(measurables: List<Measurable>, constraints: Constraints): MeasureResult {
        fun slot(id: ComposerSlot) = measurables.first { it.layoutId == id }
        val width = constraints.maxWidth
        val gap = 4.dp.roundToPx()
        val rowStart = 4.dp.roundToPx()
        val rowEnd = 8.dp.roundToPx()
        val rowBottom = 4.dp.roundToPx()
        val loose = Constraints(maxWidth = width)
        val attachments = slot(ComposerSlot.Attachments).measure(Constraints.fixedWidth(width))
        val field = slot(ComposerSlot.Field).measure(Constraints.fixedWidth(width))
        val attach = slot(ComposerSlot.Attach).measure(loose)
        val actions = slot(ComposerSlot.Actions).measure(loose)
        val pillsSlot = slot(ComposerSlot.Pills)
        val pillsWidth = pillsSlot.maxIntrinsicWidth(Constraints.Infinity)
        val beside = width - rowStart - rowEnd - attach.width - 2 * gap
        val inline = pillsWidth == 0 ||
            (width >= PILLS_INLINE_MIN_WIDTH.roundToPx() && pillsWidth <= beside - maxOf(actions.width, widestControls))
        val inset = 10.dp.roundToPx()
        val pills = pillsSlot.measure(
            Constraints(maxWidth = if (inline) (beside - actions.width).coerceAtLeast(0) else (width - 2 * inset).coerceAtLeast(0)),
        )
        val pillsRow = if (inline) 0 else pills.height + gap
        val bottomRow = maxOf(attach.height, actions.height, if (inline) pills.height else 0)
        val height = pillsRow + attachments.height + field.height + bottomRow + rowBottom
        return layout(width, height) {
            var y = 0
            if (!inline) {
                pills.placeRelative(inset, gap)
                y += pillsRow
            }
            attachments.placeRelative(0, y)
            y += attachments.height
            field.placeRelative(0, y)
            y += field.height
            attach.placeRelative(rowStart, y + (bottomRow - attach.height) / 2)
            if (inline) pills.placeRelative(rowStart + attach.width + gap, y + (bottomRow - pills.height) / 2)
            actions.placeRelative(width - rowEnd - actions.width, y + (bottomRow - actions.height) / 2)
        }
    }
}

private val ComposerShape = RoundedCornerShape(MonoTokens.COMPOSER_RADIUS.dp)
private val DarkComposerShadow = Shadow(
    radius = MonoTokens.COMPOSER_SHADOW_DARK_BLUR.dp,
    color = Color.Black.copy(alpha = MonoTokens.COMPOSER_SHADOW_DARK_OPACITY),
    offset = DpOffset(0.dp, MonoTokens.COMPOSER_SHADOW_DARK_Y.dp),
)
private val LightComposerShadow = Shadow(
    radius = MonoTokens.COMPOSER_SHADOW_LIGHT_BLUR.dp,
    color = Color.Black.copy(alpha = MonoTokens.COMPOSER_SHADOW_LIGHT_OPACITY),
    offset = DpOffset(0.dp, MonoTokens.COMPOSER_SHADOW_LIGHT_Y.dp),
)

/**
 * A round action at the composer's end (spec §7.2): one it can run is filled with the accent, its
 * glyph in the on-accent colour; one it cannot (an empty draft's Send) is a muted glyph on the
 * raised layer. A glyph that changes swaps in turning and growing on the bounce; [enter] pops a
 * button in as it comes. [halo] rings it (Stop). Reduce motion: the glyph fades.
 */
@Composable
private fun ComposerCircleButton(
    icon: ImageVector,
    label: String,
    enabled: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enter: Boolean = false,
    halo: Boolean = false,
) {
    val colors = AngelosTheme.colors
    val reduce = AngelosTheme.reduceMotion
    val container by animateColorAsState(if (enabled) colors.accent else colors.surfaceAlt, Motion.smooth(Motion.QUICK_MS), label = "composer-button")
    val content by animateColorAsState(if (enabled) colors.onAccent else colors.muted, Motion.smooth(Motion.QUICK_MS), label = "composer-glyph")
    val glyph = remember { Animatable(if (enter) 0f else 1f) }
    val shown = remember { arrayOfNulls<Any>(1) }
    LaunchedEffect(icon, enabled) {
        val previous = shown[0]
        shown[0] = icon to enabled
        if (previous == null && !enter) return@LaunchedEffect
        glyph.snapTo(0f)
        glyph.animateTo(1f, if (reduce) Motion.reducedFade() else Motion.bounce())
    }
    Box(contentAlignment = Alignment.Center) {
        if (halo) {
            Box(
                Modifier.size(48.dp).graphicsLayer { alpha = glyph.value.coerceIn(0f, 1f) }
                    .background(colors.accent.copy(alpha = MonoTokens.STOP_HALO_OPACITY), CircleShape),
            )
        }
        FilledIconButton(
            onClick = onClick,
            modifier = modifier,
            enabled = enabled,
            shape = CircleShape,
            colors = IconButtonDefaults.filledIconButtonColors(
                containerColor = container,
                contentColor = content,
                disabledContainerColor = container,
                disabledContentColor = content,
            ),
        ) {
            Icon(
                icon, contentDescription = label,
                modifier = Modifier.size(20.dp).graphicsLayer {
                    val p = glyph.value
                    alpha = p.coerceIn(0f, 1f)
                    if (!reduce) {
                        scaleX = 0.4f + 0.6f * p
                        scaleY = scaleX
                        rotationZ = -90f * (1f - p)
                    }
                },
            )
        }
    }
}
