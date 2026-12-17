import Foundation

/// The app's typefaces, the same as desktop's and Android's: Google Sans for
/// text, JetBrains Mono for code, logs, diffs and other fixed-width text. iOS bundles desktop's
/// files (`apps/desktop/assets/fonts`, referenced by the Xcode project rather than copied) and
/// registers them in `Support/Angelos-Info.plist` (`UIAppFonts`); `scripts/check-ios-fonts.sh`
/// checks the files, their PostScript names and that registration against `AppFontFace`.
///
/// Sizes stay Apple's text styles at the default Dynamic Type size (what the iOS mockups draw), and
/// each font scales with its own style, so Dynamic Type works as it did with SF. `DesignSystem.swift`
/// builds `AppFont` from these. Kept free of SwiftUI so the Linux harness tests them.
enum AppFontFamily: String, CaseIterable, Sendable {
    /// Google Sans: everything that is not code.
    case sans
    /// JetBrains Mono: code, logs, diffs, terminal output and other fixed-width text.
    case mono
}

/// The weights the bundled faces come in (CSS numbers).
enum AppFontWeight: Int, CaseIterable, Comparable, Sendable {
    case regular = 400
    case medium = 500
    case semibold = 600
    case bold = 700

    static func < (lhs: Self, rhs: Self) -> Bool { lhs.rawValue < rhs.rawValue }
}

/// One bundled face. The raw value is its PostScript name (what `Font.custom` and `UIFont(name:)`
/// take), and its file is `<PostScript name>.ttf`, as desktop names them.
enum AppFontFace: String, CaseIterable, Sendable {
    case googleSansRegular = "GoogleSans-Regular"
    case googleSansItalic = "GoogleSans-Italic"
    case googleSansMedium = "GoogleSans-Medium"
    case googleSansMediumItalic = "GoogleSans-MediumItalic"
    case googleSansSemiBold = "GoogleSans-SemiBold"
    case googleSansSemiBoldItalic = "GoogleSans-SemiBoldItalic"
    case googleSansBold = "GoogleSans-Bold"
    case jetBrainsMonoRegular = "JetBrainsMono-Regular"
    case jetBrainsMonoItalic = "JetBrainsMono-Italic"
    case jetBrainsMonoMedium = "JetBrainsMono-Medium"
    case jetBrainsMonoBold = "JetBrainsMono-Bold"

    var postScriptName: String { rawValue }

    /// The file in the app bundle, as `UIAppFonts` lists it.
    var fileName: String { rawValue + ".ttf" }

    var family: AppFontFamily { rawValue.hasPrefix("JetBrainsMono-") ? .mono : .sans }

    var weight: AppFontWeight {
        switch self {
        case .googleSansRegular, .googleSansItalic, .jetBrainsMonoRegular, .jetBrainsMonoItalic: return .regular
        case .googleSansMedium, .googleSansMediumItalic, .jetBrainsMonoMedium: return .medium
        case .googleSansSemiBold, .googleSansSemiBoldItalic: return .semibold
        case .googleSansBold, .jetBrainsMonoBold: return .bold
        }
    }

    var isItalic: Bool { rawValue.hasSuffix("Italic") }

    /// The files `Support/Angelos-Info.plist` registers (`UIAppFonts`), in this order.
    static let registeredFiles = allCases.map(\.fileName)

    /// The face for a family, weight and slant. Neither family has every combination (Google Sans
    /// has no Bold Italic; JetBrains Mono has Regular, Italic, Medium and Bold), so a missing one
    /// gets the nearest, as CSS matches fonts: the slant first (upright only when the family has no
    /// italic), then the weight: at medium or below, the next lighter before heavier ones; above
    /// medium, the next heavier before lighter ones.
    static func face(_ family: AppFontFamily, weight: AppFontWeight, italic: Bool) -> AppFontFace {
        let inFamily = allCases.filter { $0.family == family }
        let slanted = inFamily.filter { $0.isItalic == italic }
        let candidates = slanted.isEmpty ? inFamily : slanted
        for wanted in fallbackOrder(for: weight) {
            if let face = candidates.first(where: { $0.weight == wanted }) { return face }
        }
        return candidates.first ?? .googleSansRegular
    }

    private static func fallbackOrder(for weight: AppFontWeight) -> [AppFontWeight] {
        switch weight {
        case .regular: return [.regular, .medium, .semibold, .bold]
        case .medium: return [.medium, .regular, .semibold, .bold]
        case .semibold: return [.semibold, .bold, .medium, .regular]
        case .bold: return [.bold, .semibold, .medium, .regular]
        }
    }
}

/// Apple's text styles, which the app's text roles are written in. Each keeps Apple's size at the
/// default Dynamic Type size and scales along its own style's curve.
enum AppTextStyle: String, CaseIterable, Sendable {
    case largeTitle, title, title2, title3, headline, body, callout, subheadline, footnote, caption, caption2

    /// Points at the default Dynamic Type size (Large): Apple's iOS sizes, which the iOS mockups use
    /// (body 17, navigation title 17 semibold, large title 34 bold, status line 12).
    var pointSize: Double {
        switch self {
        case .largeTitle: return 34
        case .title: return 28
        case .title2: return 22
        case .title3: return 20
        case .headline, .body: return 17
        case .callout: return 16
        case .subheadline: return 15
        case .footnote: return 13
        case .caption: return 12
        case .caption2: return 11
        }
    }

    /// Headline is the one style with a weight of its own: semibold body.
    var defaultWeight: AppFontWeight { self == .headline ? .semibold : .regular }
}

/// A font as `AppFont` builds it: a face at a size that scales with a text style.
struct AppFontSpec: Equatable, Sendable {
    let face: AppFontFace
    /// Points at the default Dynamic Type size.
    let size: Double
    /// The style whose Dynamic Type curve the size follows.
    let relativeTo: AppTextStyle

    init(face: AppFontFace, size: Double, relativeTo: AppTextStyle) {
        self.face = face
        self.size = size
        self.relativeTo = relativeTo
    }

    /// `style` in `family`, at `weight` (the style's own when nil).
    init(_ style: AppTextStyle, family: AppFontFamily = .sans, weight: AppFontWeight? = nil, italic: Bool = false) {
        self.init(face: .face(family, weight: weight ?? style.defaultWeight, italic: italic),
                  size: style.pointSize, relativeTo: style)
    }

    /// Inline code in text of `style`: JetBrains Mono at 0.86 of the text, as the mockups set it
    /// (`.reply code { font-size: .86em }`), scaling with the same style.
    static func inlineCode(in style: AppTextStyle) -> AppFontSpec {
        AppFontSpec(face: .jetBrainsMonoRegular, size: style.pointSize * inlineCodeScale, relativeTo: style)
    }

    static let inlineCodeScale = 0.86

    /// A reply's strong text in text at `weight`: semibold, as the mockups (`b { font-weight: 600 }`)
    /// and desktop set it; bold in text that is already semibold or bolder.
    static func strongWeight(over weight: AppFontWeight) -> AppFontWeight {
        weight >= .semibold ? .bold : .semibold
    }

    /// The navigation bar's title, as the system sets it: headline, semibold 17.
    static let navigationTitle = AppFontSpec(.headline)
    /// The navigation bar's large title, as the system sets it: bold 34.
    static let navigationLargeTitle = AppFontSpec(.largeTitle, weight: .bold)
    /// A segmented picker's labels, as the system sets them: 13 points, semibold when selected.
    static let segment = AppFontSpec(.footnote)
    static let segmentSelected = AppFontSpec(.footnote, weight: .semibold)
}
