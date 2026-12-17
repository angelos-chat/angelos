import HermesCore
import SwiftUI

// The Grok Mono pieces the chat shares (job spec §7): the busy ring, the running tool's dot, the
// Thinking shimmer, a clock in tenths, how rows arrive, and how streamed text fades in. The
// numbers and the decisions are in `DesignTokens.swift` and `ChatMotion.swift` (Model, tested);
// every piece here has a Reduce Motion path.

/// The busy indicator ("ring", §7.5): a conic ring, TEXT fading to clear, turning once per 1.1 s;
/// under Reduce Motion it stands still and solid. The one spinner of the thread, the chat header
/// and the chat list. A ring means something is running: where nothing is (the chat header
/// between turns, §8) there is no ring, not a still one. `label` is what VoiceOver reads; without
/// one the ring is decoration.
struct BusyRing: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    var size: CGFloat = 16
    var label: String?

    var body: some View {
        let line = max(1.5, size * CGFloat(ShapeTokens.ringLineFraction))
        Group {
            if reduceMotion {
                Circle().strokeBorder(AppTheme.text, lineWidth: line)
            } else {
                TimelineView(.animation) { context in
                    let turn = context.date.timeIntervalSinceReferenceDate
                        .truncatingRemainder(dividingBy: MotionTokens.ringTurn) / MotionTokens.ringTurn
                    conic(line).rotationEffect(.degrees(turn * 360))
                }
            }
        }
        .frame(width: size, height: size)
        .accessibilityElement()
        .accessibilityLabel(label ?? "")
        .accessibilityHidden(label == nil)
    }

    private func conic(_ line: CGFloat) -> some View {
        Circle().strokeBorder(
            AngularGradient(colors: [AppTheme.text.opacity(0), AppTheme.text], center: .center),
            lineWidth: line
        )
    }
}

/// A running tool's live dot (§7.4): TEXT, with a ring that swells and fades once per 1.6 s.
/// Reduce Motion: the dot alone. `label` is what VoiceOver reads; without one it is decoration.
struct PulsingDot: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    var size: CGFloat = 7
    var label: String?

    var body: some View {
        Circle()
            .fill(AppTheme.text)
            .frame(width: size, height: size)
            .background {
                if !reduceMotion {
                    TimelineView(.animation) { context in
                        let swell = PulseMotion.swell(at: context.date.timeIntervalSinceReferenceDate)
                        Circle()
                            .fill(AppTheme.text.opacity(PulseMotion.startOpacity * (1 - swell)))
                            .frame(width: size + 2 * CGFloat(PulseMotion.spread * swell),
                                   height: size + 2 * CGFloat(PulseMotion.spread * swell))
                    }
                }
            }
            .accessibilityElement()
            .accessibilityLabel(label ?? "")
            .accessibilityHidden(label == nil)
    }
}

/// "Thinking" with a light sweep across it (§7.6): MUTED → TEXT → MUTED, once per 1.7 s. Reduce
/// Motion: MUTED, still.
struct ShimmerText: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let text: String

    private static let stops: [Gradient.Stop] = {
        let colors = [AppTheme.muted, AppTheme.muted, AppTheme.text, AppTheme.muted, AppTheme.muted]
        return zip(ShimmerMotion.stops, colors).map { pair in
            Gradient.Stop(color: pair.1, location: CGFloat(pair.0))
        }
    }()

    var body: some View {
        if reduceMotion {
            Text(text).foregroundStyle(AppTheme.muted)
        } else {
            TimelineView(.animation) { context in
                let start = ShimmerMotion.gradientStart(phase: ShimmerMotion.phase(at: context.date.timeIntervalSinceReferenceDate))
                Text(text).foregroundStyle(LinearGradient(
                    stops: Self.stops,
                    startPoint: UnitPoint(x: CGFloat(start), y: 0.5),
                    endPoint: UnitPoint(x: CGFloat(start + ShimmerMotion.widthFactor), y: 0.5)
                ))
            }
        }
    }
}

