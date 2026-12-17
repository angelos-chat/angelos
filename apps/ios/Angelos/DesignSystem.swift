import SwiftUI
import UIKit

/// Grok Mono colours (job spec §1), aligned across desktop, iOS and Android: black and white, with
/// a graphite dark mode whose layers stay visible (window < sidebar < surface < surface alt). The
/// values are `ColorTokens` (Model), which the tests check against the spec.
enum AppTheme {
    static func uiColor(_ token: ColorToken) -> UIColor {
        UIColor { traits in
            let dark = traits.userInterfaceStyle == .dark
            let hex = token.hex(dark: dark)
            return UIColor(
                red: CGFloat((hex >> 16) & 0xFF) / 255,
                green: CGFloat((hex >> 8) & 0xFF) / 255,
                blue: CGFloat(hex & 0xFF) / 255,
                alpha: CGFloat(token.alpha(dark: dark))
            )
        }
    }

    static func color(_ token: ColorToken) -> Color {
        Color(uiColor: uiColor(token))
    }

    /// The chat's background.
    static let window = color(ColorTokens.window)
    static let sidebar = color(ColorTokens.sidebar)
    /// Cards, tool calls, the composer.
    static let surface = color(ColorTokens.surface)
    /// The owner's bubble and raised controls.
    static let surfaceAlt = color(ColorTokens.surfaceAlt)
    static let text = color(ColorTokens.text)
    static let muted = color(ColorTokens.muted)
    static let faint = color(ColorTokens.faint)
    static let border = color(ColorTokens.border)
    /// The primary action, selection and links (the text colour: links are underlined).
    static let accent = color(ColorTokens.accent)
    /// A glyph or label on `accent`.
    static let onAccent = color(ColorTokens.onAccent)
    static let danger = color(ColorTokens.danger)
    static let warning = color(ColorTokens.warning)
    static let success = color(ColorTokens.success)
    static let hover = color(ColorTokens.hover)
    /// A selected list row: solid.
    static let selected = color(ColorTokens.selected)
    static let accentSoft = color(ColorTokens.accentSoft)
    static let accentLine = color(ColorTokens.accentLine)
    /// Selected text.
    static let selection = color(ColorTokens.selection)
    /// Inline code's background.
    static let code = color(ColorTokens.code)
    static let scrim = color(ColorTokens.scrim)
    /// Syntax and diff tints (desktop's palette).
    static let keyword = color(ColorTokens.keyword)
    static let string = color(ColorTokens.string)
    static let number = color(ColorTokens.number)
    static let added = color(ColorTokens.added)
    static let removed = color(ColorTokens.removed)

    /// The bar under a chat (the composer's area): WINDOW at 86 %, drawn over a blur.
    static let bar = color(ColorToken(
        light: ColorTokens.window.light, dark: ColorTokens.window.dark,
        lightAlpha: ColorTokens.barOpacity, darkAlpha: ColorTokens.barOpacity
    ))
}

/// The shared motion tokens (job spec §2), as SwiftUI animations. Every animation has a Reduce
/// Motion path: `Motion.reduced(_:_:)` turns it into a fade of at most 150 ms, and the views drop
/// their travel, scale and spin.
enum Motion {
    /// Arrivals, sheets, expanding cards, chevrons.
    static let spring = Animation.spring(response: MotionTokens.springResponse, dampingFraction: MotionTokens.springDamping)
    /// Signature moments only: the send button's glyph, a finished tool's ✓, a new bot.
    static let bounce = Animation.spring(response: MotionTokens.bounceResponse, dampingFraction: MotionTokens.bounceDamping)
    /// Fades and glows: quartic ease-out over `quick`.
    static let smooth = smoothCurve(duration: MotionTokens.quick)

    /// The smooth curve over another duration (the streamed text's `word`).
    static func smoothCurve(duration: TimeInterval) -> Animation {
        let curve = MotionTokens.smoothCurve
        return .timingCurve(curve.x1, curve.y1, curve.x2, curve.y2, duration: duration)
    }

    static let micro = MotionTokens.micro
    static let quick = MotionTokens.quick
    static let move = MotionTokens.move
    static let hero = MotionTokens.hero
    static let word = MotionTokens.word

    /// Reduce Motion's fade.
    static let reducedFade = Animation.easeOut(duration: MotionTokens.reducedFade)

    /// `animation`, or a short fade under Reduce Motion.
    static func reduced(_ reduceMotion: Bool, _ animation: Animation) -> Animation {
        reduceMotion ? reducedFade : animation
    }

