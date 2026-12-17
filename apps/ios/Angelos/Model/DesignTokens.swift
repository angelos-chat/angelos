import Foundation

/// Grok Mono (job spec 2026-12-10, §1 colours, §2 motion, §7 shapes): black and white, with a
/// graphite dark mode whose layers stay visible (window < sidebar < surface < surface alt). The
/// shared numbers are the core's (`core/src/design/tokens.rs`, where the spec table, its contrast
/// and the layer steps are tested), generated into `Generated/MonoTokens.swift` by
/// `scripts/generate-design-kit.sh`; only iOS's own sizes are written here. `DesignSystem.swift`
/// builds `AppTheme` and `Motion` from them. Kept free of SwiftUI so the Linux harness tests them.
struct ColorToken: Equatable, Sendable {
    /// sRGB `0xRRGGBB` in light and dark mode.
    let light: UInt32
    let dark: UInt32
    /// The overlay tokens (hover, selection, code…) are a colour at an opacity over what lies under them.
    var lightAlpha: Double = 1
    var darkAlpha: Double = 1

    func hex(dark isDark: Bool) -> UInt32 { isDark ? dark : light }
    func alpha(dark isDark: Bool) -> Double { isDark ? darkAlpha : lightAlpha }
}

enum ColorTokens {
    /// The chat's background: graphite in dark mode, not pure black.
    static let window = MonoTokens.window
    static let sidebar = MonoTokens.sidebar
    /// Cards, tool calls, the composer.
    static let surface = MonoTokens.surface
    /// The owner's bubble and raised controls.
    static let surfaceAlt = MonoTokens.surfaceAlt
    static let text = MonoTokens.text
    static let muted = MonoTokens.muted
    static let faint = MonoTokens.faint
    static let border = MonoTokens.border
    /// The primary action, selection and links: the text colour, so links are underlined instead.
    static let accent = MonoTokens.accent
    static let onAccent = MonoTokens.onAccent
    /// Semantic colours stay coloured.
    static let danger = MonoTokens.danger
    static let warning = MonoTokens.warning
    static let success = MonoTokens.success
    static let hover = MonoTokens.hover
    /// A selected list row: solid, not tinted.
    static let selected = MonoTokens.selected
    static let accentSoft = MonoTokens.accentSoft
    static let accentLine = MonoTokens.accentLine
    /// Selected text.
    static let selection = MonoTokens.selection
    /// Inline code's background.
    static let code = MonoTokens.code
    static let scrim = MonoTokens.scrim

    /// Every §1 token by its spec name, in the spec's order.
    static let all = MonoTokens.colors

    /// Syntax and diff tints in code, commands and changes: desktop's palette
    /// (`apps/desktop/src/palette.rs` KEYWORD, STRING, NUMBER, ADDED, REMOVED; spec §1: unchanged).
    /// Comments are MUTED; a changed line's words stay TEXT.
    static let keyword = ColorToken(light: 0x7C3AED, dark: 0xB892E6)
    static let string = ColorToken(light: 0xB91C1C, dark: 0xE89B9B)
    static let number = ColorToken(light: 0x1D4ED8, dark: 0xE2C170)
    static let added = ColorToken(light: 0x15803D, dark: 0x52C597, lightAlpha: 0x1A / 255.0, darkAlpha: 0x20 / 255.0)
    static let removed = ColorToken(light: 0xDC2626, dark: 0xE87A7A, lightAlpha: 0x18 / 255.0, darkAlpha: 0x20 / 255.0)

    /// The bars over a chat (the composer's area) in the mockups: WINDOW at 86 % over a blur.
    static let barOpacity = 0.86
}

/// The shared motion tokens (§2). Desktop's springs are normalised over `move` (420 ms); SwiftUI's
/// `response` is that spring's period in seconds, `2π / (ω / 0.42)`, as the spec rounds it.
enum MotionTokens {
    /// Arrivals, sheets, expanding cards, chevrons: ζ 0.88, ω 11.5 (normalised).
    static let springDamping = MonoTokens.springDamping
    static let springOmega = MonoTokens.springOmega
    static let springResponse = MonoTokens.springResponse
    /// Signature moments only (the send button's glyph, a finished tool's ✓, a new bot): ζ 0.62, ω 13.
    static let bounceDamping = MonoTokens.bounceDamping
    static let bounceOmega = MonoTokens.bounceOmega
    static let bounceResponse = MonoTokens.bounceResponse
    /// Fades, the streamed text's focus-in, glows: quartic ease-out.
    static let smoothCurve: (x1: Double, y1: Double, x2: Double, y2: Double) =
        (MonoTokens.smoothX1, MonoTokens.smoothY1, MonoTokens.smoothX2, MonoTokens.smoothY2)

