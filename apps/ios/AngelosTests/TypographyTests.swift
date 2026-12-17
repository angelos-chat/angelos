import Foundation
import XCTest
#if canImport(UIKit)
import UIKit
#endif
@testable import Angelos

/// The shared typefaces on iOS (`Model/Typography.swift`): Google Sans and
/// JetBrains Mono, desktop's and Android's files, at Apple's text-style sizes. Plain values, so these
/// also run in the Linux harness. The registration is read from `Support/Angelos-Info.plist`: the
/// app's own Info.plist under Xcode, the harness's copy (`HERMES_IOS_INFO_PLIST`) on Linux.
/// `scripts/check-ios-fonts.sh` checks the files' PostScript names and the Xcode project.
final class TypographyTests: XCTestCase {
    /// The faces desktop and Android bundle, by the PostScript names in the files' name tables;
    /// each file is named after its face.
    func testFacesAreTheSharedFilesByPostScriptName() {
        XCTAssertEqual(AppFontFace.allCases.map(\.postScriptName), [
            "GoogleSans-Regular", "GoogleSans-Italic", "GoogleSans-Medium", "GoogleSans-MediumItalic",
            "GoogleSans-SemiBold", "GoogleSans-SemiBoldItalic", "GoogleSans-Bold",
            "JetBrainsMono-Regular", "JetBrainsMono-Italic", "JetBrainsMono-Medium", "JetBrainsMono-Bold",
        ])
        for face in AppFontFace.allCases {
            XCTAssertEqual(face.fileName, face.postScriptName + ".ttf")
        }
        XCTAssertEqual(AppFontFace.registeredFiles, AppFontFace.allCases.map(\.fileName))
    }

    /// `UIAppFonts` lists exactly the faces the app uses, so none is missing at run time and none
    /// ships unused.
    func testEveryFaceIsRegisteredInTheInfoPlist() throws {
        XCTAssertEqual(try Self.infoPlistAppFonts(), AppFontFace.registeredFiles)
    }

    /// Every role, in either family, at any weight and slant, lands on a registered face of that
    /// family, at its style's size, scaling with that style.
    func testEveryRoleMapsToARegisteredFace() {
        let registered = Set(AppFontFace.registeredFiles)
        let weights: [AppFontWeight?] = [nil] + AppFontWeight.allCases.map { Optional($0) }
        for style in AppTextStyle.allCases {
            for family in AppFontFamily.allCases {
                for weight in weights {
                    for italic in [false, true] {
                        let spec = AppFontSpec(style, family: family, weight: weight, italic: italic)
                        let label = "\(style) \(family) \(String(describing: weight)) italic=\(italic)"
                        XCTAssertTrue(registered.contains(spec.face.fileName), label)
                        XCTAssertEqual(spec.face.family, family, label)
                        XCTAssertEqual(spec.size, style.pointSize, label)
                        XCTAssertEqual(spec.relativeTo, style, label)
                    }
                }
            }
        }
        for spec in [AppFontSpec.navigationTitle, .navigationLargeTitle, .segment, .segmentSelected] {
            XCTAssertTrue(registered.contains(spec.face.fileName), spec.face.postScriptName)
        }
    }

    /// A weight or italic the family has is its own face, never the regular one made bolder.
    func testWeightsAndItalicsAreTheirOwnFaces() {
        let sans: [(AppFontWeight, Bool, AppFontFace)] = [
            (.regular, false, .googleSansRegular), (.regular, true, .googleSansItalic),
            (.medium, false, .googleSansMedium), (.medium, true, .googleSansMediumItalic),
            (.semibold, false, .googleSansSemiBold), (.semibold, true, .googleSansSemiBoldItalic),
            (.bold, false, .googleSansBold),
        ]
        for (weight, italic, face) in sans {
            XCTAssertEqual(AppFontFace.face(.sans, weight: weight, italic: italic), face)
            XCTAssertEqual(face.weight, weight)
            XCTAssertEqual(face.isItalic, italic)
        }
        let mono: [(AppFontWeight, Bool, AppFontFace)] = [
            (.regular, false, .jetBrainsMonoRegular), (.regular, true, .jetBrainsMonoItalic),
            (.medium, false, .jetBrainsMonoMedium), (.bold, false, .jetBrainsMonoBold),
        ]
        for (weight, italic, face) in mono {
            XCTAssertEqual(AppFontFace.face(.mono, weight: weight, italic: italic), face)
            XCTAssertEqual(face.weight, weight)
            XCTAssertEqual(face.isItalic, italic)
        }
    }

    /// The combinations no file has get the nearest face, as CSS picks it: slant first, then the
    /// next heavier weight above medium, the next lighter at or below it.
    func testMissingFacesFallBackToTheNearest() {
        XCTAssertEqual(AppFontFace.face(.sans, weight: .bold, italic: true), .googleSansSemiBoldItalic)
        XCTAssertEqual(AppFontFace.face(.mono, weight: .semibold, italic: false), .jetBrainsMonoBold)
        XCTAssertEqual(AppFontFace.face(.mono, weight: .medium, italic: true), .jetBrainsMonoItalic)
        XCTAssertEqual(AppFontFace.face(.mono, weight: .semibold, italic: true), .jetBrainsMonoItalic)
        XCTAssertEqual(AppFontFace.face(.mono, weight: .bold, italic: true), .jetBrainsMonoItalic)
        // A semibold mono role (headline in code) is JetBrains Mono Bold, as Android's Compose picks.
        XCTAssertEqual(AppFontSpec(.headline, family: .mono).face, .jetBrainsMonoBold)
    }

