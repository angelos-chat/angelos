package tech.route.angelos.android.designsystem

import androidx.compose.ui.Modifier
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.Box
import androidx.compose.material3.Icon
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.adaptive.currentWindowAdaptiveInfoV2
import androidx.compose.material3.adaptive.navigationsuite.NavigationSuiteScaffold
import androidx.compose.material3.adaptive.navigationsuite.NavigationSuiteType
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.TextMeasurer
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.window.core.layout.WindowSizeClass

/** Horizontal room a bar item keeps on each side of its label. */
private val BarLabelInset = 4.dp

/**
 * Whether [label] reads whole in [slot] pixels at [style]: on one line, or on two broken between
 * words, with no word cut or ellipsized.
 */
internal fun labelFits(measurer: TextMeasurer, label: String, style: TextStyle, slot: Int, density: Density): Boolean {
    val words = label.split(' ').filter { it.isNotEmpty() }
    if (words.any { measurer.measure(it, style, maxLines = 1, softWrap = false, density = density).size.width > slot }) return false
    val layout = measurer.measure(label, style, maxLines = 2, constraints = Constraints(maxWidth = slot), density = density)
    return !layout.hasVisualOverflow && layout.lineCount <= 2
}

/** How the top-level destinations are reached at a window width (ANDROID-PLAN §4.2). */
enum class NavigationLayout {
    /** Compact, under 600 dp (phones): a bottom bar. */
    BottomBar,

    /** Medium and Expanded, 600–1199 dp: a navigation rail. */
    Rail,

    /** Large and Extra-large, 1200 dp and up: the rail expanded, labels beside the icons. */
    ExpandedRail,
    ;

    internal val suiteType: NavigationSuiteType
        get() = when (this) {
            BottomBar -> NavigationSuiteType.ShortNavigationBarCompact
            Rail -> NavigationSuiteType.WideNavigationRailCollapsed
            ExpandedRail -> NavigationSuiteType.WideNavigationRailExpanded
        }

    companion object {
        fun of(windowSizeClass: WindowSizeClass): NavigationLayout = when {
            windowSizeClass.isWidthAtLeastBreakpoint(WindowSizeClass.WIDTH_DP_LARGE_LOWER_BOUND) -> ExpandedRail
            windowSizeClass.isWidthAtLeastBreakpoint(WindowSizeClass.WIDTH_DP_MEDIUM_LOWER_BOUND) -> Rail
            else -> BottomBar
        }
    }
}

/** Current [NavigationLayout] for the window's width class. */
@Composable
fun currentNavigationLayout(): NavigationLayout =
    NavigationLayout.of(currentWindowAdaptiveInfoV2().windowSizeClass)

/** One top-level destination as navigation shows it. */
class NavigationDestination<T>(val key: T, val label: String, val icon: ImageVector)

/** The bar's label [style], and whether [all] items or only the [selected] one are labelled. */
private data class BarLabels(val style: TextStyle, val all: Boolean, val selected: Boolean)

/**
 * The app's frame: the destinations in a bottom bar, a rail or an expanded rail by window width
 * ([NavigationLayout]), around [content]. Names and order come from the caller (the model).
 */
@Composable
fun <T> AppNavigationSuite(
    destinations: List<NavigationDestination<T>>,
    selected: T,
    onSelect: (T) -> Unit,
    showNavigation: Boolean = true,
    content: @Composable () -> Unit,
) {
    val layout = NavigationLayout.of(currentWindowAdaptiveInfoV2().windowSizeClass)
    // Every bar label reads whole: no word is ever cut ("Capabili…"). The bar takes the largest
    // label style at which all of them fit their item, on one line or two broken between words
    // ("Command / Center"), so a 320 dp phone still names every one. When none fits (very large
    // text), only the selected item is labelled, and only if it reads whole; every other icon
    // says its full name to accessibility services.
    val typography = MaterialTheme.typography
    val styles = remember(typography) {
        listOf(
            typography.labelMedium,
            typography.labelSmall,
            typography.labelSmall.copy(fontSize = 10.sp, lineHeight = 12.sp, letterSpacing = 0.sp),
        )
    }
    val measurer = rememberTextMeasurer()
    val density = LocalDensity.current
    val widthDp = LocalConfiguration.current.screenWidthDp
    val labels = destinations.map { it.label }
    val selectedLabel = destinations.firstOrNull { it.key == selected }?.label
    val fit = remember(labels, selectedLabel, styles, widthDp, density, layout) {
        if (layout != NavigationLayout.BottomBar) return@remember BarLabels(styles.first(), all = true, selected = true)
        val item = widthDp.dp / labels.size.coerceAtLeast(1)
        val slot = with(density) { (item - BarLabelInset * 2).roundToPx() }
        styles.firstOrNull { style -> labels.all { labelFits(measurer, it, style, slot, density) } }
            ?.let { BarLabels(it, all = true, selected = true) }
            ?: BarLabels(
                styles.last(), all = false,
                selected = selectedLabel != null && labelFits(measurer, selectedLabel, styles.last(), slot, density),
            )
    }
    NavigationSuiteScaffold(
        navigationSuiteItems = {
            destinations.forEach { destination ->
                val isSelected = destination.key == selected
                val showLabel = fit.all || (isSelected && fit.selected)
                item(
                    selected = isSelected,
                    onClick = { onSelect(destination.key) },
                    icon = { Icon(destination.icon, contentDescription = destination.label.takeUnless { showLabel }) },
                    label = if (showLabel) {
                        {
                            Text(
                                destination.label,
                                style = if (layout == NavigationLayout.BottomBar) fit.style else LocalTextStyle.current,
                                textAlign = TextAlign.Center,
                                maxLines = if (layout == NavigationLayout.BottomBar) 2 else 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    } else null,
                )
            }
        },
        layoutType = if (showNavigation) layout.suiteType else NavigationSuiteType.None,
    ) {
        // The bar (or rail) already keeps clear of the system navigation bar on its side. Tell the
        // screen inside, so its own Scaffold does not leave that room a second time: a dark band
        // between the screen and the bar, the gesture bar's height (twice that with buttons).
        val handled = if (layout == NavigationLayout.BottomBar) WindowInsetsSides.Bottom else WindowInsetsSides.Start
        Box(if (showNavigation) Modifier.consumeWindowInsets(WindowInsets.navigationBars.only(handled)) else Modifier) { content() }
    }
}
