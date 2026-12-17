import Foundation
import XCTest
@testable import Angelos

/// The Grok Mono tokens on iOS (job spec 2026-12-10 §1, §2, §7). The spec table, its contrast and
/// the layer steps are tested once, in the core (`core/tests/design_tokens.rs`); here, that iOS
/// draws the generated values (`Model/Generated/MonoTokens.swift`), exactly as `DesignTokens.swift`
/// wrote them by hand before. Plain values: no main actor, so these also run in the Linux harness.
final class DesignTokensTests: XCTestCase {
    /// Each named colour is the generated token of that name, in the spec's order.
    func testColourTokensAreTheGeneratedCoreValues() {
        let named: [(String, ColorToken)] = [
            ("WINDOW", ColorTokens.window), ("SIDEBAR", ColorTokens.sidebar), ("SURFACE", ColorTokens.surface),
            ("SURFACE_ALT", ColorTokens.surfaceAlt), ("TEXT", ColorTokens.text), ("MUTED", ColorTokens.muted),
            ("FAINT", ColorTokens.faint), ("BORDER", ColorTokens.border), ("ACCENT", ColorTokens.accent),
            ("ON_ACCENT", ColorTokens.onAccent), ("DANGER", ColorTokens.danger), ("WARNING", ColorTokens.warning),
            ("SUCCESS", ColorTokens.success), ("HOVER", ColorTokens.hover), ("SELECTED", ColorTokens.selected),
            ("ACCENT_SOFT", ColorTokens.accentSoft), ("ACCENT_LINE", ColorTokens.accentLine),
            ("SELECTION", ColorTokens.selection), ("CODE", ColorTokens.code), ("SCRIM", ColorTokens.scrim),
        ]
        XCTAssertEqual(ColorTokens.all.map { $0.name }, named.map { $0.0 }, "the token list follows the spec's table")
        for ((name, token), generated) in zip(named, MonoTokens.colors) {
            XCTAssertEqual(token, generated.token, name)
        }
        // As written by hand before the values moved to the core: opacities stay the spec's 0.04,
        // not an 8-bit 10/255.
        XCTAssertEqual(ColorTokens.window, ColorToken(light: 0xFFFFFF, dark: 0x141416))
        XCTAssertEqual(ColorTokens.hover, ColorToken(light: 0x0A0A0B, dark: 0xFFFFFF, lightAlpha: 0.04, darkAlpha: 0.05))
        XCTAssertEqual(ColorTokens.accentLine, ColorToken(light: 0x0A0A0B, dark: 0xFFFFFF, lightAlpha: 0.18, darkAlpha: 0.22))
        XCTAssertEqual(ColorTokens.scrim, ColorToken(light: 0x000000, dark: 0x000000, lightAlpha: 0.22, darkAlpha: 0.43))
        XCTAssertEqual(ColorTokens.barOpacity, 0.86)
    }

    /// §2 as SwiftUI takes it, exactly the numbers written by hand before.
    func testMotionTokensAreTheGeneratedCoreValues() {
        XCTAssertEqual(MotionTokens.springDamping, 0.88)
        XCTAssertEqual(MotionTokens.springOmega, 11.5)
        XCTAssertEqual(MotionTokens.springResponse, 0.23)
        XCTAssertEqual(MotionTokens.bounceDamping, 0.62)
        XCTAssertEqual(MotionTokens.bounceOmega, 13.0)
        XCTAssertEqual(MotionTokens.bounceResponse, 0.20)
        let curve = MotionTokens.smoothCurve
        XCTAssertEqual([curve.x1, curve.y1, curve.x2, curve.y2], [0.25, 1, 0.5, 1])
        let seconds: [(Double, Double)] = [
            (MotionTokens.micro, 0.12), (MotionTokens.quick, 0.22), (MotionTokens.move, 0.42), (MotionTokens.hero, 0.70),
            (MotionTokens.word, 0.28), (MotionTokens.reducedFade, 0.15), (MotionTokens.ringTurn, 1.1),
            (MotionTokens.shimmerLoop, 1.7), (MotionTokens.pulse, 1.6), (MotionTokens.chipStagger, 0.06),
        ]
        for (value, expected) in seconds { XCTAssertEqual(value, expected) }
        XCTAssertEqual(MotionTokens.headerRingFromScale, 0.6)
        XCTAssertEqual(MotionTokens.sendTravel, 36)
        XCTAssertEqual(MotionTokens.sendScale, 0.9)
        XCTAssertEqual(MotionTokens.riseTravel, 10)
        XCTAssertEqual(MotionTokens.wordBlur, 6, "iOS's own")
    }

