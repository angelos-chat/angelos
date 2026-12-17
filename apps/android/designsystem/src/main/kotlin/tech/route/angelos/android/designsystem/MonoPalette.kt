package tech.route.angelos.android.designsystem

import androidx.compose.material3.ColorScheme
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import tech.route.angelos.android.designsystem.generated.MonoTokens

/** One colour token of the Grok Mono palette: its light and its dark value. */
@Immutable
class MonoToken(val name: String, val light: Color, val dark: Color) {
    fun of(dark: Boolean): Color = if (dark) this.dark else light
}

/** A token from its generated `0xAARRGGBB` values. */
private fun token(name: String, light: Long, dark: Long) = MonoToken(name, Color(light), Color(dark))

/**
 * The Grok Mono colour tokens (design spec §1), the same on desktop, iOS and Android: black and
 * white, with a graphite dark mode whose layers stay visible (window < sidebar < surface < raised).
 * Semantic colours stay coloured. A translucent token is the ink (light) or white (dark) at a
 * stated opacity. The values are the core's, generated into [MonoTokens]
 * (scripts/generate-design-kit.sh), where the spec table and its contrast are tested.
 */
object MonoPalette {
    val Window = token("WINDOW", MonoTokens.WINDOW_LIGHT, MonoTokens.WINDOW_DARK)
    val Sidebar = token("SIDEBAR", MonoTokens.SIDEBAR_LIGHT, MonoTokens.SIDEBAR_DARK)
    val Surface = token("SURFACE", MonoTokens.SURFACE_LIGHT, MonoTokens.SURFACE_DARK)
    val SurfaceAlt = token("SURFACE_ALT", MonoTokens.SURFACE_ALT_LIGHT, MonoTokens.SURFACE_ALT_DARK)
    val Text = token("TEXT", MonoTokens.TEXT_LIGHT, MonoTokens.TEXT_DARK)
    val Muted = token("MUTED", MonoTokens.MUTED_LIGHT, MonoTokens.MUTED_DARK)
    val Faint = token("FAINT", MonoTokens.FAINT_LIGHT, MonoTokens.FAINT_DARK)
    val Border = token("BORDER", MonoTokens.BORDER_LIGHT, MonoTokens.BORDER_DARK)
    val Accent = token("ACCENT", MonoTokens.ACCENT_LIGHT, MonoTokens.ACCENT_DARK)
    val OnAccent = token("ON_ACCENT", MonoTokens.ON_ACCENT_LIGHT, MonoTokens.ON_ACCENT_DARK)
    val Danger = token("DANGER", MonoTokens.DANGER_LIGHT, MonoTokens.DANGER_DARK)
    val Warning = token("WARNING", MonoTokens.WARNING_LIGHT, MonoTokens.WARNING_DARK)
    val Success = token("SUCCESS", MonoTokens.SUCCESS_LIGHT, MonoTokens.SUCCESS_DARK)
    val Hover = token("HOVER", MonoTokens.HOVER_LIGHT, MonoTokens.HOVER_DARK)
    val Selected = token("SELECTED", MonoTokens.SELECTED_LIGHT, MonoTokens.SELECTED_DARK)
    val AccentSoft = token("ACCENT_SOFT", MonoTokens.ACCENT_SOFT_LIGHT, MonoTokens.ACCENT_SOFT_DARK)
    val AccentLine = token("ACCENT_LINE", MonoTokens.ACCENT_LINE_LIGHT, MonoTokens.ACCENT_LINE_DARK)
    val Selection = token("SELECTION", MonoTokens.SELECTION_LIGHT, MonoTokens.SELECTION_DARK)
    val Code = token("CODE", MonoTokens.CODE_LIGHT, MonoTokens.CODE_DARK)
    val Scrim = token("SCRIM", MonoTokens.SCRIM_LIGHT, MonoTokens.SCRIM_DARK)

    /** Every token, in the spec's order. */
    val all: List<MonoToken> = listOf(
        Window, Sidebar, Surface, SurfaceAlt, Text, Muted, Faint, Border, Accent, OnAccent,
        Danger, Warning, Success, Hover, Selected, AccentSoft, AccentLine, Selection, Code, Scrim,
    )

    /** DANGER over WINDOW (10 % light, 16 % dark), made opaque: Material's error container. */
    internal val ErrorContainer = MonoToken("ERROR_CONTAINER", Color(0xFFF8E8E8), Color(0xFF372527))
}

/**
 * The Material 3 scheme built from [MonoPalette] (spec §1 mapping): ACCENT → primary, on-accent →
 * onPrimary, WINDOW → background and surface, SIDEBAR → surfaceContainerLow, SURFACE →
 * surfaceContainer, SURFACE_ALT → surfaceContainerHigh. Every other role is set from a token too,
 * so no component falls back to Material's baseline purple. BORDER, one step past SURFACE_ALT in
 * both modes, ends the container ladder as surfaceContainerHighest.
 */
