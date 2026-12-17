import Foundation

/// Where a replayed bot-mark path goes: SwiftUI's `Path` when drawing (`BotsView.swift`; these are
/// its own methods), a recorder in tests.
protocol BotMarkPathSink {
    mutating func move(to point: CGPoint)
    mutating func addLine(to point: CGPoint)
    mutating func addQuadCurve(to point: CGPoint, control: CGPoint)
    mutating func addCurve(to point: CGPoint, control1: CGPoint, control2: CGPoint)
    mutating func closeSubpath()
}

/// The bot mark's 100 × 100 box in a view: the largest centred square, `scale` points per unit.
struct BotMarkFrame: Equatable {
    var origin: CGPoint
    var scale: CGFloat

    init(origin: CGPoint, scale: CGFloat) {
        self.origin = origin
        self.scale = scale
    }

    init(fitting rect: CGRect) {
        let side = max(0, min(rect.width, rect.height))
        self.init(origin: CGPoint(x: rect.midX - side / 2, y: rect.midY - side / 2), scale: side / 100)
    }

    /// A point of the box, in the view.
    func point(_ x: Double, _ y: Double) -> CGPoint {
        CGPoint(x: origin.x + CGFloat(x) * scale, y: origin.y + CGFloat(y) * scale)
    }
}

/// Draws the core's bot-mark tables (`BotMarkPaths`, shared with desktop and Android) into a path.
enum BotMarkReplay {
    /// Replays `path` into `sink`, placed in `frame`: one command in, one call out.
    static func replay<Sink: BotMarkPathSink>(_ path: [BotMarkCommand], in frame: BotMarkFrame, into sink: inout Sink) {
        for command in path {
            switch command {
            case let .move(x, y):
                sink.move(to: frame.point(x, y))
            case let .line(x, y):
                sink.addLine(to: frame.point(x, y))
            case let .quad(x1, y1, x, y):
                sink.addQuadCurve(to: frame.point(x, y), control: frame.point(x1, y1))
            case let .cubic(x1, y1, x2, y2, x, y):
                sink.addCurve(to: frame.point(x, y), control1: frame.point(x1, y1), control2: frame.point(x2, y2))
            case .close:
                sink.closeSubpath()
            }
        }
    }

    /// The ball's silhouette for `shape` (the circle for anything else) in `rect`: what the mark
    /// fills and what an uploaded avatar is clipped to.
    static func silhouette<Sink: BotMarkPathSink>(_ shape: String, in rect: CGRect, into sink: inout Sink) {
        replay(BotMarkPaths.ball(shape), in: BotMarkFrame(fitting: rect), into: &sink)
    }
}

struct FacePose: Equatable, Sendable {
    struct Eye: Equatable, Sendable {
        var x, y, tilt: Double
        var params: FaceEye
    }

    var sx, sy, oy, roll, rotation, arcWidth: Double
    var eyes: [Eye] = []

    func project(x: Double, y: Double) -> (Double, Double) {
        let r = roll * .pi / 180
        let dx = x - 50, dy = y - oy
        return (50 + (dx * cos(r) - dy * sin(r)) * sx,
                oy + (dx * sin(r) + dy * cos(r)) * sy)
    }
}

private extension FaceEye {
    func mixed(with b: FaceEye, by k: Double) -> FaceEye {
        func step(_ x: Double, _ y: Double) -> Double { x + (y - x) * k }
        return FaceEye(w: step(w, b.w), h: step(h, b.h), lid: step(lid, b.lid),
                       lidAngle: step(lidAngle, b.lidAngle), arc: step(arc, b.arc),
                       hl: step(hl, b.hl), dy: step(dy, b.dy), look: step(look, b.look))
    }
}

/// Interpolation history belongs to one visible face. All time inputs are in seconds.
final class FaceAnimation {
    private var last: Double?
    private var blend = 0.0
    private var current: [FaceEye]?

    static func clockActive(visible: Bool, reduceMotion: Bool) -> Bool {
        visible && !reduceMotion
    }

    func pose(shape: String, seed: UInt32, gaze: UInt8, expression: String, working: Bool,
              time: Double, reduce: Bool, points: Double) -> FacePose {
        let dt = min(0.05, max(0, time - (last ?? time)))
        let snap = reduce || last == nil
        last = time
        if snap {
            blend = working ? 1 : 0
        } else {
            blend = min(1, max(0, blend + (working ? dt : -dt) / 0.45))
        }
        let target = BotMarkPaths.expressions[expression] ?? BotMarkPaths.expressions["neutral"]!
        let eyes: [FaceEye]
        if let current, !snap {
            let k = 1 - exp(-dt / 0.08)
            eyes = zip(current, target).map { $0.0.mixed(with: $0.1, by: k) }
        } else {
            eyes = target
        }
        current = eyes
        let eased = blend < 0.5 ? 4 * blend * blend * blend : 1 - pow(-2 * blend + 2, 3) / 2
        let w = reduce ? 0 : eased
        let t = time + Double(seed % 997) / 97
        let life = reduce ? 0 : 1 - w
        let br = sin(t * 1.7) * life
        let turn = (-14 + sin(t * 1.3) * 16) * w
        let tilt = sin(t * 1.1) * 12 * w
        let sx = (0.72 + 0.28 * abs(cos(turn * .pi / 180))) * (1 + 0.018 * br)
        let sy = (0.82 + 0.18 * abs(cos(tilt * .pi / 180))) * (1 - 0.03 * br)
        var pose = FacePose(sx: sx, sy: sy, oy: 55 + 30 * life, roll: sin(t * 1.7) * 7 * w,
                            rotation: sin(t * 1.1) * 5 * w, arcWidth: points < 30 ? 5.5 : 4.2)
        let (eyeY, factor) = BotMarkPaths.metrics[shape] ?? (48, 1)
        let (x, y) = BotMarkPaths.gazes[min(Int(gaze), max(0, BotMarkPaths.gazes.count - 1))]
        let look = (eyes[0].look + eyes[1].look) / 2
        var gx = x * factor * look, gy = y * factor * look
        let period = 6 + Double(seed % 5)
        let u = t.truncatingRemainder(dividingBy: period)
        let ramp = min(1, max(0, min(u, 1.25 - u) * 4))
        let idle = expression == "neutral"
        let glance = idle ? 0 : ramp * ramp * (3 - 2 * ramp) * life
        let dir = (Int(floor(t / period)) + Int(seed)).isMultiple(of: 2) ? -1.0 : 1.0
        gx += (dir * 10 * factor - gx * 0.7) * glance
        gy -= 2 * glance
        gx += (11 * sin(t * 1.3) * factor - gx) * w
        gy += ((-6 + 5 * sin(t * 0.9)) * factor - gy) * w
        let interval = idle
            ? BotMarkPaths.idleBlinkMinSecs + Double(seed % BotMarkPaths.idleBlinkBuckets) * BotMarkPaths.idleBlinkStepSecs
            : (working ? 2.1 : 3.7)
        let blink = !reduce && t.truncatingRemainder(dividingBy: interval) > interval - (idle ? 0.15 : 0.14)
        let scale = points < 32 ? 1.3 : points < 48 ? 1.12 : 1.0
        for (index, eye) in eyes.enumerated() {
            let (cx, cy) = pose.project(x: 50 + gx + (index == 0 ? -10.5 : 10.5), y: eyeY + gy + eye.dy)
            var params = eye
            params.w *= scale * (1 - 0.012 * abs(gx))
            params.h *= scale
            if blink { params.lid = 1 }
            pose.eyes.append(.init(x: cx, y: cy, tilt: -1.1 * gx, params: params))
        }
        return pose
    }
}
