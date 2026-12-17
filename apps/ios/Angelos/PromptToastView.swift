import HermesCore
import SwiftUI
import UIKit

/// Per-window observable store for the top prompt notice: its toast state, the
/// board that orders the notices, which chats' local sheets cover it, and the prompt to bring into
/// view once its chat opens (`ChatView` scrolls to it, then clears it).
@MainActor
@Observable
final class PromptToastStore {
    var notice = PromptToastState()
    var localSheetsOpen: Set<HermesAppModel.ChatTab.ID> = []
    /// A tapped notice's prompt: its chat and the row of its card.
    var reveal: PromptReveal?
    let board = PromptNoticeBoard()

    var noticeBinding: Binding<PromptToastState> {
        Binding(
            get: { self.notice },
            set: { state in
                // Without a change, the toast must not be drawn again (each hardware key comes here).
                if self.notice != state { self.notice = state }
            }
        )
    }

    func setLocalSheetOpen(_ open: Bool, for tabId: HermesAppModel.ChatTab.ID) {
        if open {
            localSheetsOpen.insert(tabId)
        } else {
            localSheetsOpen.remove(tabId)
        }
    }

    func prune(keeping activeTabs: Set<HermesAppModel.ChatTab.ID>) {
        localSheetsOpen.formIntersection(activeTabs)
    }
}

/// Slide-from-above enter/leave transition: translates by `-(height + TOAST_ENTER_EXTRA)` using
/// the view's exact laid-out height (zero flash), or fades in place under Reduce Motion.
private struct PromptToastTransition: Transition {
    let reduceMotion: Bool

    func body(content: Content, phase: TransitionPhase) -> some View {
        if reduceMotion {
            content
                .opacity(phase.isIdentity ? 1 : 0)
                .allowsHitTesting(phase.isIdentity)
        } else {
            content
                .visualEffect { effect, proxy in
                    effect.offset(y: phase.isIdentity ? 0 : -(proxy.size.height + CGFloat(ShapeTokens.toastEnterExtra)))
                }
                .allowsHitTesting(phase.isIdentity)
        }
    }
}