internal fun monoColorScheme(dark: Boolean): ColorScheme {
    fun MonoToken.v() = of(dark)
    val text = MonoPalette.Text.v()
    val window = MonoPalette.Window.v()
    val surfaceAlt = MonoPalette.SurfaceAlt.v()
    // Fixed roles are the same in both modes by definition: the light raised layer and its ink.
    val fixed = MonoPalette.SurfaceAlt.light
    val fixedDim = MonoPalette.Selected.light
    val onFixed = MonoPalette.Text.light
    val onFixedVariant = MonoPalette.Muted.light
    return ColorScheme(
        primary = MonoPalette.Accent.v(),
        onPrimary = MonoPalette.OnAccent.v(),
        primaryContainer = surfaceAlt,
        onPrimaryContainer = text,
        inversePrimary = MonoPalette.Accent.of(!dark),
        secondary = MonoPalette.Muted.v(),
        onSecondary = window,
        secondaryContainer = MonoPalette.Selected.v(),
        onSecondaryContainer = text,
        tertiary = MonoPalette.Accent.v(),
        onTertiary = MonoPalette.OnAccent.v(),
        tertiaryContainer = surfaceAlt,
        onTertiaryContainer = text,
        background = window,
        onBackground = text,
        surface = window,
        onSurface = text,
        surfaceVariant = surfaceAlt,
        onSurfaceVariant = MonoPalette.Muted.v(),
        surfaceTint = MonoPalette.Accent.v(),
        inverseSurface = text,
        inverseOnSurface = window,
        error = MonoPalette.Danger.v(),
        onError = MonoPalette.OnAccent.v(),
        errorContainer = MonoPalette.ErrorContainer.v(),
        onErrorContainer = MonoPalette.Danger.v(),
        outline = MonoPalette.Faint.v(),
        outlineVariant = MonoPalette.Border.v(),
        scrim = Color.Black,
        surfaceBright = if (dark) surfaceAlt else window,
        surfaceContainer = MonoPalette.Surface.v(),
        surfaceContainerHigh = surfaceAlt,
        surfaceContainerHighest = MonoPalette.Border.v(),
        surfaceContainerLow = MonoPalette.Sidebar.v(),
        surfaceContainerLowest = window,
        surfaceDim = if (dark) window else surfaceAlt,
        primaryFixed = fixed,
        primaryFixedDim = fixedDim,
        onPrimaryFixed = onFixed,
        onPrimaryFixedVariant = onFixedVariant,
        secondaryFixed = fixed,
        secondaryFixedDim = fixedDim,
        onSecondaryFixed = onFixed,
        onSecondaryFixedVariant = onFixedVariant,
        tertiaryFixed = fixed,
        tertiaryFixedDim = fixedDim,
        onTertiaryFixed = onFixed,
        onTertiaryFixedVariant = onFixedVariant,
    )
}

/**
 * The tokens Material's scheme has no role for (hover, the solid selected row, the accent line,
 * inline code, the warning and success colours…), from [AngelosTheme.colors]. With the brand
 * palette they are [MonoPalette]'s; with wallpaper colours they follow the dynamic scheme.
 */
@Immutable
class AngelosColors(
    val window: Color,
    val sidebar: Color,
    val surface: Color,
    val surfaceAlt: Color,
    val text: Color,
    val muted: Color,
    val faint: Color,
    val border: Color,
    val accent: Color,
    val onAccent: Color,
    val danger: Color,
    val warning: Color,
    val success: Color,
    val hover: Color,
    val selected: Color,
    val accentSoft: Color,
    val accentLine: Color,
    val selection: Color,
    val code: Color,
    val scrim: Color,
    /** Dark mode: the composer's soft shadow shows only there. */
    val isDark: Boolean,
) {
    companion object {
        fun mono(dark: Boolean): AngelosColors {
            fun MonoToken.v() = of(dark)
            return AngelosColors(
                window = MonoPalette.Window.v(), sidebar = MonoPalette.Sidebar.v(),
                surface = MonoPalette.Surface.v(), surfaceAlt = MonoPalette.SurfaceAlt.v(),
                text = MonoPalette.Text.v(), muted = MonoPalette.Muted.v(), faint = MonoPalette.Faint.v(),
                border = MonoPalette.Border.v(), accent = MonoPalette.Accent.v(), onAccent = MonoPalette.OnAccent.v(),
                danger = MonoPalette.Danger.v(), warning = MonoPalette.Warning.v(), success = MonoPalette.Success.v(),
                hover = MonoPalette.Hover.v(), selected = MonoPalette.Selected.v(),
                accentSoft = MonoPalette.AccentSoft.v(), accentLine = MonoPalette.AccentLine.v(),
                selection = MonoPalette.Selection.v(), code = MonoPalette.Code.v(), scrim = MonoPalette.Scrim.v(),
                isDark = dark,
            )
        }

        /** The same roles read from a wallpaper scheme; only warning and success keep the brand's. */
        fun from(scheme: ColorScheme, dark: Boolean): AngelosColors {
            val tint = if (dark) Color.White else scheme.onSurface
            return AngelosColors(
                window = scheme.surface, sidebar = scheme.surfaceContainerLow,
                surface = scheme.surfaceContainer, surfaceAlt = scheme.surfaceContainerHigh,
                text = scheme.onSurface, muted = scheme.onSurfaceVariant, faint = scheme.onSurfaceVariant,
                border = scheme.outlineVariant, accent = scheme.primary, onAccent = scheme.onPrimary,
                danger = scheme.error, warning = MonoPalette.Warning.of(dark), success = MonoPalette.Success.of(dark),
                hover = tint.copy(alpha = if (dark) 0.05f else 0.04f), selected = scheme.secondaryContainer,
                accentSoft = scheme.primary.copy(alpha = if (dark) 0.08f else 0.06f),
                accentLine = scheme.primary.copy(alpha = if (dark) 0.22f else 0.18f),
                selection = scheme.primary.copy(alpha = if (dark) 0.22f else 0.16f),
                code = tint.copy(alpha = if (dark) 0.08f else 0.06f),
                scrim = MonoPalette.Scrim.of(dark),
                isDark = dark,
            )
        }
    }
}

internal val LocalAngelosColors = staticCompositionLocalOf { AngelosColors.mono(dark = false) }
