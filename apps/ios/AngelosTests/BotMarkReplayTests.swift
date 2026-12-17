import Foundation
import XCTest
@testable import Angelos

/// Design spec §3 on iOS: the bot mark's paths are the core's (generated into
/// `Model/Generated/BotMarkPaths.swift`; their geometry is tested in `core/tests/design_bot_mark.rs`).
/// Here: the replay draws exactly those commands, placed in the view, and the avatar clip is the
/// ball's silhouette. Plain values: these also run in the Linux harness.
final class BotMarkReplayTests: XCTestCase {
    /// Records what a replay asks of its sink.
    private struct Recorder: BotMarkPathSink {
        var calls: [String] = []
        mutating func move(to point: CGPoint) { calls.append("M \(point.x) \(point.y)") }
        mutating func addLine(to point: CGPoint) { calls.append("L \(point.x) \(point.y)") }
        mutating func addQuadCurve(to point: CGPoint, control: CGPoint) {
            calls.append("Q \(control.x) \(control.y) \(point.x) \(point.y)")
        }
        mutating func addCurve(to point: CGPoint, control1: CGPoint, control2: CGPoint) {
            calls.append("C \(control1.x) \(control1.y) \(control2.x) \(control2.y) \(point.x) \(point.y)")
        }
        mutating func closeSubpath() { calls.append("Z") }
        var kinds: String { calls.map { String($0.prefix(1)) }.joined() }
    }

    private func replay(_ path: [BotMarkCommand], _ frame: BotMarkFrame) -> Recorder {
        var recorder = Recorder()
        BotMarkReplay.replay(path, in: frame, into: &recorder)
        return recorder
    }

    func testReplayEmitsOneCallPerCoreCommandPlacedInTheFrame() {
        let frame = BotMarkFrame(origin: CGPoint(x: 10, y: 20), scale: 0.5)
        for path in BotMarkPaths.balls.values {
            XCTAssertEqual(replay(path, frame).kinds, "M" + String(repeating: "C", count: 120) + "Z")
        }
        XCTAssertEqual(replay(BotMarkPaths.ball("circle"), frame).calls.first, "M 35.0 24.5")
    }

    func testTheAvatarClipIsTheBallSilhouetteCentredInTheFrame() {
        var triangle = Recorder()
        BotMarkReplay.silhouette("triangle", in: CGRect(x: 0, y: 0, width: 300, height: 200), into: &triangle)
        XCTAssertEqual(triangle.calls, replay(BotMarkPaths.ball("triangle"), BotMarkFrame(origin: CGPoint(x: 50, y: 0), scale: 2)).calls)
        XCTAssertEqual(triangle.kinds, "M" + String(repeating: "C", count: 120) + "Z")
        for shape in ["circle", "pebble", "squircle", "capsule", "triangle", "hexagon", "cloud", "droplet"] {
            var clip = Recorder()
            BotMarkReplay.silhouette(shape, in: CGRect(x: 0, y: 0, width: 100, height: 100), into: &clip)
            XCTAssertEqual(clip.calls, replay(BotMarkPaths.balls[shape]!, BotMarkFrame(origin: .zero, scale: 1)).calls, shape)
        }
        // Anything else (`sigil-*`, `blobatar:*`, unknown) clips to the circle, as the mark draws it.
        var unknown = Recorder()
        BotMarkReplay.silhouette("sigil-3", in: CGRect(x: 0, y: 0, width: 60, height: 60), into: &unknown)
        var circle = Recorder()
        BotMarkReplay.silhouette("circle", in: CGRect(x: 0, y: 0, width: 60, height: 60), into: &circle)
        XCTAssertEqual(unknown.calls, circle.calls)
        XCTAssertEqual(circle.kinds, "M" + String(repeating: "C", count: 120) + "Z")
    }

    func testTheFrameIsTheCentredSquare() {
        XCTAssertEqual(BotMarkFrame(fitting: CGRect(x: 0, y: 0, width: 60, height: 40)), BotMarkFrame(origin: CGPoint(x: 10, y: 0), scale: 0.4))
        XCTAssertEqual(BotMarkFrame(fitting: CGRect(x: 0, y: 0, width: 60, height: 60)).point(35, 25), CGPoint(x: 21, y: 15))
        XCTAssertEqual(BotMarkPaths.balls.count, 8)
        XCTAssertEqual(BotMarkPaths.expressions.count, 11)
    }

    func testIdleFacesBlinkIndependently() {
        func pose(_ seed: UInt32, reduce: Bool = false) -> FacePose {
            FaceAnimation().pose(shape: "circle", seed: seed, gaze: 0, expression: "neutral",
                                 working: false, time: 3.15, reduce: reduce, points: 48)
        }
        XCTAssertEqual(BotMarkPaths.presets.count, 12)
        XCTAssertEqual(pose(0).eyes[0].tilt, 0)
        XCTAssertEqual(pose(0).eyes[0].params.lid, 1)
        XCTAssertEqual(pose(7).eyes[0].params.lid, 0)
        XCTAssertEqual(pose(0, reduce: true).eyes[0].params.lid, 0)
        // seed 31 reaches the 6.3 s upper bound (t + 31/97 ≈ 6.2695 > 6.15).
        let maxBlink = FaceAnimation().pose(shape: "circle", seed: 31, gaze: 0, expression: "neutral",
                                            working: false, time: 5.95, reduce: false, points: 48)
        let maxOpen = FaceAnimation().pose(shape: "circle", seed: 31, gaze: 0, expression: "neutral",
                                           working: false, time: 5.5, reduce: false, points: 48)
        XCTAssertEqual(maxBlink.eyes[0].params.lid, 1)
        XCTAssertEqual(maxOpen.eyes[0].params.lid, 0)
    }

    func testReduceMotionStopsClockAndStillChangesExpression() {
        XCTAssertFalse(FaceAnimation.clockActive(visible: true, reduceMotion: true))
        XCTAssertFalse(FaceAnimation.clockActive(visible: false, reduceMotion: false))
        XCTAssertTrue(FaceAnimation.clockActive(visible: true, reduceMotion: false))
        let animation = FaceAnimation()
        func pose(_ t: Double, _ expression: String) -> FacePose {
            animation.pose(shape: "circle", seed: 0, gaze: 0, expression: expression, working: true,
                           time: t, reduce: true, points: 26)
        }
        XCTAssertEqual(pose(0, "attentive"), pose(2, "attentive"))
        XCTAssertEqual(pose(2, "happy").eyes[0].params.arc, 1)
        XCTAssertEqual(pose(2, "happy").arcWidth, 5.5)
        let working = FaceAnimation().pose(shape: "circle", seed: 0, gaze: 0, expression: "attentive",
                                           working: true, time: 2, reduce: false, points: 48)
        XCTAssertEqual(working.rotation, 4.042482, accuracy: 0.00001)
        XCTAssertEqual(working.eyes[0].params.lid, 1)
    }
}