/// Reusable floating notice toast container anchored at the top of the screen (over the header,
/// under the status bar / safe area): SURFACE + 1 pt BORDER, 24 pt continuous radius on iOS, toast
/// drop shadow, 26 pt tone-coloured glyph badge, phone idiom (8 pt insets, full width − 16, up to 2
/// title lines) vs pad idiom (16 pt margins, 560 pt max width, 1 title line), optional "1 of N"
/// count, minimise chevron, up to 2 stacked lips peeking beneath, swipe-up to minimise, and a
/// centred minimised pill sized to leave the Back and trailing toolbar buttons clear.
struct FloatingToastContainer: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    let symbol: String
    /// The notice's colour: WARNING, DANGER, or the neutral TEXT on
    /// ACCENT_SOFT of non-alarming chrome.
    var tone: PromptNoticeTone = .warning
    let title: String
    let count: Int
    let countWords: String?
    let pillWords: String
    let lips: Int
    let minimised: Bool
    let containerWidth: CGFloat
    let canOpen: Bool
    let onOpen: () -> Void
    let onMinimise: () -> Void
    let onExpand: () -> Void

    @State private var dragOffset: CGFloat = 0

    /// Idiom-based phone rule (spec items 2, 3, 7): phones keep 8 pt insets, full width − 16, and
    /// two title lines in every orientation including Pro Max landscape.
    private var isPhone: Bool { UIDevice.current.userInterfaceIdiom == .phone }

    private var horizontalInset: CGFloat {
        CGFloat(isPhone ? ShapeTokens.toastPhoneInset : ShapeTokens.toastSideMargin)
    }

    var body: some View {
        Group {
            if minimised {
                minimisedPill
            } else {
                expandedCard
                    .padding(.horizontal, horizontalInset)
            }
        }
        .padding(.top, CGFloat(ShapeTokens.toastTop))
        .frame(maxWidth: .infinity, alignment: .top)
    }

    private var minimisedPill: some View {
        let shadow = ShapeTokens.toastShadow(dark: colorScheme == .dark)
        let width = containerWidth > 0 ? Double(containerWidth) : 390
        let pillLayout = PromptToastState.minimisedPillLayout(containerWidth: width, isPhone: isPhone)
        return Button(action: onExpand) {
            HStack(spacing: pillLayout.compact ? 6 : 8) {
                glyphBadge(diameter: 22, iconSize: 12)
                if pillLayout.compact {
                    Text("\(count)")
                        .font(AppFont.ui(.footnote, .semibold).monospacedDigit())
                        .foregroundStyle(AppTheme.text)
                        .lineLimit(1)
                } else {
                    Text(pillWords)
                        .font(AppFont.ui(.footnote, .semibold))
                        .foregroundStyle(AppTheme.text)
                        .lineLimit(1)
                        .truncationMode(.tail)
                }
            }
            .padding(.leading, 5)
            .padding(.trailing, pillLayout.compact ? 10 : 12)
            .padding(.vertical, 5)
            .frame(minHeight: 34)
            .background(AppTheme.surface, in: Capsule())
            .overlay(Capsule().strokeBorder(AppTheme.border, lineWidth: 1))
            .shadow(color: .black.opacity(shadow.opacity), radius: CGFloat(shadow.blur / 2), y: CGFloat(shadow.y))
            .shadow(color: .black.opacity(colorScheme == .dark ? 0.30 : 0.06), radius: 4, y: 2)
            .frame(minHeight: 36)
            .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .frame(maxWidth: CGFloat(pillLayout.maxWidth))
        .accessibilityLabel(pillWords)
        .accessibilityHint("Expands the prompt")
    }

    private var expandedCard: some View {
        let radius = CGFloat(ShapeTokens.toastRadius)
        let shape = RoundedRectangle(cornerRadius: radius, style: .continuous)
        let shadow = ShapeTokens.toastShadow(dark: colorScheme == .dark)

        return HStack(spacing: 0) {
            Button(action: onOpen) {
                HStack(alignment: .center, spacing: 9) {
                    glyphBadge(diameter: 26, iconSize: 13)
                    Text(title)
                        .font(AppFont.ui(.subheadline, .semibold))
                        .foregroundStyle(AppTheme.text)
                        .lineLimit(isPhone ? 2 : 1)
                        .fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    if let countWords {
                        Text(countWords)
                            .font(AppFont.caption.monospacedDigit())
                            .foregroundStyle(AppTheme.faint)
                            .fixedSize()
                    }
                }
                .padding(.leading, 14)
                .padding(.trailing, 4)
                .padding(.vertical, 10)
                .frame(minHeight: 44)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .disabled(!canOpen)
            .accessibilityLabel(countWords.map { "\(title), \($0)" } ?? title)
            .accessibilityHint("Opens the chat at the request")

            Button(action: onMinimise) {
                Image(systemName: "chevron.up")
                    .font(AppFont.symbol(size: 13, weight: .semibold))
                    .foregroundStyle(AppTheme.faint)
                    .frame(minWidth: 44, minHeight: 44)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel("Minimise")
            .accessibilityHint("Collapses to a pill at the top")
        }
        .padding(.trailing, 4)
        .contentShape(Rectangle())
        .simultaneousGesture(minimiseDragGesture)
        .frame(maxWidth: isPhone ? .infinity : CGFloat(ShapeTokens.toastMaxWidth), alignment: .leading)
        .fixedSize(horizontal: false, vertical: true)
        .background(AppTheme.surface, in: shape)
        .overlay(shape.strokeBorder(AppTheme.border, lineWidth: 1))
        .background(alignment: .bottom) { stackedLips }
        .shadow(color: .black.opacity(shadow.opacity), radius: CGFloat(shadow.blur / 2), y: CGFloat(shadow.y))
        .shadow(color: .black.opacity(colorScheme == .dark ? 0.30 : 0.06), radius: 4, y: 2)
        .offset(y: reduceMotion ? 0 : dragOffset)
        .accessibilityElement(children: .contain)
    }

    private func glyphBadge(diameter: CGFloat, iconSize: CGFloat) -> some View {
        let (colour, fill): (Color, Color) = switch tone {
        case .warning: (AppTheme.warning, AppTheme.warning.opacity(0.16))
        case .danger: (AppTheme.danger, AppTheme.danger.opacity(0.16))
        case .neutral: (AppTheme.text, AppTheme.accentSoft)
        }
        return Circle()
            .fill(fill)
            .frame(width: diameter, height: diameter)
            .overlay {
                Image(systemName: symbol)
                    .font(AppFont.symbol(size: iconSize, weight: .medium))
                    .foregroundStyle(colour)
            }
            .accessibilityHidden(true)
    }

    @ViewBuilder
    private var stackedLips: some View {
        ZStack(alignment: .bottom) {
            if lips >= 2 {
                lip(inset: 28, below: 13, opacity: 0.45)
            }
            if lips >= 1 {
                lip(inset: 14, below: 7, opacity: 0.85)
            }
        }
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }

    private func lip(inset: CGFloat, below: CGFloat, opacity: Double) -> some View {
        let shape = UnevenRoundedRectangle(
            topLeadingRadius: 0,
            bottomLeadingRadius: 16,
            bottomTrailingRadius: 16,
            topTrailingRadius: 0,
            style: .continuous
        )
        return shape
            .fill(AppTheme.surfaceAlt)
            .overlay(shape.strokeBorder(AppTheme.border, lineWidth: 1))
            .frame(height: 20)
            .padding(.horizontal, inset)
            .offset(y: below)
            .opacity(opacity)
    }

    private var minimiseDragGesture: some Gesture {
        DragGesture(minimumDistance: 12)
            .onChanged { value in
                guard !reduceMotion else { return }
                if value.translation.height < 0, abs(value.translation.height) > abs(value.translation.width) {
                    dragOffset = value.translation.height
                } else {
                    dragOffset = 0
                }
            }
            .onEnded { value in
                let shouldMinimise = PromptToastState.shouldMinimiseDrag(
                    translationX: Double(value.translation.width),
                    translationY: Double(value.translation.height),
                    predictedEndTranslationY: Double(value.predictedEndTranslation.height)
                )
                if shouldMinimise {
                    dragOffset = 0
                    onMinimise()
                } else {
                    withAnimation(Motion.reduced(reduceMotion, Motion.spring)) {
                        dragOffset = 0
                    }
                }
            }
    }
}

/// Observes UIKit modal/alert/popover presentations strictly within the toast's OWN `UIWindow` and
/// `UIWindowScene` (never other iPad windows) and publishes changes so controls re-enable cleanly
/// when a presented overlay dismisses. Internal, not private, for `PromptToastWindowTests`.
@MainActor
final class OwningWindowPresentationTracker {
    weak var window: UIWindow?

    var isCoveredNow: Bool {
        guard let window else { return false }
        if window.rootViewController?.presentedViewController != nil {
            return true
        }
        // Only a window that took the input (key) covers the toast. UIKit's text window
        // (`UITextEffectsWindow`) sits above the app's from the first text field focus until the app
        // quits, also with the keyboard closed, but it is never key: counting it left every prompt
        // unanswerable once the user had typed.
        if let scene = window.windowScene {
            return scene.windows.contains { other in
                other !== window && !other.isHidden && other.isKeyWindow && other.windowLevel > window.windowLevel
            }
        }
        return false
    }
}

private struct WindowPresentationObserver: UIViewRepresentable {
    let tracker: OwningWindowPresentationTracker
    @Binding var isCovered: Bool

    func makeCoordinator() -> Coordinator {
        Coordinator(tracker: tracker, onChange: { covered in
            if isCovered != covered {
                isCovered = covered
            }
        })
    }

    func makeUIView(context: Context) -> ObserverView {
        let view = ObserverView()
        view.isHidden = true
        view.isUserInteractionEnabled = false
        view.onWindowOrStateChange = { [weak coordinator = context.coordinator] window in
            coordinator?.attach(to: window)
        }
        return view
    }

    func updateUIView(_ uiView: ObserverView, context: Context) {
        context.coordinator.onChange = { covered in
            if isCovered != covered {
                isCovered = covered
            }
        }
        context.coordinator.attach(to: uiView.window)
    }

    final class ObserverView: UIView {
        var onWindowOrStateChange: ((UIWindow?) -> Void)?

        override func didMoveToWindow() {
            super.didMoveToWindow()
            onWindowOrStateChange?(window)
        }

        override func tintColorDidChange() {
            super.tintColorDidChange()
            onWindowOrStateChange?(window)
        }

        override func layoutSubviews() {
            super.layoutSubviews()
            onWindowOrStateChange?(window)
        }
    }

    @MainActor
    final class Coordinator {
        let tracker: OwningWindowPresentationTracker
        var onChange: (Bool) -> Void
        nonisolated(unsafe) private var tokens: [NSObjectProtocol] = []

        init(tracker: OwningWindowPresentationTracker, onChange: @escaping (Bool) -> Void) {
            self.tracker = tracker
            self.onChange = onChange
            let center = NotificationCenter.default
            let names: [Notification.Name] = [
                UIWindow.didBecomeKeyNotification,
                UIWindow.didResignKeyNotification,
                UIWindow.didBecomeVisibleNotification,
                UIWindow.didBecomeHiddenNotification,
            ]
            tokens = names.map { name in
                center.addObserver(forName: name, object: nil, queue: .main) { [weak self] note in
                    MainActor.assumeIsolated {
                        self?.handleWindowNotification(note)
                    }
                }
            }
        }

        deinit {
            for token in tokens {
                NotificationCenter.default.removeObserver(token)
            }
        }

        func attach(to window: UIWindow?) {
            tracker.window = window
            sync()
        }

        private func handleWindowNotification(_ note: Notification) {
            guard let ownerWindow = tracker.window else { return }
            if let notifiedWindow = note.object as? UIWindow,
               notifiedWindow.windowScene !== ownerWindow.windowScene {
                return
            }
            sync()
        }

        func sync() {
            onChange(tracker.isCoveredNow)
        }
    }
}

/// The top prompt notice: it only says that a prompt waits in ANOTHER chat,
/// "Approval needed · Deploy chat", and Open takes the owner there, at the prompt. It wires
/// `PromptToastState` (enter/expand/swap gating, minimise, stacking) over the notices, posts one
/// announcement per notice, observes the owning window's overlays, and keeps the iPad shortcuts
/// (⌥⌘↑ focuses it, Return opens, Escape minimises).
struct PromptToastOverlay: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass
    @Environment(\.modalWindowId) private var modalWindowId

    let notices: [ChatPromptNotice]
    let containerSize: CGSize
    let localSheetOpen: Bool
    let chatOpen: Bool
    @Binding var state: PromptToastState
    let open: (ChatPromptNotice) -> Void

    @State private var windowCovered = false
    @State private var windowTracker = OwningWindowPresentationTracker()
    @FocusState private var toastFocused: Bool

    private var promptSignature: [ChatPendingPrompt] { notices.map(\.prompt) }

    /// On phone / compact layouts with a chat open, start minimised so the chat header stays clear.
    private var preferMinimised: Bool {
        chatOpen && (UIDevice.current.userInterfaceIdiom == .phone || horizontalSizeClass == .compact)
    }

    /// Overlays above the toast in THIS window (sheets, menus, alerts, command palette) own input
    /// first. Scoped strictly to `modalWindowId` and `windowTracker`'s owning window/scene.
    private var hasBlockingOverlay: Bool {
        localSheetOpen
            || model.isCommandPalettePresented
            || model.isGatewaySwitcherPresented
            || model.activeModal(window: modalWindowId) != nil
            || model.pendingConfirmation != nil
            || model.renameRequest != nil
            || model.pendingChatLink != nil
            || model.modelConfirmation != nil
            || (model.rootOwnsFeedback(inWindow: modalWindowId) && model.lastError != nil)
            || windowCovered
            || windowTracker.isCoveredNow
    }

    private func noticeFor(_ prompt: ChatPendingPrompt) -> ChatPromptNotice? {
        notices.first { $0.prompt.identity == prompt.identity }
    }

    var body: some View {
        ZStack(alignment: .top) {
            // Hidden ⌥⌘↑ focus shortcut for hardware keyboards on iPad; never steals focus on arrival.
            if state.isShown {
                Button("Focus prompt") {
                    guard !hasBlockingOverlay, state.isShown else { return }
                    state.expand(at: Date.now.timeIntervalSinceReferenceDate, reduceMotion: reduceMotion)
                    toastFocused = true
                }
                .keyboardShortcut(.upArrow, modifiers: [.command, .option])
                .frame(width: 0, height: 0)
                .opacity(0)
                .accessibilityHidden(true)
            }

            if let active = state.activePrompt, let toast = state.activeToast, let shown = noticeFor(active) {
                toastView(notice: shown, toast: toast)
                    .transition(PromptToastTransition(reduceMotion: reduceMotion))
            }
        }
        .background(
            WindowPresentationObserver(tracker: windowTracker, isCovered: $windowCovered)
                .frame(width: 0, height: 0)
        )
        .animation(Motion.reduced(reduceMotion, Motion.spring), value: state.isShown)
        .animation(Motion.reduced(reduceMotion, Motion.spring), value: state.minimised)
        .onAppear { syncNow() }
        .onChange(of: promptSignature) { _, _ in syncNow() }
        .onChange(of: reduceMotion) { _, _ in syncNow() }
        .onChange(of: preferMinimised) { _, _ in syncNow() }
        .task(id: state.gateToken) {
            guard let deadline = state.gateDeadline else { return }
            let remaining = deadline - Date.now.timeIntervalSinceReferenceDate
            if remaining > 0 {
                try? await Task.sleep(for: .seconds(remaining))
            }
            guard !Task.isCancelled else { return }
            let now = max(Date.now.timeIntervalSinceReferenceDate, deadline)
            state.settle(at: now)
        }
        // While a non-model UIKit overlay (e.g. a system popover) covers this window, re-check
        // until it dismisses so controls always re-enable cleanly. Zero cost when uncovered.
        .task(id: windowCovered) {
            guard windowCovered else { return }
            while !Task.isCancelled && windowCovered {
                try? await Task.sleep(for: .milliseconds(150))
                if !windowTracker.isCoveredNow {
                    windowCovered = false
                }
            }
        }
    }

    private func toastView(notice: ChatPromptNotice, toast: PromptToast) -> some View {
        let canOpen = state.canAnswer(identity: notice.prompt.identity) && !hasBlockingOverlay
        return FloatingToastContainer(
            symbol: ChatPendingPrompts.symbol(notice.notice.kind),
            tone: notice.notice.tone,
            title: notice.notice.title,
            count: Int(toast.count),
            countWords: ChatPendingPrompts.countWords(toast),
            pillWords: promptNoticePillWords(toast: toast, title: notice.notice.title),
            lips: PromptToastState.lipCount(Int(toast.count)),
            minimised: toast.minimised,
            containerWidth: containerSize.width,
            canOpen: canOpen,
            onOpen: { openIfAllowed(notice) },
            onMinimise: {
                toastFocused = false
                state.minimise()
            },
            onExpand: {
                state.expand(at: Date.now.timeIntervalSinceReferenceDate, reduceMotion: reduceMotion)
            }
        )
        .focusable(!toast.minimised)
        .focused($toastFocused)
        .onKeyPress(phases: [.down, .repeat, .up]) { press in
            handleKeyPress(press, notice: notice)
        }
    }

    private func syncNow() {
        let announcement = state.sync(
            prompts: promptSignature,
            now: Date.now.timeIntervalSinceReferenceDate,
            reduceMotion: reduceMotion,
            preferMinimised: preferMinimised
        )
        if announcement != nil, let active = state.activePrompt, let shown = noticeFor(active) {
            AccessibilityNotification.Announcement(shown.notice.title).post()
        }
    }

    private func openIfAllowed(_ notice: ChatPromptNotice) {
        guard state.canAnswer(identity: notice.prompt.identity), !hasBlockingOverlay else { return }
        toastFocused = false
        open(notice)
    }

    // MARK: Hardware keyboard (iPad)

    private func handleKeyPress(_ press: KeyPress, notice: ChatPromptNotice) -> KeyPress.Result {
        guard !hasBlockingOverlay else { return .ignored }
        let keyName: String = switch press.key {
        case .return: "enter"
        case .escape: "escape"
        default: press.characters
        }
        let isRepeat = press.phase.contains(.repeat)
        if press.phase.contains(.up) {
            return .ignored
        }
        if isRepeat {
            // Held Return or Escape never acts twice; other keys pass through.
            return (keyName == "enter" || keyName == "escape") ? .handled : .ignored
        }
        guard let command = PromptToastState.interpretKey(
            key: keyName,
            hasModifiers: !press.modifiers.isEmpty,
            isRepeat: false,
            containerFocused: toastFocused
        ) else {
            return .ignored
        }
        switch command {
        case .minimise:
            toastFocused = false
            state.minimise()
            return .handled
        case .primary:
            openIfAllowed(notice)
            return .handled
        }
    }
}