    /// Apple's sizes at the default Dynamic Type size, as before the switch from SF; headline keeps
    /// its semibold.
    func testSizesAreApplesTextStyles() {
        let sizes: [(AppTextStyle, Double)] = [
            (.largeTitle, 34), (.title, 28), (.title2, 22), (.title3, 20), (.headline, 17), (.body, 17),
            (.callout, 16), (.subheadline, 15), (.footnote, 13), (.caption, 12), (.caption2, 11),
        ]
        XCTAssertEqual(sizes.map { $0.0 }, AppTextStyle.allCases)
        for (style, size) in sizes {
            XCTAssertEqual(style.pointSize, size, "\(style)")
            XCTAssertEqual(style.defaultWeight, style == .headline ? .semibold : .regular, "\(style)")
        }
        XCTAssertEqual(AppFontSpec(.headline).face, .googleSansSemiBold)
        XCTAssertEqual(AppFontSpec(.body).face, .googleSansRegular)
        XCTAssertEqual(AppFontSpec(.footnote, family: .mono).face, .jetBrainsMonoRegular)
    }

    /// The system chrome that takes Google Sans keeps the system's sizes and weights.
    func testSystemChromeKeepsTheSystemsSizesAndWeights() {
        XCTAssertEqual(AppFontSpec.navigationTitle.face, .googleSansSemiBold)
        XCTAssertEqual(AppFontSpec.navigationTitle.size, 17)
        XCTAssertEqual(AppFontSpec.navigationLargeTitle.face, .googleSansBold)
        XCTAssertEqual(AppFontSpec.navigationLargeTitle.size, 34)
        XCTAssertEqual(AppFontSpec.segment.face, .googleSansRegular)
        XCTAssertEqual(AppFontSpec.segmentSelected.face, .googleSansSemiBold)
        XCTAssertEqual(AppFontSpec.segment.size, 13)
    }

    /// A reply's inline runs (`MarkdownView.inline`), as the mockups set them: code in JetBrains
    /// Mono at 0.86 of the text around it, scaling with that text; strong text semibold, or bold
    /// in text that is already semibold (a heading, a table's header row).
    func testInlineCodeAndStrongTextFollowTheMockups() {
        let code = AppFontSpec.inlineCode(in: .body)
        XCTAssertEqual(code.face, .jetBrainsMonoRegular)
        XCTAssertEqual(code.size, 17 * 0.86, accuracy: 1e-9)
        XCTAssertEqual(code.relativeTo, .body)
        XCTAssertEqual(AppFontSpec.inlineCode(in: .subheadline).size, 15 * 0.86, accuracy: 1e-9)
        XCTAssertEqual(AppFontSpec.inlineCode(in: .title3).relativeTo, .title3)
        XCTAssertEqual(AppFontSpec.strongWeight(over: .regular), .semibold)
        XCTAssertEqual(AppFontSpec.strongWeight(over: .medium), .semibold)
        XCTAssertEqual(AppFontSpec.strongWeight(over: .semibold), .bold)
        XCTAssertEqual(AppFontSpec.strongWeight(over: .bold), .bold)
    }

    #if canImport(UIKit)
    /// In the app (device or Simulator): every face loads by its PostScript name, so no role falls
    /// back to the system font.
    func testEveryFaceLoadsByPostScriptName() {
        for face in AppFontFace.allCases {
            XCTAssertNotNil(UIFont(name: face.postScriptName, size: 17), face.postScriptName)
        }
    }
    #endif

    /// `UIAppFonts` from `HERMES_IOS_INFO_PLIST` (the Linux harness), the app's Info.plist (Xcode,
    /// where the tests run inside the app), or the checkout's `Support/Angelos-Info.plist`.
    private static func infoPlistAppFonts(sourceFilePath: String = #filePath) throws -> [String] {
        if let raw = ProcessInfo.processInfo.environment["HERMES_IOS_INFO_PLIST"] {
            return try appFonts(in: URL(fileURLWithPath: raw))
        }
        #if canImport(UIKit)
        if let fonts = Bundle.main.object(forInfoDictionaryKey: "UIAppFonts") as? [String] { return fonts }
        #endif
        let checkout = URL(fileURLWithPath: sourceFilePath)
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .appendingPathComponent("Support/Angelos-Info.plist")
        return try appFonts(in: checkout)
    }

    private static func appFonts(in plist: URL) throws -> [String] {
        let data = try Data(contentsOf: plist)
        let root = try PropertyListSerialization.propertyList(from: data, options: [], format: nil)
        let fonts = (root as? [String: Any])?["UIAppFonts"] as? [String]
        return try XCTUnwrap(fonts, "\(plist.path) has no UIAppFonts array")
    }
}
