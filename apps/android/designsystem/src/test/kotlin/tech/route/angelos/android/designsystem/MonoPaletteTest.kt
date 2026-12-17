package tech.route.angelos.android.designsystem

import androidx.compose.material3.ColorScheme
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toArgb
import tech.route.angelos.android.designsystem.generated.MonoTokens
import kotlin.math.pow
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Design spec §1 on Android: the palette is the core's tokens (generated into [MonoTokens]; the
 * spec table, its contrast and the layer steps are tested in `core/tests/design_tokens.rs`), and the
 * Material scheme built from them.
 */
class MonoPaletteTest {
    private fun hex(argb: Int) = "%08X".format(argb)

    @Test
    fun everyTokenIsTheGeneratedCoreValue() {
        assertEquals(MonoTokens.COLORS.map { it.first }, MonoPalette.all.map { it.name })
        for ((token, generated) in MonoPalette.all.zip(MonoTokens.COLORS)) {
            assertEquals("${token.name} light", Color(generated.second), token.light)
            assertEquals("${token.name} dark", Color(generated.third), token.dark)
        }
        // As the palette wrote them by hand before (`Ink.copy(alpha = 0.04f)` …).
        assertEquals(Color(0xFF0A0A0B).copy(alpha = 0.04f), MonoPalette.Hover.light)
        assertEquals(Color.White.copy(alpha = 0.22f), MonoPalette.AccentLine.dark)
        assertEquals(Color.Black.copy(alpha = 0.43f), MonoPalette.Scrim.dark)
        assertEquals("FF141416", hex(MonoPalette.Window.dark.toArgb()))
    }

    private fun channel(c: Int): Double {
        val s = c / 255.0
        return if (s <= 0.04045) s / 12.92 else ((s + 0.055) / 1.055).pow(2.4)
    }

    private fun luminance(argb: Int) =
        0.2126 * channel(argb shr 16 and 0xFF) + 0.7152 * channel(argb shr 8 and 0xFF) + 0.0722 * channel(argb and 0xFF)

    private fun contrast(a: Color, b: Color): Double {
        val (la, lb) = luminance(a.toArgb()) to luminance(b.toArgb())
        return (maxOf(la, lb) + 0.05) / (minOf(la, lb) + 0.05)
    }

    @Test
    fun accentLabelsAndMaterialContainersStayReadable() {
        for (dark in listOf(false, true)) {
            val scheme = monoColorScheme(dark)
            assertTrue(contrast(scheme.onPrimary, scheme.primary) >= 4.5)
            assertTrue(contrast(scheme.onError, scheme.error) >= 4.5)
            assertTrue(contrast(scheme.onErrorContainer, scheme.errorContainer) >= 4.5)
            assertTrue(contrast(scheme.onSecondaryContainer, scheme.secondaryContainer) >= 4.5)
            assertTrue(contrast(scheme.onSurfaceVariant, scheme.secondaryContainer) >= 4.5)
            assertTrue(contrast(scheme.inverseOnSurface, scheme.inverseSurface) >= 4.5)
            // Outlined controls need 3:1 against the window.
            assertTrue(contrast(scheme.outline, scheme.surface) >= 3.0)
        }
    }

    @Test
    fun theSchemeMapsEachRoleToItsSpecToken() {
        for (dark in listOf(false, true)) {
            val scheme = monoColorScheme(dark)
            fun check(role: String, actual: Color, token: MonoToken) =
                assertEquals("$role (dark=$dark) is ${token.name}", hex(token.of(dark).toArgb()), hex(actual.toArgb()))
            with(MonoPalette) {
                check("primary", scheme.primary, Accent)
                check("onPrimary", scheme.onPrimary, OnAccent)
                check("background", scheme.background, Window)
                check("surface", scheme.surface, Window)
                check("surfaceContainerLowest", scheme.surfaceContainerLowest, Window)
                check("surfaceContainerLow", scheme.surfaceContainerLow, Sidebar)
                check("surfaceContainer", scheme.surfaceContainer, Surface)
                check("surfaceContainerHigh", scheme.surfaceContainerHigh, SurfaceAlt)
                check("surfaceContainerHighest", scheme.surfaceContainerHighest, Border)
                check("surfaceVariant", scheme.surfaceVariant, SurfaceAlt)
                check("onBackground", scheme.onBackground, Text)
                check("onSurface", scheme.onSurface, Text)
                check("onSurfaceVariant", scheme.onSurfaceVariant, Muted)
                check("primaryContainer", scheme.primaryContainer, SurfaceAlt)
                check("onPrimaryContainer", scheme.onPrimaryContainer, Text)
                check("secondary", scheme.secondary, Muted)
                check("secondaryContainer", scheme.secondaryContainer, Selected)
                check("onSecondaryContainer", scheme.onSecondaryContainer, Text)
                check("tertiary", scheme.tertiary, Accent)
                check("onTertiary", scheme.onTertiary, OnAccent)
                check("tertiaryContainer", scheme.tertiaryContainer, SurfaceAlt)
                check("onTertiaryContainer", scheme.onTertiaryContainer, Text)
                check("surfaceTint", scheme.surfaceTint, Accent)
                check("inverseSurface", scheme.inverseSurface, Text)
                check("inverseOnSurface", scheme.inverseOnSurface, Window)
                check("error", scheme.error, Danger)
                check("onError", scheme.onError, OnAccent)
                check("onErrorContainer", scheme.onErrorContainer, Danger)
                check("outline", scheme.outline, Faint)
                check("outlineVariant", scheme.outlineVariant, Border)
            }
            assertEquals(hex(MonoPalette.Accent.of(!dark).toArgb()), hex(scheme.inversePrimary.toArgb()))
        }
    }

    /** Every one of Material's colour roles, read off the scheme's getters. */
    private fun roles(scheme: ColorScheme): Map<String, Color> =
        ColorScheme::class.java.methods
            .filter { it.name.startsWith("get") && it.parameterCount == 0 && it.returnType == Long::class.javaPrimitiveType }
            .associate { it.name.substringBefore('-').removePrefix("get") to Color((it.invoke(scheme) as Long).toULong()) }

    @Test
    fun noRoleFallsBackToMaterialsBaselinePalette() {
        val allowed = (MonoPalette.all.flatMap { listOf(it.light, it.dark) } +
            MonoPalette.ErrorContainer.light + MonoPalette.ErrorContainer.dark + Color.Black)
            .map { it.toArgb() }.toSet()
        for (dark in listOf(false, true)) {
            val roles = roles(monoColorScheme(dark))
            assertEquals("Material 3 has 48 colour roles", 48, roles.size)
            for ((role, color) in roles) {
                assertTrue("$role (dark=$dark) ${hex(color.toArgb())} is not a Mono token", color.toArgb() in allowed)
                assertEquals("$role is opaque", 255, color.toArgb() ushr 24)
            }
        }
    }

    @Test
    fun wallpaperColoursKeepTheBrandsWarningAndSuccess() {
        val scheme = monoColorScheme(dark = true)
        val colors = AngelosColors.from(scheme, dark = true)
        assertEquals(MonoPalette.Warning.dark, colors.warning)
        assertEquals(MonoPalette.Success.dark, colors.success)
        assertEquals(scheme.primary, colors.accent)
        val mono = AngelosColors.mono(dark = false)
        assertEquals(MonoPalette.Selected.light, mono.selected)
        assertEquals(MonoPalette.Code.light, mono.code)
    }
}