/// Time since `start` in the chat's one format (R1), with tabular digits: "4.2s", "1m 05s"; in
/// `whole` seconds for processes ("14s"). Ticks ten times a second (once for whole seconds).
struct ElapsedText: View {
    let start: Date
    var style: DurationStyle = .tenths

    var body: some View {
        TimelineView(.periodic(from: start, by: style == .whole ? 1 : 0.1)) { context in
            Text(ChatDuration.text(context.date.timeIntervalSince(start), style: style))
                .monospacedDigit()
        }
    }
}

/// A fold's chevron (README §2): FAINT, pointing to the reading direction when closed (right, or
/// left in RTL) and down when open, turning on `spring` (at once under Reduce Motion, from the
/// caller's animation).
struct DisclosureChevron: View {
    @Environment(\.layoutDirection) private var layoutDirection
    let open: Bool
    var style: AppTextStyle = .caption
    /// A to-do or queue card over the composer: up while folded, down when open.
    var foldsUp = false

    var body: some View {
        Image(systemName: "chevron.right")
            .font(AppFont.symbol(style, .semibold))
            .foregroundStyle(AppTheme.faint)
            .rotationEffect(.degrees(angle))
            .accessibilityHidden(true)
    }

    private var angle: Double {
        if foldsUp { return open ? 90 : -90 }
        if open { return 90 }
        return layoutDirection == .rightToLeft ? 180 : 0
    }
}

/// The MUTED stop square of a stopped call or turn (README §2): a rounded square, no tint.
struct StopSquare: View {
    var size: CGFloat = 9

    var body: some View {
        RoundedRectangle(cornerRadius: size * 0.25, style: .continuous)
            .fill(AppTheme.muted)
            .frame(width: size, height: size)
            .accessibilityHidden(true)
    }
}

/// How a row arrives (§7.9). `.send`: the owner's bubble springs up out of the composer (from
/// 36 pt lower, at 90 %, with `bounce`). `.rise`: an assistant block rises 10 pt with `spring`.
/// Reduce Motion: a fade of at most 150 ms, nothing travels. A row that does not `animate` (from
/// history, or brought back by a scroll) is there at once.
struct ArrivalEffect: ViewModifier {
    enum Style {
        case send
        case rise
        case fade
    }

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let style: Style
    @State private var arrived: Bool

    init(_ style: Style, animates: Bool) {
        self.style = style
        _arrived = State(initialValue: !animates)
    }

    func body(content: Content) -> some View {
        let fadeOnly = style == .fade
        let still = arrived || reduceMotion || fadeOnly
        let visible = arrived || (fadeOnly && reduceMotion)
        let travel = style == .send ? MotionTokens.sendTravel : MotionTokens.riseTravel
        let scale = style == .send ? MotionTokens.sendScale : 1
        content
            .opacity(visible ? 1 : 0)
            .scaleEffect(still ? 1 : CGFloat(scale), anchor: .bottomTrailing)
            .offset(y: still ? 0 : CGFloat(travel))
            .onAppear {
                guard !arrived else { return }
                if fadeOnly && reduceMotion {
                    arrived = true
                    return
                }
                let anim: Animation? = fadeOnly
                    ? .easeOut(duration: 0.15)
                    : Motion.reduced(reduceMotion, style == .send ? Motion.bounce : Motion.spring)
                withAnimation(anim) {
                    arrived = true
                }
            }
    }
}

extension View {
    /// See `ArrivalEffect`.
    func arrival(_ style: ArrivalEffect.Style, animates: Bool) -> some View {
        modifier(ArrivalEffect(style, animates: animates))
    }
}

/// A run of streamed text still arriving (§7.7), and when it came.
struct FreshText: TextAttribute {
    /// Seconds since the reference date; `.infinity` is not shown yet.
    let arrivedAt: Double
}