    /// Seconds: a press; an icon swap; an arrival; a first run.
    static let micro = MonoTokens.micro
    static let quick = MonoTokens.quick
    static let move = MonoTokens.move
    static let hero = MonoTokens.hero
    /// A streamed chunk's fade (and blur 6 → 0) in.
    static let word = MonoTokens.word
    static let wordBlur = 6.0

    /// Reduce Motion: a fade of at most this long, with no travel and no spin.
    static let reducedFade = MonoTokens.reduced

    /// The busy ring's turn, the Thinking shimmer's loop, and the running tool dot's pulse.
    static let ringTurn = MonoTokens.busyTurn
    static let shimmerLoop = MonoTokens.shimmer
    static let pulse = MonoTokens.pulse

    /// The chat header's busy ring springs in from this scale as a turn starts, and out to it as
    /// the turn ends (§8). Between turns there is no ring.
    static let headerRingFromScale = MonoTokens.headerRingFromScale

    /// The owner's bubble springs up from the composer: from 36 pt lower at 90 %.
    static let sendTravel = MonoTokens.sendTravel
    static let sendScale = MonoTokens.sendScale
    /// An assistant block rises this far.
    static let riseTravel = MonoTokens.riseTravel
    /// Empty-state chips arrive one after another.
    static let chipStagger = MonoTokens.stagger

    /// The quartic ease-out (`1 - (1 - t)⁴`) the smooth curve stands for, for progress drawn by hand.
    static func smooth(_ t: Double) -> Double {
        let clamped = min(max(t, 0), 1)
        let rest = 1 - clamped
        return 1 - rest * rest * rest * rest
    }
}

/// Shapes and sizes from §7 and the iOS mockup (points).
enum ShapeTokens {
    /// The composer's rounded box: 26 pt on iOS (spec §7.2; desktop and Android draw 28).
    static let composerRadius = 26.0
    /// The composer's trailing action (Send, Stop) and the attach button beside it.
    static let composerAction = MonoTokens.composerAction
    /// The owner's bubble, with its bottom-trailing corner tighter.
    static let bubbleRadius = MonoTokens.bubbleRadius
    static let bubbleTailRadius = MonoTokens.bubbleTailRadius
    static let toolCardRadius = MonoTokens.toolCardRadius
    /// A selected list row, and the background-work row over the composer.
    static let rowRadius = MonoTokens.rowRadius
    static let workRowRadius = 16.0
    /// The ring around Stop and the focused composer.
    static let haloWidth = MonoTokens.haloWidth
    static let stopHaloOpacity = MonoTokens.stopHaloOpacity
    /// The busy ring's line as a share of its size (the mockup's orb: mask 46 % → 49 %).
    static let ringLineFraction = MonoTokens.ringLineFraction
    /// The dot leading the chat header's status line (§8), and the soft ring around it while a
    /// turn runs (the mockup's `.dot.ring`: TEXT at 14 % dark, 10 % light, 4 pt wide).
    static let statusDot = MonoTokens.statusDot
    static let statusDotRing = MonoTokens.statusDotRing
    static func statusDotRingOpacity(dark: Bool) -> Double {
        dark ? MonoTokens.statusDotRingOpacityDark : MonoTokens.statusDotRingOpacityLight
    }

    /// The composer's shadow in the mockup: dark `0 8 24 rgba(0,0,0,.25)`, light `0 6 20 rgba(0,0,0,.06)`.
    static func composerShadow(dark: Bool) -> (opacity: Double, blur: Double, y: Double) {
        dark
            ? (MonoTokens.composerShadowDarkOpacity, MonoTokens.composerShadowDarkBlur, MonoTokens.composerShadowDarkY)
            : (MonoTokens.composerShadowLightOpacity, MonoTokens.composerShadowLightBlur, MonoTokens.composerShadowLightY)
    }

    /// The top prompt toast: 8 pt below the top anchor, up to 560 pt wide, 8 pt side insets on
    /// phones (16 pt on wide layouts), radius 24 pt on iOS, entering from 24 pt past the top edge.
    static let toastTop = MonoTokens.toastTop
    static let toastMaxWidth = MonoTokens.toastMaxWidth
    static let toastSideMargin = MonoTokens.toastSideMargin
    static let toastPhoneInset = MonoTokens.toastPhoneInset
    static let toastRadius = MonoTokens.toastRadiusIos
    static let toastEnterExtra = MonoTokens.toastEnterExtra

    /// The toast's drop shadow: dark `0 18 44 rgba(0,0,0,.50)`, light `0 16 40 rgba(0,0,0,.16)`.
    static func toastShadow(dark: Bool) -> (opacity: Double, blur: Double, y: Double) {
        dark
            ? (MonoTokens.toastShadowDarkOpacity, MonoTokens.toastShadowDarkBlur, MonoTokens.toastShadowDarkY)
            : (MonoTokens.toastShadowLightOpacity, MonoTokens.toastShadowLightBlur, MonoTokens.toastShadowLightY)
    }
}
