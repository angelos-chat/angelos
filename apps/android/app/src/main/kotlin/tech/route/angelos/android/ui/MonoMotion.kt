package tech.route.angelos.android.ui

import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.AnimationSpec
import androidx.compose.animation.core.snap
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.ReadOnlyComposable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.animation.core.VisibilityThreshold
import androidx.compose.ui.unit.IntSize
import tech.route.angelos.android.designsystem.LocalReduceMotion
import tech.route.angelos.android.designsystem.Motion

// The chat's shared transitions (spec §2): a height that opens on the spring, or a short fade
// when the system asks for reduced motion.

@Composable
@ReadOnlyComposable
internal fun springExpand(): EnterTransition = if (LocalReduceMotion.current) {
    fadeIn(Motion.reducedFade())
} else {
    expandVertically(Motion.spring(IntSize.VisibilityThreshold)) + fadeIn(Motion.smooth())
}

@Composable
@ReadOnlyComposable
internal fun springCollapse(): ExitTransition = if (LocalReduceMotion.current) {
    fadeOut(Motion.reducedFade())
} else {
    shrinkVertically(Motion.spring(IntSize.VisibilityThreshold)) + fadeOut(Motion.smooth(Motion.MICRO_MS))
}

/** A chevron's turn: on the spring, or at once under reduce motion (nothing spins). */
@Composable
@ReadOnlyComposable
internal fun <T> turnSpec(): AnimationSpec<T> = if (LocalReduceMotion.current) snap() else Motion.spring()

/**
 * A mark that pops in (spec §7.4: the ✓ on a finished tool): from 30 % and clear to full size on
 * the [bounce][Motion.bounce], once, when [animate] turns true. Reduce motion: a short fade.
 */
@Composable
internal fun Modifier.popIn(animate: Boolean): Modifier {
    val reduce = LocalReduceMotion.current
    val progress = remember { Animatable(if (animate) 0f else 1f) }
    LaunchedEffect(animate) {
        if (!animate) return@LaunchedEffect
        progress.snapTo(0f)
        progress.animateTo(1f, if (reduce) Motion.reducedFade() else Motion.bounce())
    }
    return graphicsLayer {
        val p = progress.value
        alpha = p.coerceIn(0f, 1f)
        if (!reduce) {
            scaleX = 0.3f + 0.7f * p
            scaleY = scaleX
        }
    }
}