/// Draws a streamed paragraph: runs marked `FreshText` fade in and sharpen from a 6 pt blur over
/// `word` from when they came; the rest draws as it is.
struct FreshTextRenderer: TextRenderer {
    var now: Double

    func draw(layout: Text.Layout, in context: inout GraphicsContext) {
        for line in layout {
            for run in line {
                guard let fresh = run[FreshText.self] else {
                    context.draw(run)
                    continue
                }
                let age = now - fresh.arrivedAt
                let opacity = StreamReveal.opacity(age: age)
                guard opacity > 0 else { continue }
                var copy = context
                copy.opacity = opacity
                let blur = StreamReveal.blur(age: age)
                if blur > 0.05 {
                    copy.addFilter(.blur(radius: CGFloat(blur)))
                }
                copy.draw(run)
            }
        }
    }
}

extension View {
    /// The Mono composer's box (§7.2): SURFACE, a BORDER hairline that turns ACCENT_LINE with a
    /// soft halo while focused (only these move, with `animation`), and the mockup's shadow
    /// (deeper in dark mode).
    func composerSurface(focused: Bool, dark: Bool, animation: Animation) -> some View {
        let shape = RoundedRectangle(cornerRadius: CGFloat(ShapeTokens.composerRadius), style: .continuous)
        let shadow = ShapeTokens.composerShadow(dark: dark)
        return clipShape(shape)
            .background(AppTheme.surface, in: shape)
            .overlay {
                shape.strokeBorder(focused ? AppTheme.accentLine : AppTheme.border, lineWidth: 1)
                    .animation(animation, value: focused)
            }
            .background {
                shape
                    .stroke(AppTheme.accentSoft, lineWidth: CGFloat(ShapeTokens.haloWidth) * 2)
                    .opacity(focused ? 1 : 0)
                    .animation(animation, value: focused)
            }
            .shadow(color: .black.opacity(shadow.opacity), radius: CGFloat(shadow.blur / 2), y: CGFloat(shadow.y))
    }

    /// The Mono card (§7.4): SURFACE with a BORDER hairline, or edged in `tint` (a failed or
    /// stopped call).
    func monoCard(radius: Double, tint: Color? = nil) -> some View {
        let shape = RoundedRectangle(cornerRadius: CGFloat(radius), style: .continuous)
        return background(AppTheme.surface, in: shape)
            .clipShape(shape)
            .overlay {
                shape.strokeBorder(tint?.opacity(0.6) ?? AppTheme.border, lineWidth: 1)
            }
    }
}

/// The primary action (§1: ACCENT with an on-accent label), as a filled capsule; SURFACE_ALT with
/// a muted label while disabled. Stock `.borderedProminent` keeps a white label whatever the tint,
/// which ACCENT's near-white would hide in dark mode.
struct MonoProminentButtonStyle: ButtonStyle {
    @Environment(\.isEnabled) private var isEnabled
    @Environment(\.controlSize) private var controlSize
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func makeBody(configuration: Configuration) -> some View {
        let large = controlSize == .large || controlSize == .extraLarge
        configuration.label
            .font(AppFont.ui(.body, .semibold))
            .foregroundStyle(isEnabled ? AppTheme.onAccent : AppTheme.muted)
            .padding(.horizontal, large ? 20 : 14)
            .padding(.vertical, large ? 14 : 7)
            .background(isEnabled ? AppTheme.accent : AppTheme.surfaceAlt, in: Capsule())
            .contentShape(Capsule())
            .opacity(configuration.isPressed ? 0.8 : 1)
            .scaleEffect(configuration.isPressed && !reduceMotion ? 0.97 : 1)
            .animation(Motion.reduced(reduceMotion, .easeOut(duration: Motion.micro)), value: configuration.isPressed)
    }
}