    /// The send button's glyph swap (§7.2): out turning one way, in from the other, at 40 %.
    /// Under Reduce Motion, a fade.
    static func glyphSwap(reduceMotion: Bool) -> AnyTransition {
        guard !reduceMotion else { return .opacity }
        return .asymmetric(
            insertion: .modifier(active: GlyphSwapEffect(degrees: -90), identity: GlyphSwapEffect(degrees: 0, scale: 1, opacity: 1)),
            removal: .modifier(active: GlyphSwapEffect(degrees: 90), identity: GlyphSwapEffect(degrees: 0, scale: 1, opacity: 1))
        )
    }

    /// A finished tool's ✓ (§7.4): pops in from 30 %. Under Reduce Motion, a fade.
    static func pop(reduceMotion: Bool) -> AnyTransition {
        reduceMotion ? .opacity : .scale(scale: 0.3).combined(with: .opacity)
    }

    /// The chat header's busy ring as a turn starts or ends (§8): in from 60 % as it fades up, and
    /// back out. Under Reduce Motion it fades in where the title has already made room, and goes
    /// at once with the title (it would otherwise fade over the title jumping back under it).
    static func headerRing(reduceMotion: Bool) -> AnyTransition {
        guard !reduceMotion else { return .asymmetric(insertion: .opacity, removal: .identity) }
        return .scale(scale: CGFloat(MotionTokens.headerRingFromScale)).combined(with: .opacity)
    }
}

private struct GlyphSwapEffect: ViewModifier {
    var degrees: Double
    var scale: CGFloat = 0.4
    var opacity: Double = 0

    func body(content: Content) -> some View {
        content
            .rotationEffect(.degrees(degrees))
            .scaleEffect(scale)
            .opacity(opacity)
    }
}

/// The app's text (`Typography.swift`): Google Sans, and JetBrains Mono for code, at Apple's text
/// style sizes, each scaled by Dynamic Type along the same style as before. Weights and italics are
/// faces of their own, never synthesised. Text in a script the faces lack (Arabic in the italics,
/// CJK, Devanagari…) falls back to the system's fonts glyph by glyph. SF Symbols keep the system
/// font (`symbol(size:weight:)`). Every view takes its fonts from here; `scripts/check-ios-fonts.sh`
/// fails on a system font anywhere else.
enum AppFont {
    /// `style` in Google Sans, at `weight` (the style's own when nil), upright or italic.
    static func ui(_ style: AppTextStyle, _ weight: AppFontWeight? = nil, italic: Bool = false) -> Font {
        font(AppFontSpec(style, weight: weight, italic: italic))
    }

    /// `style` in JetBrains Mono: code, logs, diffs, terminal output, paths and keys.
    static func mono(_ style: AppTextStyle, _ weight: AppFontWeight? = nil, italic: Bool = false) -> Font {
        font(AppFontSpec(style, family: .mono, weight: weight, italic: italic))
    }

    static func font(_ spec: AppFontSpec) -> Font {
        .custom(spec.face.postScriptName, size: CGFloat(spec.size), relativeTo: spec.relativeTo.textStyle)
    }

    /// A face at a size that does not follow Dynamic Type, for a glyph inside a fixed shape.
    static func fixed(_ size: CGFloat, _ weight: AppFontWeight = .regular, family: AppFontFamily = .sans) -> Font {
        .custom(AppFontFace.face(family, weight: weight, italic: false).postScriptName, fixedSize: size)
    }

    /// The same font for UIKit, scaled for `traits`' content size (the current one when nil).
    static func uiFont(_ spec: AppFontSpec, compatibleWith traits: UITraitCollection? = nil) -> UIFont {
        UIFontMetrics(forTextStyle: spec.relativeTo.uiTextStyle)
            .scaledFont(for: unscaledUIFont(spec), compatibleWith: traits)
    }

    /// `spec` at its default size. The system font only if the face failed to register, which
    /// `TypographyTests` rules out on a device.
    static func unscaledUIFont(_ spec: AppFontSpec) -> UIFont {
        UIFont(name: spec.face.postScriptName, size: CGFloat(spec.size))
            ?? .systemFont(ofSize: CGFloat(spec.size), weight: spec.face.weight.uiWeight)
    }

    /// An SF Symbol on its own, sized by a text style (and Dynamic Type): symbols keep the system
    /// font and its weights, as before the switch.
    static func symbol(_ style: AppTextStyle, _ weight: Font.Weight? = nil) -> Font {
        .system(style.textStyle, weight: weight)
    }

