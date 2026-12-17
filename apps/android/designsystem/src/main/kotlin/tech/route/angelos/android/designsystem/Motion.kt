package tech.route.angelos.android.designsystem

import android.content.Context
import android.database.ContentObserver
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.animation.core.Easing
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.SpringSpec
import androidx.compose.animation.core.TweenSpec
import androidx.compose.animation.core.spring as springSpec
import androidx.compose.animation.core.tween
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.platform.LocalContext
import tech.route.angelos.android.designsystem.generated.MonoTokens

/**
 * The shared motion tokens (design spec §2), the same curves desktop and iOS use. [spring] is the
 * default for arrivals, expansions and chevrons; [bounce] is for the signature moments only (the
 * send button's glyph swap, the ✓ on a finished tool). Under [LocalReduceMotion] everything is a
 * fade of at most [REDUCED_MS], with nothing travelling or spinning. The numbers are the core's,
 * generated into [MonoTokens].
 */
object Motion {
    /** ζ 0.88, ω 11.5 over a 420 ms move. */
    const val SPRING_DAMPING = MonoTokens.SPRING_DAMPING
    const val SPRING_STIFFNESS = MonoTokens.SPRING_STIFFNESS

    /** ζ 0.62, ω 13 over a 420 ms move: ~8 % overshoot. */
    const val BOUNCE_DAMPING = MonoTokens.BOUNCE_DAMPING
    const val BOUNCE_STIFFNESS = MonoTokens.BOUNCE_STIFFNESS

    /** Hover, press, colour. */
    const val MICRO_MS = MonoTokens.MICRO_MS

    /** Chips, icon swaps. */
    const val QUICK_MS = MonoTokens.QUICK_MS

    /** Arrivals, sheets, expansions. */
    const val MOVE_MS = MonoTokens.MOVE_MS

    /** The empty state, a first send. */
    const val HERO_MS = MonoTokens.HERO_MS

    /** Each streamed chunk's fade in. */
    const val WORD_MS = MonoTokens.WORD_MS

    /** The longest fade under reduce motion. */
    const val REDUCED_MS = MonoTokens.REDUCED_MS

    /** One turn of the busy ring. */
    const val BUSY_TURN_MS = MonoTokens.BUSY_TURN_MS

    /** One sweep of the "Thinking" shimmer. */
    const val SHIMMER_MS = MonoTokens.SHIMMER_MS

    /** One beat of a running tool's dot. */
    const val PULSE_MS = MonoTokens.PULSE_MS

    /** Between the empty state's chips. */
    const val STAGGER_MS = MonoTokens.STAGGER_MS

    /** Quartic-ish ease-out: desktop's `smooth()`, iOS's `.timingCurve(0.25, 1, 0.5, 1)`. */
    val SmoothEasing: Easing =
        CubicBezierEasing(MonoTokens.SMOOTH_X1, MonoTokens.SMOOTH_Y1, MonoTokens.SMOOTH_X2, MonoTokens.SMOOTH_Y2)

    fun <T> spring(visibilityThreshold: T? = null): SpringSpec<T> =
        springSpec(SPRING_DAMPING, SPRING_STIFFNESS, visibilityThreshold)

    fun <T> bounce(visibilityThreshold: T? = null): SpringSpec<T> =
        springSpec(BOUNCE_DAMPING, BOUNCE_STIFFNESS, visibilityThreshold)

    fun <T> smooth(durationMillis: Int = QUICK_MS, delayMillis: Int = 0): TweenSpec<T> =
        tween(durationMillis, delayMillis, SmoothEasing)

    /** The only motion reduce motion keeps: a short linear fade. */
    fun <T> reducedFade(): TweenSpec<T> = tween(REDUCED_MS, easing = LinearEasing)

    /** Android's reduce motion: "Remove animations" sets the animator duration scale to 0. */
    fun isReduced(animatorDurationScale: Float): Boolean = animatorDurationScale == 0f

    fun isReduced(context: Context): Boolean = isReduced(
        Settings.Global.getFloat(context.contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f),
    )
}

/** Whether the system asks for reduced motion; provided by [AngelosTheme]. */
val LocalReduceMotion = staticCompositionLocalOf { false }

/** [Motion.isReduced], following the setting while the screen is shown. */
@Composable
internal fun rememberReduceMotion(): Boolean {
    val context = LocalContext.current
    var reduced by remember(context) { mutableStateOf(Motion.isReduced(context)) }
    DisposableEffect(context) {
        val observer = object : ContentObserver(Handler(Looper.getMainLooper())) {
            override fun onChange(selfChange: Boolean) {
                reduced = Motion.isReduced(context)
            }
        }
        val resolver = context.contentResolver
        resolver.registerContentObserver(Settings.Global.getUriFor(Settings.Global.ANIMATOR_DURATION_SCALE), false, observer)
        onDispose { resolver.unregisterContentObserver(observer) }
    }
    return reduced
}