    func testSmoothIsTheQuarticEaseOut() {
        XCTAssertEqual(MotionTokens.smooth(0), 0)
        XCTAssertEqual(MotionTokens.smooth(1), 1)
        XCTAssertEqual(MotionTokens.smooth(0.5), 0.9375, accuracy: 1e-9)
        XCTAssertEqual(MotionTokens.smooth(-1), 0, "clamped")
        XCTAssertEqual(MotionTokens.smooth(2), 1, "clamped")
    }

    /// §7 on iOS: composer 26 (iOS's own), Send/Stop 36, bubble 22 with an 8 tail, tool cards 15,
    /// rows 12, and the rings and shadow, exactly the numbers written by hand before.
    func testShapesAreTheGeneratedCoreValues() {
        XCTAssertEqual(ShapeTokens.composerRadius, 26)
        XCTAssertEqual(ShapeTokens.composerAction, 36)
        XCTAssertEqual(ShapeTokens.bubbleRadius, 22)
        XCTAssertEqual(ShapeTokens.bubbleTailRadius, 8)
        XCTAssertEqual(ShapeTokens.toolCardRadius, 15)
        XCTAssertEqual(ShapeTokens.rowRadius, 12)
        XCTAssertEqual(ShapeTokens.workRowRadius, 16)
        XCTAssertEqual(ShapeTokens.haloWidth, 4)
        XCTAssertEqual(ShapeTokens.stopHaloOpacity, 0.14)
        XCTAssertEqual(ShapeTokens.ringLineFraction, 0.175)
        let dark = ShapeTokens.composerShadow(dark: true)
        XCTAssertEqual([dark.opacity, dark.blur, dark.y], [0.25, 24, 8])
        let light = ShapeTokens.composerShadow(dark: false)
        XCTAssertEqual([light.opacity, light.blur, light.y], [0.06, 20, 6])

        XCTAssertEqual(ShapeTokens.toastTop, 8)
        XCTAssertEqual(ShapeTokens.toastMaxWidth, 560)
        XCTAssertEqual(ShapeTokens.toastSideMargin, 16)
        XCTAssertEqual(ShapeTokens.toastPhoneInset, 8)
        XCTAssertEqual(ShapeTokens.toastRadius, 24)
        XCTAssertEqual(ShapeTokens.toastEnterExtra, 24)
        let toastDark = ShapeTokens.toastShadow(dark: true)
        XCTAssertEqual([toastDark.opacity, toastDark.blur, toastDark.y], [0.50, 44, 18])
        let toastLight = ShapeTokens.toastShadow(dark: false)
        XCTAssertEqual([toastLight.opacity, toastLight.blur, toastLight.y], [0.16, 40, 16])
    }

    /// The asset catalog's AccentColor (what stock controls tint with) is TEXT in both modes. The
    /// Linux harness has no asset catalog: there the test skips.
    func testAssetAccentColorIsText() throws {
        let colorset = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .appendingPathComponent("Angelos/Assets.xcassets/AccentColor.colorset/Contents.json")
        try XCTSkipUnless(FileManager.default.fileExists(atPath: colorset.path), "no asset catalog next to the tests")
        let json = try JSONSerialization.jsonObject(with: Data(contentsOf: colorset)) as? [String: Any]
        let colors = try XCTUnwrap(json?["colors"] as? [[String: Any]])
        func hex(dark: Bool) throws -> UInt32 {
            let entry = try XCTUnwrap(colors.first { entry in
                let appearances = entry["appearances"] as? [[String: String]] ?? []
                return appearances.contains { $0["value"] == "dark" } == dark
            })
            let components = try XCTUnwrap((entry["color"] as? [String: Any])?["components"] as? [String: String])
            func byte(_ key: String) throws -> UInt32 {
                let raw = try XCTUnwrap(components[key])
                return try XCTUnwrap(UInt32(raw.replacingOccurrences(of: "0x", with: ""), radix: 16))
            }
            return try byte("red") << 16 | byte("green") << 8 | byte("blue")
        }
        XCTAssertEqual(try hex(dark: false), ColorTokens.text.light)
        XCTAssertEqual(try hex(dark: true), ColorTokens.text.dark)
    }
}