    /// An SF Symbol at a fixed size.
    static func symbol(size: CGFloat, weight: Font.Weight = .regular) -> Font {
        .system(size: size, weight: weight)
    }

    static let largeTitle = ui(.largeTitle)
    static let title = ui(.title)
    static let title2 = ui(.title2)
    static let title3 = ui(.title3)
    /// Semibold, as Apple's headline.
    static let headline = ui(.headline)
    static let body = ui(.body)
    static let callout = ui(.callout)
    static let subheadline = ui(.subheadline)
    static let footnote = ui(.footnote)
    static let caption = ui(.caption)
    static let caption2 = ui(.caption2)
    /// Code blocks, diffs and tool output.
    static let code = mono(.footnote)

    /// Reading text in a chat: replies, your messages, lists and quotes.
    static let chat = body
    static let chatStyle = AppTextStyle.body
    /// A reply's table cells; `MarkdownTableView` measures its columns with the same style.
    static let chatTable = subheadline
    static let chatTableStyle = AppTextStyle.subheadline

    /// Headings in a reply.
    static func heading(level: Int) -> Font {
        let (style, weight) = headingStyle(level: level)
        return ui(style, weight)
    }

    /// A reply heading's style and weight (README §1, iOS: title2 22 / title3 20 / headline 17,
    /// SemiBold); its inline runs (`MarkdownView.inline`) follow them.
    static func headingStyle(level: Int) -> (style: AppTextStyle, weight: AppFontWeight) {
        switch level {
        case 1: return (.title2, .semibold)
        case 2: return (.title3, .semibold)
        default: return (.headline, .semibold)
        }
    }

    /// A tool card's title: JetBrains Mono 14, scaling with subheadline (README §1).
    static let toolTitle = font(AppFontSpec(face: .jetBrainsMonoRegular, size: 14, relativeTo: .subheadline))

    /// Google Sans in the system-drawn chrome that has a supported way to take it: navigation bar
    /// titles and segmented pickers. The tab bar, alerts, menus, swipe actions and the search field
    /// keep the system font. Set once at launch: a running app picks up a new Dynamic Type size for
    /// large titles at its next launch (inline titles and segments do not scale, as the system's).
    @MainActor
    static func applyToSystemChrome() {
        let bar = UINavigationBar.appearance()
        bar.titleTextAttributes = [.font: unscaledUIFont(.navigationTitle)]
        bar.largeTitleTextAttributes = [.font: uiFont(.navigationLargeTitle)]
        let segments = UISegmentedControl.appearance()
        segments.setTitleTextAttributes([.font: unscaledUIFont(.segment)], for: .normal)
        segments.setTitleTextAttributes([.font: unscaledUIFont(.segmentSelected)], for: .selected)
    }
}

/// `Section("Title") { … }` with its title in the app's font. A list sets its headers' and
/// footers' font itself, over the one the app sets at the root, so each header and footer names
/// `AppFont.footnote` (the size the system gives them in a grouped list).
extension Section where Parent == Text, Content: View, Footer == EmptyView {
    init(titled title: LocalizedStringKey, @ViewBuilder content: () -> Content) {
        self.init(content: content) { Text(title).font(AppFont.footnote) }
    }

    @_disfavoredOverload
    init<S: StringProtocol>(titled title: S, @ViewBuilder content: () -> Content) {
        self.init(content: content) { Text(title).font(AppFont.footnote) }
    }
}

extension AppTextStyle {
    var textStyle: Font.TextStyle {
        switch self {
        case .largeTitle: return .largeTitle
        case .title: return .title
        case .title2: return .title2
        case .title3: return .title3
        case .headline: return .headline
        case .body: return .body
        case .callout: return .callout
        case .subheadline: return .subheadline
        case .footnote: return .footnote
        case .caption: return .caption
        case .caption2: return .caption2
        }
    }

    var uiTextStyle: UIFont.TextStyle {
        switch self {
        case .largeTitle: return .largeTitle
        case .title: return .title1
        case .title2: return .title2
        case .title3: return .title3
        case .headline: return .headline
        case .body: return .body
        case .callout: return .callout
        case .subheadline: return .subheadline
        case .footnote: return .footnote
        case .caption: return .caption1
        case .caption2: return .caption2
        }
    }
}

extension AppFontWeight {
    var uiWeight: UIFont.Weight {
        switch self {
        case .regular: return .regular
        case .medium: return .medium
        case .semibold: return .semibold
        case .bold: return .bold
        }
    }
}