extension ButtonStyle where Self == MonoProminentButtonStyle {
    /// See `MonoProminentButtonStyle`.
    static var monoProminent: MonoProminentButtonStyle { MonoProminentButtonStyle() }
}

/// Switches turn SUCCESS when on: with the TEXT tint every other control takes, an on switch in
/// dark mode is a near-white track under a white knob. `Toggle(configuration)` keeps the toggle's
/// own style (a switch in lists and forms, a checkmark in a menu) and changes only its tint.
struct MonoSwitchToggleStyle: ToggleStyle {
    func makeBody(configuration: Configuration) -> some View {
        Toggle(configuration)
            .tint(AppTheme.success)
    }
}

extension View {
    /// Grok Mono lists (the graphite layers, not the system's grouped background): WINDOW
    /// behind the list. Its rows take SURFACE with `monoListRows()`.
    func monoListBackground() -> some View {
        scrollContentBackground(.hidden)
            .background(AppTheme.window)
    }

    /// Grok Mono list rows: SURFACE on the list's WINDOW (applied to a list's content, it reaches
    /// every row of its sections).
    func monoListRows() -> some View {
        listRowBackground(AppTheme.surface)
    }
}

/// The dot leading the chat header's status line (§8): TEXT (or WARNING while waiting on the
/// owner), with a soft ring while a turn runs or waits.
struct StatusDot: View {
    @Environment(\.colorScheme) private var colorScheme
    let running: Bool
    var warning = false

    var body: some View {
        let size = CGFloat(ShapeTokens.statusDot)
        let color = warning ? AppTheme.warning : AppTheme.text
        Circle()
            .fill(color)
            .frame(width: size, height: size)
            .background {
                if running {
                    Circle()
                        .fill(color.opacity(ShapeTokens.statusDotRingOpacity(dark: colorScheme == .dark)))
                        .padding(-CGFloat(ShapeTokens.statusDotRing))
                }
            }
            .accessibilityHidden(true)
    }
}

/// The buttons of the chat's cards (README §2 Approval, Clarify, Sudo): 44 high capsules in the
/// label size. Primary is ACCENT with an on-accent label (Allow once, Submit); secondary
/// SURFACE_ALT (the quieter allows); ghost and destructive have no fill, in MUTED and DANGER words
/// (Skip, Reject). No green or red fills: colour is for what needs attention.
struct ChatCardButtonStyle: ButtonStyle {
    enum Role {
        case primary
        case secondary
        case ghost
        case destructive
    }

    @Environment(\.isEnabled) private var isEnabled
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let role: Role
    /// Fill the width it is given (the approval grid); otherwise as wide as its label.
    var fills = true

    func makeBody(configuration: Configuration) -> some View {
        let bare = role == .ghost || role == .destructive
        configuration.label
            .font(AppFont.ui(.subheadline, .medium))
            .foregroundStyle(foreground)
            .multilineTextAlignment(.center)
            .lineLimit(2)
            .padding(.horizontal, bare ? 10 : 16)
            .padding(.vertical, 6)
            .frame(maxWidth: fills ? .infinity : nil, minHeight: 44)
            .background(background, in: Capsule())
            .contentShape(Capsule())
            .opacity(isEnabled ? (configuration.isPressed ? 0.85 : 1) : 0.55)
            .scaleEffect(configuration.isPressed && !reduceMotion ? 0.96 : 1)
            .animation(Motion.reduced(reduceMotion, .easeOut(duration: Motion.micro)), value: configuration.isPressed)
    }

    private var foreground: Color {
        switch role {
        case .primary: AppTheme.onAccent
        case .secondary: AppTheme.text
        case .ghost: AppTheme.muted
        case .destructive: AppTheme.danger
        }
    }

    private var background: Color {
        switch role {
        case .primary: AppTheme.accent
        case .secondary: AppTheme.surfaceAlt
        case .ghost, .destructive: Color.clear
        }
    }
}
