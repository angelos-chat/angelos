import Foundation
import Observation
import HermesCore

/// Bot Screen, watch only (desktop `plugins/hermes-bots/screen-pane.tsx`, `screen-state.ts`,
/// upstream `bba2061988e`): one window per bot shows its headless desktop on the gateway host.
/// The gateway owns the runtime and the lease; this is a cache of it. No input is ever sent, and
/// nothing here installs, stops or takes over the screen.

/// The bot a Screen window watches (the window's restorable value).
struct BotScreenKey: Hashable, Codable, Sendable, Identifiable {
    /// `WindowGroup` id of the Screen windows.
    static let windowId = "bot-screen"

    let gatewayId: String
    let profile: String
    var id: Self { self }

    /// `RosterBot.id`.
    var botId: String { "\(gatewayId)::\(profile)" }
}

/// The stream, as the window paints it.
enum ScreenStream: Equatable, Sendable {
    case idle
    case connecting
    case live(width: Int, height: Int)
    case ended(reason: String, code: UInt16?)

    var isLive: Bool {
        if case .live = self { true } else { false }
    }
}

/// What the window shows: desktop's ladder, top first (`screen-pane.tsx:420-470`).
enum ScreenPhase: Equatable, Sendable {
    /// The first status read is on its way.
    case checking
    /// The status could not be read (the gateway is not connected, an error).
    case failed(String)
    /// `display.status` is not a method there (-32601).
    case needsNewerHermes
    case unsupported
    case notInstalled(command: String?)
    case off(blocker: String?)
    case connecting
    case live
    case ended(reason: String)
}

/// One Screen window's state.
struct BotScreenState: Equatable, Sendable {
    var status: DisplayStatus?
    /// The newest lease seen (`display.lease` events and status reads; never an older epoch).
    var lease: DisplayLease?
    var unavailable = false
    var statusError: String?
    /// A refused Start, shown under the button.
    var actionError: String?
    var stream: ScreenStream = .idle
    var starting = false

    var phase: ScreenPhase { ScreenRules.phase(self) }
}

enum ScreenRules {
    static func phase(_ s: BotScreenState) -> ScreenPhase {
        if s.unavailable { return .needsNewerHermes }
        guard let status = s.status else { return s.statusError.map(ScreenPhase.failed) ?? .checking }
        if !status.supported { return .unsupported }
        if !status.installed { return .notInstalled(command: status.installCommand) }
        if !status.running { return .off(blocker: status.blocker) }
        switch s.stream {
        case .live: return .live
        case .ended(let reason, _): return .ended(reason: reason)
        case .idle, .connecting: return .connecting
        }
    }

    /// The toolbar's control badge (desktop `agentControls` / `otherControls`): a watcher never
    /// holds the lease, so a human holder is always someone else.
    static func controlLabel(_ lease: DisplayLease?) -> String {
        lease?.holder == .human ? "Someone has control" : "Bot in control"
    }

    /// `display · geometry` (`:20 · 1280x800`).
    static func displayLabel(_ status: DisplayStatus?) -> String? {
        guard let status, status.running else { return nil }
        let parts = [status.display, status.geometry.isEmpty ? nil : status.geometry].compactMap { $0 }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    /// A lease older than the one held is a slower message about the past (`isOlderLease`).
    static func accepts(_ next: DisplayLease, over held: DisplayLease?) -> Bool {
        held.map { next.epoch >= $0.epoch } ?? true
    }

    /// The gateway's own words for a `display.*` refusal (5300 + message).
    static func message(_ error: Error) -> String {
        if case HermesError.Rpc(_, let message) = error, !message.isEmpty { return message }
        return error.hermesMessage
    }

    static func isMethodMissing(_ error: Error) -> Bool {
        if case HermesError.Rpc(let code, _) = error { return code == -32601 }
        return false
    }
}

/// The screen's picture: the core's dirty regions (`B G R X` pixels) painted into one buffer.
/// Kept apart from `HermesAppModel.screens` so ~15 frames a second redraw only the picture; the
/// view turns it into an image (`Platform/ScreenCanvasImage.swift`) on each new `revision`.
@MainActor
@Observable
final class ScreenCanvas {
    /// Bumped by every painted update.
    private(set) var revision = 0
    private(set) var width = 0
    private(set) var height = 0
    @ObservationIgnored private(set) var pixels: [UInt8] = []

    /// Paint one update; a new frame size starts a new (black) buffer.
    func apply(_ update: ScreenUpdate) {
        let (fw, fh) = (Int(update.frameWidth), Int(update.frameHeight))
        let (x, y, w, h) = (Int(update.x), Int(update.y), Int(update.width), Int(update.height))
        guard fw > 0, fh > 0, x + w <= fw, y + h <= fh, update.pixels.count == w * h * 4 else { return }
        if fw != width || fh != height {
            width = fw
            height = fh
            pixels = [UInt8](repeating: 0, count: fw * fh * 4)
        }
        let rowBytes = w * 4
        update.pixels.withUnsafeBytes { (src: UnsafeRawBufferPointer) in
            pixels.withUnsafeMutableBytes { (dst: UnsafeMutableRawBufferPointer) in
                guard let from = src.baseAddress, let to = dst.baseAddress else { return }
                for row in 0..<h {
                    (to + ((y + row) * fw + x) * 4).copyMemory(from: from + row * rowBytes, byteCount: rowBytes)
                }
            }
        }
        revision &+= 1
    }

    func clear() {
        width = 0
        height = 0
        pixels = []
        revision &+= 1
    }

    /// `[B, G, R, X]` at `(x, y)` (tests).
    func pixel(x: Int, y: Int) -> [UInt8] {
        guard x < width, y < height else { return [] }
        let at = (y * width + x) * 4
        return Array(pixels[at..<at + 4])
    }
}

/// One callback of a screen stream, as a value that can cross into the main actor.
enum ScreenBridgeEvent: Sendable {
    case state(ScreenState)
    case status(DisplayStatus)
}

/// `ScreenListener` handed to `openBotScreen`. Rust calls it from background tasks, so it only
/// enqueues; the model drains `events` on the main actor, in order. Frames ride their own bounded
/// stream: a slow consumer keeps only the newest region, while states and statuses (rare, and
/// never to be lost) stay unbounded.
final class ScreenBridge: ScreenListener, @unchecked Sendable {
    let events: AsyncStream<ScreenBridgeEvent>
    /// Dirty-region frames, newest only (`bufferingNewest`): a slow main thread drops the frames
    /// it has not painted yet instead of queueing each one's pixels without limit. A dropped
    /// region is never resent by the core, so a drop is recovered from the handle's full snapshot.
    let frames: AsyncStream<ScreenUpdate>
    private let eventContinuation: AsyncStream<ScreenBridgeEvent>.Continuation
    private let frameContinuation: AsyncStream<ScreenUpdate>.Continuation
    private let lock = NSLock()
    private var screenHandle: BotScreen?

    init() {
        (events, eventContinuation) = AsyncStream.makeStream(of: ScreenBridgeEvent.self)
        (frames, frameContinuation) = AsyncStream.makeStream(of: ScreenUpdate.self, bufferingPolicy: .bufferingNewest(1))
    }

    /// The stream handle, once `openBotScreen` returned it; cleared on detach.
    func setHandle(_ handle: BotScreen?) {
        lock.withLock { screenHandle = handle }
    }

    func finish() {
        eventContinuation.finish()
        frameContinuation.finish()
    }

    func onScreenState(state: ScreenState) {
        eventContinuation.yield(.state(state))
    }

    func onScreenStatus(status: DisplayStatus) {
        eventContinuation.yield(.status(status))
    }

    func onScreenFrame(update: ScreenUpdate) {
        if case .dropped = frameContinuation.yield(update) {
            // The core clears a dirty region once sent: a dropped update would leave a stale
            // tile, so send its full snapshot instead (a full frame supersedes any region).
            let handle = lock.withLock { screenHandle }
            if let snapshot = handle?.snapshot() { _ = frameContinuation.yield(snapshot) }
        }
    }
}

/// Bookkeeping the views never read.
@MainActor
final class ScreenTasks {
    var handles: [BotScreenKey: BotScreen] = [:]
    var bridges: [BotScreenKey: ScreenBridge] = [:]
    var drains: [BotScreenKey: Task<Void, Never>] = [:]
    var frameDrains: [BotScreenKey: Task<Void, Never>] = [:]
    var canvases: [BotScreenKey: ScreenCanvas] = [:]
    /// Invalidated by every authoritative status (an event, a start, an observe): a read answered
    /// after one of those is about the past (desktop `beginScreenStatusRequest`).
    var statusGeneration: [BotScreenKey: UUID] = [:]
    var viewers: [BotScreenKey: Int] = [:]
    /// Bounded fallback recovery when a requested-but-unshown Bot Screen cover is dismissed:
    /// waits for a late UIKit `screenCoverDidDismiss` instead of promoting immediately, and
    /// recovers if SwiftUI coalesced the cover without presenting it.
    var unmountedCoverDismissTasks: [String: Task<Void, Never>] = [:]
    var unmountedCoverDismissGeneration: [String: UInt64] = [:]
    var unmountedCoverDismissFallbackDelay: Duration = .milliseconds(350)
}

/// Which gateway the editor works on.
enum GatewayEditorTarget: Identifiable, Hashable, Sendable {
    case new
    /// Opened from an external `hermes-p2p://pair` deep link. Holds only an opaque random UUID
    /// token pointing into `HermesAppModel`'s in-memory one-shot box (never the invite secret).
    case newFromLink(UUID)
    case edit(gatewayId: String)

    var id: String {
        switch self {
        case .new: "new"
        case .newFromLink(let token): "new-link-\(token.uuidString)"
        case .edit(let id): id
        }
    }

    var gatewayId: String? {
        if case .edit(let id) = self { return id }
        return nil
    }

    var linkToken: UUID? {
        if case .newFromLink(let token) = self { return token }
        return nil
    }
}

/// Token-identified Bot Screen cover presentation so a stale callback from an earlier cover can
/// never cancel or disrupt a newly queued presentation of the same bot.
struct PresentedScreenCover: Identifiable, Equatable, Sendable {
    let id: UUID
    let key: BotScreenKey

    init(id: UUID = UUID(), key: BotScreenKey) {
        self.id = id
        self.key = key
    }
}

/// Every modal sheet presented through the app's single `.sheet(item:onDismiss:)` per presentation
/// level (`RootView` when no Bot Screen cover is visible, or `GroupBotScreenView`'s content when
/// the cover is visible). Sheet-internal modals (`.fileImporter`, `DocumentExporter`) stay
/// attached inside their sheet.
enum AppModal: Identifiable, Equatable {
    case sshHostKey(gatewayId: String, changed: Bool)
    case sshPassphrase(gatewayId: String)
    case secureInput(SecureInputRequest)
    case openFile(OpenFile)
    case gatewayEditor(GatewayEditorTarget)
    case projectEditor(ProjectEditorRequest)
    case moveProject(SessionTarget)
    case projectFolders(ProjectFoldersRequest)
    case repoReview(RepoReviewRequest)

    /// Stable SwiftUI sheet identity. SSH prompts for the same gateway share one sheet identity
    /// so trusting a host key and unlocking its passphrase transition smoothly inside one sheet.
    var id: String {
        switch self {
        case .sshHostKey(let gatewayId, _), .sshPassphrase(let gatewayId):
            "ssh-\(gatewayId)"
        case .secureInput(let request):
            request.id
        case .openFile(let file):
            "file-\(file.id.uuidString)"
        case .gatewayEditor(let target):
            "gateway-editor-\(target.id)"
        case .moveProject(let target):
            "move-project-\(target.ref.gatewayId)-\(target.ref.sessionId)"
        case .projectEditor(let request):
            "project-editor-\(request.id)"
        case .projectFolders(let request):
            "project-folders-\(request.id)"
        case .repoReview(let request):
            "repo-review-\(request.id)"
        }
    }

    /// Priority for queue ordering (lower value wins; ties broken FIFO by arrival sequence):
    /// SSH host key (changed > unknown) > SSH passphrase > secure input > project > editors/viewers.
    var priority: Int {
        switch self {
        case .sshHostKey(_, changed: true): 0
        case .sshHostKey(_, changed: false): 1
        case .sshPassphrase: 2
        case .secureInput: 3
        case .projectEditor, .projectFolders, .moveProject, .repoReview: 4
        case .gatewayEditor, .openFile: 5
        }
    }

    var isPrompt: Bool {
        switch self {
        case .sshHostKey, .sshPassphrase, .secureInput: true
        case .gatewayEditor, .openFile, .projectEditor, .projectFolders, .moveProject, .repoReview: false
        }
    }

    /// Global modals are assigned to the most recently activated window at enqueue time (or
    /// `pendingRegistrationModals` before the first window registers) and transfer on window close.
    var isGlobal: Bool {
        switch self {
        case .sshHostKey, .sshPassphrase:
            true
        case .secureInput, .openFile, .gatewayEditor, .projectEditor, .projectFolders, .moveProject, .repoReview:
            false
        }
    }

    /// Gateway associated with this modal, used to purge active and queued modals on removal.
    var gatewayId: String? {
        switch self {
        case .sshHostKey(let id, _), .sshPassphrase(let id): id
        case .secureInput(let request): request.ref.gatewayId
        case .openFile(let file): file.ref.gatewayId
        case .gatewayEditor(let target): target.gatewayId
        case .moveProject(let target): target.ref.gatewayId
        case .projectEditor(let request): request.scope.gatewayId
        case .projectFolders(let request): request.scope.gatewayId
        case .repoReview(let request): request.scope.gatewayId
        }
    }

    static func == (lhs: AppModal, rhs: AppModal) -> Bool {
        switch (lhs, rhs) {
        case let (.sshHostKey(lg, lc), .sshHostKey(rg, rc)):
            lg == rg && lc == rc
        case let (.sshPassphrase(lg), .sshPassphrase(rg)):
            lg == rg
        case let (.secureInput(l), .secureInput(r)):
            l == r
        case let (.openFile(l), .openFile(r)):
            l.id == r.id && l.path == r.path && l.isEditing == r.isEditing && l.saving == r.saving
        case let (.gatewayEditor(l), .gatewayEditor(r)):
            l == r
        case let (.moveProject(l), .moveProject(r)):
            l == r
        case let (.projectEditor(l), .projectEditor(r)):
            l == r
        case let (.projectFolders(l), .projectFolders(r)):
            l == r
        case let (.repoReview(l), .repoReview(r)):
            l == r
        default:
            false
        }
    }
}

/// One request in a window's priority modal queue: either a `.sheet(item:)` modal or a Bot Screen
/// `.fullScreenCover(item:)` request (lowest priority, waiting behind prompts and editors without
/// ever being discarded when an editor wins priority).
enum WindowModalRequest: Equatable {
    case modal(AppModal)
    case screenCover(BotScreenKey)

    var id: String {
        switch self {
        case .modal(let modal): modal.id
        case .screenCover: "screen-cover"
        }
    }

    /// Lower value wins; ties broken FIFO by `sequence`:
    /// SSH host key (0/1) > SSH passphrase (2) > secure input (3) > project (4) > editors (5) > cover (6).
    var priority: Int {
        switch self {
        case .modal(let modal): modal.priority
        case .screenCover: 6
        }
    }

    var gatewayId: String? {
        switch self {
        case .modal(let modal): modal.gatewayId
        case .screenCover(let key): key.gatewayId
        }
    }
}

/// One queued entry in a window's modal queue (or `pendingRegistrationModals`).
struct QueuedWindowModal: Equatable {
    var request: WindowModalRequest
    let sequence: UInt64
}

/// Complete per-window modal and Bot Screen cover presentation state.
struct WindowModalState: Equatable {
    /// Currently presented `.sheet(item:)` modal in this window.
    var active: AppModal?
    /// Original arrival sequence of `active`, preserved if returned to a queue on cover dismissal
    /// or window-close transfer.
    var activeSequence: UInt64 = 0
    /// True once the presented sheet content's `.onAppear` fires for `active` (`modalDidAppear`),
    /// keyed by modal id and window. Distinguishes a sheet SwiftUI actually mounted (which will
    /// deliver `onDismiss` when cleared) from a transient `active -> nil` before mount (which
    /// SwiftUI coalesces without firing `onDismiss`).
    ///
    /// Note (accepted trade-off): `.onAppear` (`viewWillAppear`) is the earliest legal SwiftUI
    /// callback without mutating `@Observable` state inside `body`. A sub-frame gap can exist
    /// between SwiftUI committing a sheet and `.onAppear` firing; raising `dismissing` earlier
    /// would reintroduce permanent deadlocks on coalesced same-turn clears, and any late
    /// `modalDidDismiss` arriving while a subsequent `active` modal is valid is safely ignored.
    var mounted: Bool = false
    /// In-flight sheet dismissal fence: set to `true` when a mounted `active` sheet transitions
    /// from non-nil to `nil` (or on user dismissal), and cleared to `false` in `.sheet(item:onDismiss:)`
    /// (`modalDidDismiss(window:)`). Prevents mid-dismissal `A -> nil -> B` mutation and
    /// `.sheet` vs `.fullScreenCover` collision without deadlocking unmounted transient sheets.
    var dismissing: Bool = false
    /// Priority-ordered FIFO queue for this window (sheets and Bot Screen cover requests).
    var queue: [QueuedWindowModal] = []
    /// Token-identified Bot Screen cover bound to `.fullScreenCover(item:onDismiss:)` in this window.
    var presentedScreenCover: PresentedScreenCover?
    /// True once `GroupBotScreenView.onAppear` fires for `presentedScreenCover`, cleared in
    /// `screenCoverDidDismiss(window:)`.
    var screenCoverVisible: Bool = false
    /// Token of the currently visible cover so stale `onAppear` callbacks are ignored.
    var visibleScreenCoverToken: UUID?
    /// True while cover dismissal is waiting for an active or dismissing child sheet on the cover
    /// to finish dismissing FIRST before setting `presentedScreenCover = nil`.
    var pendingCoverDismissal: Bool = false
    /// True after dismissing a requested-but-unshown cover (`presentedScreenCover != nil && !screenCoverVisible`)
    /// until either a late UIKit `screenCoverDidDismiss` arrives or the bounded fallback fires.
    var dismissingUnmountedCover: Bool = false
}

extension HermesAppModel {
    func screenKey(for bot: RosterBot) -> BotScreenKey {
        BotScreenKey(gatewayId: bot.gatewayId, profile: bot.name)
    }

    /// "<bot> · Screen".
    func screenTitle(_ key: BotScreenKey) -> String {
        "\(bot(key.botId).map(botDisplayName) ?? key.profile) · Screen"
    }

    func screenCanvas(_ key: BotScreenKey) -> ScreenCanvas {
        if let canvas = screenTasks.canvases[key] { return canvas }
        let canvas = ScreenCanvas()
        screenTasks.canvases[key] = canvas
        return canvas
    }

    // MARK: - Window lifecycle

    /// A Screen window came on screen: read the status (the stream follows it).
    func screenWindowOpened(_ key: BotScreenKey) {
        screenTasks.viewers[key, default: 0] += 1
        guard screens[key] == nil else { return }
        screens[key] = BotScreenState()
        Task { await refreshScreenStatus(key) }
    }

    /// The window closed: close the stream (1000) and forget the screen.
    func screenWindowClosed(_ key: BotScreenKey) {
        if let count = screenTasks.viewers[key], count > 1 {
            screenTasks.viewers[key] = count - 1
            return
        }
        screenTasks.viewers[key] = nil
        detachScreen(key)
        screens[key] = nil
        screenTasks.canvases[key] = nil
        screenTasks.statusGeneration[key] = nil
    }

    func closeAllScreens() {
        cancelAllUnmountedCoverDismissFallbacks()
        pendingRegistrationModals.removeAll { if case .screenCover = $0.request { return true }; return false }
        for win in Array(windowModals.keys) {
            guard var state = windowModals[win] else { continue }
            state.presentedScreenCover = nil
            state.screenCoverVisible = false
            state.visibleScreenCoverToken = nil
            state.pendingCoverDismissal = false
            state.dismissingUnmountedCover = false
            state.queue.removeAll { if case .screenCover = $0.request { return true }; return false }
            windowModals[win] = state
        }
        groups.presentedScreenCover = nil
        groups.screenCoverVisible = false
        groups.visibleScreenCoverToken = nil
        screenTasks.viewers.removeAll()
        for key in Array(screens.keys) { screenWindowClosed(key) }
    }

    // MARK: - Status

    /// `display.status` for the window's bot. A reply overtaken by an event or a start is dropped.
    func refreshScreenStatus(_ key: BotScreenKey) async {
        guard !isShutDown, screens[key] != nil else { return }
        let lifecycle = lifecycleGeneration
        guard isConnected(key.gatewayId) else {
            if screens[key]?.status == nil {
                screens[key]?.statusError = "\(gateway(key.gatewayId)?.name ?? key.gatewayId) is not connected."
            }
            return
        }
        let request = UUID()
        screenTasks.statusGeneration[key] = request
        do {
            let status = try await client.displayStatus(gatewayId: key.gatewayId, profile: key.profile)
            guard isLifecycleActive(lifecycle), screenTasks.statusGeneration[key] == request else { return }
            applyScreenStatus(key, status, authoritative: false)
        } catch {
            guard isLifecycleActive(lifecycle), screens[key] != nil, screenTasks.statusGeneration[key] == request else { return }
            if ScreenRules.isMethodMissing(error) {
                // Older Hermes: nothing to check, ever (`setScreenUnavailable`).
                screens[key]?.unavailable = true
                detachScreen(key)
            } else {
                screens[key]?.statusError = ScreenRules.message(error)
            }
        }
    }

    /// Take a status snapshot (`setScreenStatus`), keeping the newer lease, then attach or detach
    /// the stream to match it. `authoritative` (an event, a start, an observe) drops the reads still
    /// in flight.
    func applyScreenStatus(_ key: BotScreenKey, _ status: DisplayStatus, authoritative: Bool = true) {
        guard var state = screens[key] else { return }
        if authoritative { screenTasks.statusGeneration[key] = nil }
        state.status = status
        state.statusError = nil
        state.unavailable = false
        if ScreenRules.accepts(status.lease, over: state.lease) { state.lease = status.lease }
        screens[key] = state
        reconcileScreenStream(key)
    }

    /// Running: attach once (a stream that ended waits for Reconnect). Not running: detach.
    private func reconcileScreenStream(_ key: BotScreenKey) {
        guard let state = screens[key], let status = state.status else { return }
        let wanted = status.supported && status.installed && status.running
        if wanted, state.stream == .idle {
            attachScreen(key)
        } else if !wanted, state.stream != .idle {
            detachScreen(key)
        }
    }

    /// Start the bot's screen (`display.start`, which blocks until it is up). Refused while the
    /// status names a blocker; a refusal shows the gateway's words.
    func startScreen(_ key: BotScreenKey) async {
        guard let state = screens[key], !state.starting, state.phase == .off(blocker: nil) else { return }
        let canvas = screenCanvas(key)
        screens[key]?.starting = true
        screens[key]?.actionError = nil
        do {
            let status = try await client.displayStart(gatewayId: key.gatewayId, profile: key.profile)
            guard screenTasks.canvases[key] === canvas else { return }
            screens[key]?.starting = false
            applyScreenStatus(key, status)
        } catch {
            guard screenTasks.canvases[key] === canvas else { return }
            screens[key]?.starting = false
            screens[key]?.actionError = ScreenRules.message(error)
        }
    }

    // MARK: - The stream

    /// Open the stream (a fresh `display.observe` each time, in the core).
    func attachScreen(_ key: BotScreenKey) {
        detachScreen(key)
        guard !isShutDown, screens[key] != nil, isConnected(key.gatewayId) else { return }
        let lifecycle = lifecycleGeneration
        screens[key]?.stream = .connecting
        let bridge = ScreenBridge()
        screenTasks.bridges[key] = bridge
        screenTasks.drains[key] = Task { [weak self] in
            for await event in bridge.events {
                guard let self, self.isLifecycleActive(lifecycle) else { return }
                self.screenStreamEvent(key, event, from: bridge)
            }
        }
        screenTasks.frameDrains[key] = Task { [weak self] in
            for await frame in bridge.frames {
                guard let self, self.isLifecycleActive(lifecycle), self.screenTasks.bridges[key] === bridge else { return }
                self.screenCanvas(key).apply(frame)
            }
        }
        Task {
            do {
                let handle = try await client.openBotScreen(gatewayId: key.gatewayId, profile: key.profile, listener: bridge)
                guard isLifecycleActive(lifecycle), screenTasks.bridges[key] === bridge, screens[key] != nil else {
                    handle.closeStream()
                    return
                }
                bridge.setHandle(handle)
                screenTasks.handles[key] = handle
            } catch {
                guard isLifecycleActive(lifecycle), screenTasks.bridges[key] === bridge else { return }
                screens[key]?.stream = .ended(reason: error.hermesMessage, code: nil)
            }
        }
    }

    /// Close the stream (WebSocket 1000) and stop listening to it.
    func detachScreen(_ key: BotScreenKey) {
        screenTasks.handles.removeValue(forKey: key)?.closeStream()
        if let bridge = screenTasks.bridges.removeValue(forKey: key) {
            bridge.setHandle(nil)
            bridge.finish()
        }
        screenTasks.drains.removeValue(forKey: key)?.cancel()
        screenTasks.frameDrains.removeValue(forKey: key)?.cancel()
        if screens[key] != nil, screens[key]?.stream != .idle { screens[key]?.stream = .idle }
    }

    /// The Reconnect button: start over with a fresh ticket.
    func reconnectScreen(_ key: BotScreenKey) {
        guard screens[key] != nil else { return }
        screens[key]?.actionError = nil
        if let handle = screenTasks.handles[key] {
            screens[key]?.stream = .connecting
            handle.reconnect()
        } else {
            attachScreen(key)
        }
    }

    private func screenStreamEvent(_ key: BotScreenKey, _ event: ScreenBridgeEvent, from bridge: ScreenBridge) {
        guard !isShutDown, screens[key] != nil, screenTasks.bridges[key] === bridge else { return }
        switch event {
        case .state(.connecting):
            screens[key]?.stream = .connecting
        case .state(.live(let width, let height)):
            screens[key]?.stream = .live(width: Int(width), height: Int(height))
        case .state(.ended(let reason, let code)):
            screens[key]?.stream = .ended(reason: reason, code: code)
            // Every end re-reads the status: a 4001 means the screen stopped (desktop `refresh()`).
            Task { await refreshScreenStatus(key) }
        case .status(let status):
            applyScreenStatus(key, status)
        }
    }

    // MARK: - Per-Window Modal Queue & Presentation

    /// The currently key / foreground (most recently activated) registered window, if any.
    var activeModalWindowId: String? {
        windowActivationOrder.last
    }

    /// Record that `window` became active / foreground (e.g. `scenePhase == .active`).
    /// Never moves already-assigned requests between windows; if `pendingRegistrationModals`
    /// holds launch requests, validates and moves them into `window` in order and reconciles.
    func windowActivated(_ window: String) {
        guard !isShutDown else { return }
        recordWindowActivation(window)
        drainPendingRegistration(into: window)
        syncModalQueue()
    }

    func markWindowClosed(_ window: String) {
        if closedModalWindows.insert(window).inserted {
            closedModalWindowOrder.append(window)
            while closedModalWindowOrder.count > Self.maxClosedModalWindows {
                let oldest = closedModalWindowOrder.removeFirst()
                closedModalWindows.remove(oldest)
            }
        } else {
            closedModalWindowOrder.removeAll { $0 == window }
            closedModalWindowOrder.append(window)
        }
    }

    func clearWindowClosed(_ window: String) {
        if closedModalWindows.remove(window) != nil {
            closedModalWindowOrder.removeAll { $0 == window }
        }
    }

    func recordWindowActivation(_ window: String) {
        clearWindowClosed(window)
        windowActivationOrder.removeAll { $0 == window }
        windowActivationOrder.append(window)
        if windowModals[window] == nil {
            windowModals[window] = WindowModalState()
        }
    }

    func drainPendingRegistration(into window: String) {
        guard !pendingRegistrationModals.isEmpty else { return }
        let pending = pendingRegistrationModals
        pendingRegistrationModals.removeAll()
        for entry in pending {
            guard let valid = resolvedValidRequest(entry.request, inWindow: window) else { continue }
            if case .modal(.gatewayEditor(let target)) = valid, let token = target.linkToken {
                assignPendingP2pLink(token, toWindow: window)
            }
            enqueueInWindow(valid, window: window, sequence: entry.sequence, promoteIfIdle: false)
        }
    }

    func transferClosingWindowModals(_ closedState: WindowModalState) {
        var closingItems: [QueuedWindowModal] = []
        if let active = closedState.active {
            closingItems.append(QueuedWindowModal(request: .modal(active), sequence: closedState.activeSequence))
        }
        closingItems.append(contentsOf: closedState.queue)
        guard !closingItems.isEmpty else { return }

        let survivingTarget = activeModalWindowId

        for entry in closingItems {
            switch entry.request {
            case .modal(let modal):
                switch modal {
                case .gatewayEditor(let target):
                    // Window-scoped to the closed window: discard on close (including any unconsumed link token).
                    if let token = target.linkToken {
                        discardPendingP2pLink(token)
                    }
                    continue
                case .projectEditor, .projectFolders, .moveProject, .repoReview:
                    // Window-scoped to the closed window: discard on close.
                    continue
                case .sshHostKey, .sshPassphrase:
                    guard let valid = resolvedValidPendingRegistrationRequest(entry.request) else { continue }
                    if let dest = survivingTarget {
                        enqueueInWindow(valid, window: dest, sequence: entry.sequence, promoteIfIdle: false)
                    } else if let idx = pendingRegistrationModals.firstIndex(where: { $0.request.id == valid.id }) {
                        pendingRegistrationModals[idx].request = valid
                    } else {
                        pendingRegistrationModals.append(QueuedWindowModal(request: valid, sequence: entry.sequence))
                    }
                case .secureInput(let req):
                    guard let state = sessions[req.ref],
                          !state.interrupted,
                          let live = state.shownSecureInputs.first(where: { $0.requestId == req.requestId })
                    else { continue }
                    if let dest = destinationWindowForSecureInput(live.ref) {
                        enqueueInWindow(.modal(.secureInput(live)), window: dest, sequence: entry.sequence, promoteIfIdle: false)
                    }
                case .openFile(let file):
                    guard let open = rail.openFile, open.id == file.id else { continue }
                    if let dest = hostWindowForOpenFile(open) {
                        enqueueInWindow(.modal(.openFile(open)), window: dest, sequence: entry.sequence, promoteIfIdle: false)
                    }
                }
            case .screenCover:
                // Window-scoped to the closed window: discard on close.
                continue
            }
        }
    }

    private func resolvedWindow(_ window: String?) -> String {
        if let window { return window }
        return activeModalWindowId ?? ""
    }

    private func resolvedCoverWindow(_ window: String?, matchingToken token: UUID? = nil) -> String {
        if let window, !window.isEmpty { return window }
        if let token,
           let owner = windowModals.first(where: { $0.value.presentedScreenCover?.id == token })?.key {
            return owner
        }
        if let active = activeModalWindowId,
           let state = windowModals[active],
           state.presentedScreenCover != nil || state.screenCoverVisible || state.dismissingUnmountedCover {
            return active
        }
        if let owner = windowActivationOrder.reversed().first(where: {
            let s = windowModals[$0]
            return s?.presentedScreenCover != nil || s?.screenCoverVisible == true || s?.dismissingUnmountedCover == true
        }) {
            return owner
        }
        if let owner = windowModals.keys.sorted().first(where: {
            let s = windowModals[$0]
            return s?.presentedScreenCover != nil || s?.screenCoverVisible == true || s?.dismissingUnmountedCover == true
        }) {
            return owner
        }
        return activeModalWindowId ?? ""
    }

    func windowContainingModal(_ predicate: (AppModal) -> Bool) -> String? {
        for win in windowActivationOrder.reversed() {
            if let active = windowModals[win]?.active, predicate(active) { return win }
            if windowModals[win]?.queue.contains(where: {
                if case .modal(let m) = $0.request { return predicate(m) }
                return false
            }) == true {
                return win
            }
        }
        for win in windowModals.keys.sorted() where !windowActivationOrder.contains(win) {
            if let active = windowModals[win]?.active, predicate(active) { return win }
            if windowModals[win]?.queue.contains(where: {
                if case .modal(let m) = $0.request { return predicate(m) }
                return false
            }) == true {
                return win
            }
        }
        return nil
    }

    func isScreenCoverRequested(inWindow window: String) -> Bool {
        windowModals[window]?.presentedScreenCover != nil
    }

    func isScreenCoverVisible(inWindow window: String) -> Bool {
        windowModals[window]?.screenCoverVisible == true
    }

    func isDismissingUnmountedCover(inWindow window: String? = nil) -> Bool {
        windowModals[resolvedWindow(window)]?.dismissingUnmountedCover == true
    }

    func cancelUnmountedCoverDismissFallback(window: String) {
        screenTasks.unmountedCoverDismissGeneration[window, default: 0] &+= 1
        screenTasks.unmountedCoverDismissTasks.removeValue(forKey: window)?.cancel()
    }

    private func cancelAllUnmountedCoverDismissFallbacks() {
        for win in Array(screenTasks.unmountedCoverDismissTasks.keys) {
            cancelUnmountedCoverDismissFallback(window: win)
        }
    }

    private func scheduleUnmountedCoverDismissFallback(window: String) {
        guard !isShutDown else { return }
        let lifecycle = lifecycleGeneration
        screenTasks.unmountedCoverDismissGeneration[window, default: 0] &+= 1
        let gen = screenTasks.unmountedCoverDismissGeneration[window]!
        screenTasks.unmountedCoverDismissTasks[window]?.cancel()
        let delay = screenTasks.unmountedCoverDismissFallbackDelay
        screenTasks.unmountedCoverDismissTasks[window] = Task { [weak self] in
            try? await Task.sleep(for: delay)
            guard !Task.isCancelled, let self, self.isLifecycleActive(lifecycle),
                  self.screenTasks.unmountedCoverDismissGeneration[window] == gen else { return }
            self.finishUnmountedCoverDismissal(window: window)
        }
    }

    private func finishUnmountedCoverDismissal(window: String) {
        screenTasks.unmountedCoverDismissTasks[window] = nil
        guard !isShutDown, var state = windowModals[window], state.dismissingUnmountedCover else { return }
        state.dismissingUnmountedCover = false
        windowModals[window] = state
        syncModalQueue()
    }

    private func isScreenCoverActive(inWindow window: String) -> Bool {
        isScreenCoverRequested(inWindow: window) || isScreenCoverVisible(inWindow: window)
    }

    /// Pending queue entries for `window` (in arrival order; popped by priority then FIFO).
    func queuedModals(inWindow window: String? = nil) -> [QueuedWindowModal] {
        windowModals[resolvedWindow(window)]?.queue ?? []
    }

    /// Whether `window` currently has a sheet dismissal in flight waiting for `modalDidDismiss`.
    func isDismissingModal(inWindow window: String? = nil) -> Bool {
        windowModals[resolvedWindow(window)]?.dismissing == true
    }

    /// Whether `window`'s currently active `.sheet(item:)` modal has reported `.onAppear`.
    func isActiveModalMounted(inWindow window: String? = nil) -> Bool {
        windowModals[resolvedWindow(window)]?.mounted == true
    }

    /// Called by the presented sheet content's `.onAppear` in `AppModalSheetPresenter`: marks the
    /// active modal in `window` as mounted, keyed by `modal.id` and `window`.
    /// A late `onAppear` for a modal that is no longer `active` in `window` is ignored.
    func modalDidAppear(_ modal: AppModal, window: String? = nil) {
        guard !isShutDown else { return }
        let win = resolvedWindow(window)
        guard var state = windowModals[win], state.active?.id == modal.id else { return }
        state.mounted = true
        windowModals[win] = state
    }

    // MARK: - Per-Window Sheet Helpers (Project Editor / Folders / Repo Review)

    func projectEditor(inWindow window: String? = nil) -> ProjectEditorRequest? {
        perWindowModal(inWindow: window) { if case .projectEditor(let req) = $0 { return req }; return nil }
    }

    func projectFolders(inWindow window: String? = nil) -> ProjectFoldersRequest? {
        perWindowModal(inWindow: window) { if case .projectFolders(let req) = $0 { return req }; return nil }
    }

    func repoReview(inWindow window: String? = nil) -> RepoReviewRequest? {
        perWindowModal(inWindow: window) { if case .repoReview(let req) = $0 { return req }; return nil }
    }

    func anyProjectEditor() -> ProjectEditorRequest? {
        anyPerWindowModal { if case .projectEditor(let req) = $0 { return req }; return nil }
    }

    func anyProjectFolders() -> ProjectFoldersRequest? {
        anyPerWindowModal { if case .projectFolders(let req) = $0 { return req }; return nil }
    }

    func anyRepoReview() -> RepoReviewRequest? {
        anyPerWindowModal { if case .repoReview(let req) = $0 { return req }; return nil }
    }

    func dismissProjectEditor(_ request: ProjectEditorRequest? = nil, inWindow window: String? = nil) {
        dismissPerWindowModal(inWindow: window) { modal in
            guard case .projectEditor(let candidate) = modal else { return false }
            return request == nil || candidate.id == request?.id
        }
    }

    func dismissProjectFolders(_ request: ProjectFoldersRequest? = nil, inWindow window: String? = nil) {
        dismissPerWindowModal(inWindow: window) { modal in
            guard case .projectFolders(let candidate) = modal else { return false }
            return request == nil || candidate.id == request?.id
        }
    }

    func dismissRepoReview(_ request: RepoReviewRequest? = nil, inWindow window: String? = nil) {
        dismissPerWindowModal(inWindow: window) { modal in
            guard case .repoReview(let candidate) = modal else { return false }
            return request == nil || candidate.id == request?.id
        }
    }

    func enqueuePerWindowModal(_ modal: AppModal, inWindow window: String?, promoteIfIdle: Bool = true) {
        guard !isShutDown else { return }
        if let gatewayId = modal.gatewayId, gateway(gatewayId) == nil { return }
        if let explicit = window, !explicit.isEmpty {
            guard !closedModalWindows.contains(explicit) else { return }
            enqueueInWindow(.modal(modal), window: explicit, promoteIfIdle: promoteIfIdle)
        } else if let active = activeModalWindowId {
            enqueueInWindow(.modal(modal), window: active, promoteIfIdle: promoteIfIdle)
        } else {
            enqueuePendingRegistration(.modal(modal))
        }
    }

    func advanceModalQueueIfIdle(inWindow window: String) {
        presentNextIfReady(window: window)
    }

    private func perWindowModal<T>(inWindow window: String?, extract: (AppModal) -> T?) -> T? {
        let win = resolvedWindow(window)
        if let state = windowModals[win] {
            if let active = state.active, let found = extract(active) { return found }
            for entry in state.queue {
                if case .modal(let modal) = entry.request, let found = extract(modal) { return found }
            }
        }
        return nil
    }

    private func anyPerWindowModal<T>(extract: (AppModal) -> T?) -> T? {
        for win in windowActivationOrder.reversed() {
            if let found = perWindowModal(inWindow: win, extract: extract) { return found }
        }
        for win in windowModals.keys.sorted() where !windowActivationOrder.contains(win) {
            if let found = perWindowModal(inWindow: win, extract: extract) { return found }
        }
        for entry in pendingRegistrationModals {
            if case .modal(let modal) = entry.request, let found = extract(modal) { return found }
        }
        return nil
    }

    private func dismissPerWindowModal(inWindow window: String?, matching predicate: (AppModal) -> Bool) {
        let targetWin: String? = {
            if let window, !window.isEmpty { return window }
            if let active = activeModalWindowId,
               let state = windowModals[active],
               (state.active.map(predicate) == true || state.queue.contains(where: {
                   if case .modal(let m) = $0.request { return predicate(m) }
                   return false
               })) {
                return active
            }
            return windowContainingModal(predicate)
        }()

        if let win = targetWin {
            // Prune matching queued entries BEFORE dismissing `active`, so clearing an unmounted
            // active modal cannot immediately promote a second matching queued modal.
            if var state = windowModals[win] {
                let before = state.queue.count
                state.queue.removeAll { entry in
                    if case .modal(let m) = entry.request { return predicate(m) }
                    return false
                }
                if state.queue.count != before {
                    windowModals[win] = state
                }
            }
            if let active = windowModals[win]?.active, predicate(active) {
                dismissActiveModal(window: win)
            }
            return
        }

        pendingRegistrationModals.removeAll { entry in
            if case .modal(let m) = entry.request { return predicate(m) }
            return false
        }
    }

    /// The single active modal for `window` in the model (independent of presentation level).
    /// Refreshes live `OpenFile` content in place so `FileViewerSheet` observes `.loading -> .loaded`.
    func activeModal(window: String? = nil) -> AppModal? {
        let win = resolvedWindow(window)
        guard let active = windowModals[win]?.active else { return nil }
        if case .openFile(let stored) = active, let live = rail.openFile, live.id == stored.id {
            return .openFile(live)
        }
        return active
    }

    /// The modal bound to a presentation level's single `.sheet(item:onDismiss:)`:
    /// - `onCover: true` (`GroupBotScreenView`): active only while the Bot Screen cover is
    ///   visibly mounted in `window` (`screenCoverVisible` set in `onAppear`, cleared in `onDismiss`).
    /// - `onCover: false` (`RootView`): active only while no Bot Screen cover is requested or
    ///   visible in `window`.
    /// At most one of the two attachment points returns non-nil for a given `window` at any time.
    func activeModal(window: String? = nil, onCover: Bool) -> AppModal? {
        let win = resolvedWindow(window)
        if onCover {
            guard isScreenCoverVisible(inWindow: win) else { return nil }
        } else {
            guard !isScreenCoverRequested(inWindow: win),
                  !isScreenCoverVisible(inWindow: win),
                  !isDismissingUnmountedCover(inWindow: win) else {
                return nil
            }
        }
        return activeModal(window: win)
    }

    /// Whether `target` is currently the active gateway editor sheet presented in `window` on the
    /// specified presentation level (`onCover`). Returns `false` as soon as the model dismisses,
    /// purges, closes, or shuts down the modal.
    func isGatewayEditorPresented(
        _ target: GatewayEditorTarget,
        inWindow window: String,
        onCover: Bool
    ) -> Bool {
        activeModal(window: window, onCover: onCover) == .gatewayEditor(target)
    }

    /// Register a synchronous, idempotent teardown callback for a live modal sheet (`modalId` in
    /// `window`) so cleanup runs even if the sheet is dismissed programmatically while transiently
    /// covered by a full-screen child (such as `QrScannerSheet` or `PhotosPicker` in landscape).
    func registerModalTeardown(
        window: String,
        modalId: String,
        token: UUID,
        cleanup: @escaping @MainActor () -> Void
    ) {
        let win = resolvedWindow(window)
        guard !win.isEmpty || windowModals[""] != nil else { return }
        modalTeardowns[win, default: [:]][modalId] = (token: token, cleanup: cleanup)
    }

    /// Unregister a previously registered modal teardown callback if `token` still matches.
    func unregisterModalTeardown(window: String, modalId: String, token: UUID) {
        let win = resolvedWindow(window)
        guard modalTeardowns[win]?[modalId]?.token == token else { return }
        modalTeardowns[win]?.removeValue(forKey: modalId)
        if modalTeardowns[win]?.isEmpty == true {
            modalTeardowns.removeValue(forKey: win)
        }
    }

    /// Run and remove the registered teardown callback for `(window, modalId)`, if any.
    func runModalTeardown(window: String, modalId: String) {
        let win = resolvedWindow(window)
        guard let entry = modalTeardowns[win]?.removeValue(forKey: modalId) else { return }
        if modalTeardowns[win]?.isEmpty == true {
            modalTeardowns.removeValue(forKey: win)
        }
        entry.cleanup()
    }

    /// Run and remove all registered teardown callbacks for `window` (e.g. `windowClosed`).
    func runAllModalTeardowns(forWindow window: String) {
        guard let entries = modalTeardowns.removeValue(forKey: window) else { return }
        for entry in entries.values {
            entry.cleanup()
        }
    }

    /// Run and remove all registered teardown callbacks across all windows (e.g. `shutdown`).
    func runAllModalTeardowns() {
        let all = modalTeardowns
        modalTeardowns.removeAll()
        for entries in all.values {
            for entry in entries.values {
                entry.cleanup()
            }
        }
    }

    /// Prune expired/orphaned unconsumed `.gatewayEditor(.newFromLink(token))` modals from
    /// `pendingRegistrationModals` and every window's `queue` / `active` slot (Agy 3).
    /// Must ONLY be called from non-re-entrant top-level points with no uncommitted
    /// `WindowModalState` copy on the stack (`syncModalQueue` before copying state, or
    /// `handleIncomingPairingURL`). Returns any windows whose unmounted active modal was cleared
    /// when `promoteUnmounted == false`.
    @discardableResult
    func pruneExpiredPendingP2pLinkModals(
        at instant: ContinuousClock.Instant? = nil,
        promoteUnmounted: Bool = true
    ) -> [String] {
        let current = instant ?? pendingLinkClock.now
        pendingRegistrationModals.removeAll { entry in
            if case .modal(.gatewayEditor(let target)) = entry.request,
               let token = target.linkToken,
               !hasValidPendingP2pLink(token, at: current) {
                return true
            }
            return false
        }

        var windowsToAdvance: [String] = []
        for win in Array(windowModals.keys) {
            guard var state = windowModals[win] else { continue }
            var changed = false
            var expiredActiveId: String?

            let beforeQueue = state.queue.count
            state.queue.removeAll { entry in
                if case .modal(.gatewayEditor(let target)) = entry.request,
                   let token = target.linkToken,
                   !hasValidPendingP2pLink(token, at: current) {
                    return true
                }
                return false
            }
            if state.queue.count != beforeQueue {
                changed = true
            }

            if case .gatewayEditor(let target) = state.active,
               let token = target.linkToken,
               !isPendingP2pLinkTokenAlive(token, at: current) {
                expiredActiveId = state.active?.id
                let wasMounted = state.mounted
                state.active = nil
                state.mounted = false
                if wasMounted {
                    state.dismissing = true
                } else {
                    windowsToAdvance.append(win)
                }
                changed = true
            }

            if changed {
                windowModals[win] = state
            }
            if let expiredActiveId {
                runModalTeardown(window: win, modalId: expiredActiveId)
            }
        }

        if promoteUnmounted {
            for win in windowsToAdvance {
                presentNextIfReady(window: win)
            }
            return []
        }
        return windowsToAdvance
    }

    /// Enqueue the gateway editor sheet in `window` (window-scoped: deduplicated only within
    /// `window`, never across windows; presented immediately when idle or queued behind prompts).
    func presentGatewayEditor(_ target: GatewayEditorTarget, inWindow window: String? = nil) {
        enqueuePerWindowModal(.gatewayEditor(target), inWindow: window)
    }

    /// Called by `.sheet(item:)`'s binding `set(nil)` on swipe-down or `@Environment(\.dismiss)`.
    /// Non-dismissible prompts (SSH and secure input) ignore swipe dismissal; their buttons answer
    /// or cancel them through the model. Because SwiftUI only delivers `set(nil)` for a mounted
    /// sheet, user dismissal always raises the dismissal fence until `modalDidDismiss`.
    func dismissActiveModalByUser(window: String? = nil, onCover: Bool) {
        let win = resolvedWindow(window)
        guard let active = activeModal(window: win, onCover: onCover) else { return }
        // A sudo / secret sheet swiped down is put away, not answered: its card stays in the
        // thread and the pending bar brings it back (README "Sudo password and secrets").
        if case .secureInput(let request) = active {
            hideSecureInput(request)
            return
        }
        guard !active.isPrompt else { return }
        dismissActiveModal(window: win, assumeMounted: true)
    }

    /// Clear the active modal in `window` and its backing model property (idempotent).
    /// If the sheet actually mounted (`mounted == true`), raises `window`'s `dismissing` fence and
    /// waits for `modalDidDismiss(window:)`. If it never mounted, clears without a fence and
    /// immediately presents the next valid queued request.
    func dismissActiveModal(window: String? = nil) {
        dismissActiveModal(window: window, assumeMounted: false)
    }

    private func dismissActiveModal(window: String?, assumeMounted: Bool) {
        let win = resolvedWindow(window)
        guard var state = windowModals[win], let active = state.active else { return }
        let wasMounted = assumeMounted || state.mounted
        // Raise the dismissal fence (when mounted) BEFORE mutating backing properties (whose
        // `didSet` calls `syncModalQueue()`), so no replacement sheet binds before `onDismiss`.
        state.active = nil
        state.mounted = false
        if wasMounted {
            state.dismissing = true
        }
        windowModals[win] = state

        switch active {
        case .sshHostKey(let gatewayId, _), .sshPassphrase(let gatewayId):
            cancelSshPrompt(gatewayId: gatewayId)
        case .secureInput:
            break
        case .openFile(let file):
            if rail.openFile?.id == file.id { rail.openFile = nil }
        case .gatewayEditor(let target):
            if let token = target.linkToken {
                discardPendingP2pLink(token)
            }
        case .projectEditor, .projectFolders, .moveProject, .repoReview:
            break
        }

        runModalTeardown(window: win, modalId: active.id)

        if !wasMounted {
            presentNextIfReady(window: win)
        }
        syncPreviewActivity(reconcileNow: true)
    }

    /// Called by `.sheet(item:onDismiss:)` for `window`: clears that window's `dismissing` fence,
    /// finishes any deferred Bot Screen cover dismissal (when a child sheet dismissed first), and
    /// pops the highest-priority (FIFO within equal priority) valid queued request for `window`.
    /// If `active` already holds a valid modal (e.g. a trailing callback), leaves it intact.
    func modalDidDismiss(window: String? = nil) {
        guard !isShutDown else { return }
        let win = resolvedWindow(window)
        guard var state = windowModals[win] else { return }
        defer { syncPreviewActivity(reconcileNow: true) }

        state.dismissing = false

        if let current = state.active {
            if let updated = resolvedValidModal(current, inWindow: win, allowConsumedLinkToken: true) {
                if updated != current { state.active = updated }
                windowModals[win] = state
                return
            }
            if case .gatewayEditor(let target) = current, let token = target.linkToken {
                discardPendingP2pLink(token)
            }
            let wasMounted = state.mounted
            state.active = nil
            state.mounted = false
            if wasMounted {
                // `current` was already mounted in UIKit, so clearing it will trigger its own
                // `modalDidDismiss`. Hold the `dismissing` fence until that callback arrives.
                state.dismissing = true
                windowModals[win] = state
                runModalTeardown(window: win, modalId: current.id)
                return
            }
            windowModals[win] = state
            runModalTeardown(window: win, modalId: current.id)
        } else {
            windowModals[win] = state
            runAllModalTeardowns(forWindow: win)
        }

        guard var refreshed = windowModals[win] else { return }
        refreshed.queue = refreshed.queue.compactMap { entry in
            guard let updated = resolvedValidRequest(entry.request, inWindow: win) else { return nil }
            return QueuedWindowModal(request: updated, sequence: entry.sequence)
        }

        // Ordered cover teardown: the child sheet on top of Bot Screen just finished dismissing,
        // so now dismiss the cover itself in its own transaction (without binding a new child sheet).
        if refreshed.pendingCoverDismissal {
            refreshed.pendingCoverDismissal = false
            if refreshed.presentedScreenCover != nil {
                refreshed.presentedScreenCover = nil
                let unshown = !refreshed.screenCoverVisible
                if unshown {
                    refreshed.dismissingUnmountedCover = true
                }
                windowModals[win] = refreshed
                syncGroupsCoverMirror()
                if unshown {
                    scheduleUnmountedCoverDismissFallback(window: win)
                }
                return
            }
        }

        windowModals[win] = refreshed
        presentNextIfReady(window: win)
    }

    /// Remove every active and queued modal (and queued cover request) belonging to `gatewayId`
    /// across all windows (called by `removeGateway`). Clearing a mounted active sheet raises that
    /// window's `dismissing` fence so surviving queued modals advance in `modalDidDismiss(window:)`;
    /// clearing an unmounted active sheet advances immediately unless its host cover is also closing.
    func purgeModals(gatewayId: String) {
        pendingRegistrationModals.removeAll { $0.request.gatewayId == gatewayId }
        for win in Array(windowModals.keys) {
            guard var state = windowModals[win] else { continue }
            state.queue.removeAll { $0.request.gatewayId == gatewayId }
            var clearedUnmounted = false
            var purgedActiveId: String?
            if state.active?.gatewayId == gatewayId {
                purgedActiveId = state.active?.id
                let wasMounted = state.mounted
                state.active = nil
                state.mounted = false
                if wasMounted {
                    state.dismissing = true
                } else {
                    clearedUnmounted = true
                }
            }
            let coverClosingForGateway = state.presentedScreenCover?.key.gatewayId == gatewayId
            windowModals[win] = state
            if let purgedActiveId {
                runModalTeardown(window: win, modalId: purgedActiveId)
            }
            if clearedUnmounted, !coverClosingForGateway {
                presentNextIfReady(window: win)
            }
        }
    }

    /// Reconcile every window's queue (and `pendingRegistrationModals`) against current model state
    /// (`sshPrompts`, `sessions`, `rail.openFile`). Invalid active modals raise `dismissing = true`
    /// only when mounted (unmounted transient modals clear without a fence and promote immediately);
    /// already-assigned modals stay in their assigned window; idle windows promote immediately.
    func syncModalQueue() {
        guard !isShutDown else { return }

        // 0. Prune expired unconsumed deep links and their orphaned `.newFromLink` modals BEFORE
        //    copying any window's `WindowModalState`, so pruning never mutates `windowModals`
        //    re-entrantly. Step 4 promotes any unmounted cleared windows once after reconciliation.
        _ = sweepExpiredPendingP2pLinks(pruneModals: true, promoteUnmounted: false)

        // 1. Validate each window's active modal and prune invalid queued entries.
        for win in Array(windowModals.keys) {
            guard var state = windowModals[win] else { continue }
            var changed = false
            var clearedActiveId: String?
            if let active = state.active {
                if let updated = resolvedValidModal(active, inWindow: win, allowConsumedLinkToken: true) {
                    if updated != active {
                        state.active = updated
                        changed = true
                    }
                } else {
                    if case .gatewayEditor(let target) = active, let token = target.linkToken {
                        discardPendingP2pLink(token)
                    }
                    clearedActiveId = active.id
                    let wasMounted = state.mounted
                    state.active = nil
                    state.mounted = false
                    if wasMounted {
                        state.dismissing = true
                    }
                    changed = true
                }
            }
            let pruned = state.queue.compactMap { entry -> QueuedWindowModal? in
                guard let updated = resolvedValidRequest(entry.request, inWindow: win) else { return nil }
                return QueuedWindowModal(request: updated, sequence: entry.sequence)
            }
            if pruned != state.queue {
                state.queue = pruned
                changed = true
            }
            if changed {
                windowModals[win] = state
            }
            if let clearedActiveId {
                runModalTeardown(window: win, modalId: clearedActiveId)
            }
        }

        // 2. Prune invalid entries waiting for the first window to register.
        pendingRegistrationModals = pendingRegistrationModals.compactMap { entry in
            guard let updated = resolvedValidPendingRegistrationRequest(entry.request) else { return nil }
            return QueuedWindowModal(request: updated, sequence: entry.sequence)
        }

        // 3. Reconcile declarative model sources. Already-assigned requests stay in their window.

        // 3a. SSH prompts (hostKeyChanged > hostKeyUnknown > passphrase; deterministic gatewayId tie-break).
        let sortedSsh = sshPrompts.sorted { lhs, rhs in
            let lm = Self.sshModal(gatewayId: lhs.key, prompt: lhs.value)
            let rm = Self.sshModal(gatewayId: rhs.key, prompt: rhs.value)
            if lm.priority != rm.priority { return lm.priority < rm.priority }
            return lhs.key < rhs.key
        }
        for (gatewayId, prompt) in sortedSsh {
            reconcileUniqueModal(Self.sshModal(gatewayId: gatewayId, prompt: prompt), preferredWindow: activeModalWindowId)
        }

        // 3b. Secure-input prompts (on-screen sessions, plus off-screen sessions while a Bot Screen
        //     cover is active so the full-screen cover never hides a waiting prompt).
        for (request, targetWin) in eligibleSecureInputPrompts() {
            reconcileUniqueModal(.secureInput(request), preferredWindow: targetWin)
        }

        // 3c. File viewer.
        if let file = rail.openFile {
            if let hostWin = hostWindowForOpenFile(file) {
                reconcileUniqueModal(.openFile(file), preferredWindow: hostWin)
            } else if windowActivationOrder.isEmpty, !followsNavigation {
                reconcileUniqueModal(.openFile(file), preferredWindow: nil)
            }
        }

        // 4. Promote any idle window that has queued items ready to present.
        for win in windowActivationOrder {
            presentNextIfReady(window: win)
        }
        for win in windowModals.keys.sorted() where !windowActivationOrder.contains(win) {
            presentNextIfReady(window: win)
        }
        syncPreviewActivity(reconcileNow: true)
    }

    private static func sshModal(gatewayId: String, prompt: SshPrompt) -> AppModal {
        switch prompt {
        case .hostKeyChanged:
            .sshHostKey(gatewayId: gatewayId, changed: true)
        case .hostKeyUnknown:
            .sshHostKey(gatewayId: gatewayId, changed: false)
        case .passphraseRequired:
            .sshPassphrase(gatewayId: gatewayId)
        }
    }

    private func nextSequence() -> UInt64 {
        nextModalSequence &+= 1
        return nextModalSequence
    }

    private func windowOwning(requestId: String) -> String? {
        for win in windowActivationOrder.reversed() {
            guard let state = windowModals[win] else { continue }
            if state.active?.id == requestId || state.queue.contains(where: { $0.request.id == requestId }) {
                return win
            }
        }
        for win in windowModals.keys.sorted() where !windowActivationOrder.contains(win) {
            guard let state = windowModals[win] else { continue }
            if state.active?.id == requestId || state.queue.contains(where: { $0.request.id == requestId }) {
                return win
            }
        }
        return nil
    }

    private func enqueuePendingRegistration(_ request: WindowModalRequest) {
        if let index = pendingRegistrationModals.firstIndex(where: { $0.request.id == request.id }) {
            pendingRegistrationModals[index].request = request
            return
        }
        pendingRegistrationModals.append(QueuedWindowModal(request: request, sequence: nextSequence()))
    }

    private func reconcileUniqueModal(_ modal: AppModal, preferredWindow: String?) {
        let request = WindowModalRequest.modal(modal)

        // Keep already-assigned requests in their owning window (navigation never moves requests).
        if let owner = windowOwning(requestId: request.id) {
            enqueueInWindow(request, window: owner, promoteIfIdle: false)
            return
        }

        if let index = pendingRegistrationModals.firstIndex(where: { $0.request.id == request.id }) {
            pendingRegistrationModals[index].request = request
            return
        }

        if let target = preferredWindow {
            enqueueInWindow(request, window: target, promoteIfIdle: false)
        } else {
            pendingRegistrationModals.append(QueuedWindowModal(request: request, sequence: nextSequence()))
        }
    }

    /// Enqueue `request` into `window`'s queue (deduplicating by id within `window` only).
    /// A duplicate request for `window`'s own active id refreshes its payload in place (or is a no-op).
    /// When `promoteIfIdle` is true and `window` is idle, presents immediately — never early-returns
    /// on "already pending" without promoting.
    private func enqueueInWindow(
        _ request: WindowModalRequest,
        window: String,
        sequence: UInt64? = nil,
        promoteIfIdle: Bool = true
    ) {
        guard !closedModalWindows.contains(window) else { return }
        var state = windowModals[window] ?? WindowModalState()

        // Duplicate request for this window's own active sheet: update payload in place or no-op.
        if case .modal(let modal) = request, let active = state.active, active.id == modal.id {
            if active != modal {
                state.active = modal
                windowModals[window] = state
            }
            return
        }

        // Duplicate request for this window's own active Bot Screen cover (not pending dismissal): no-op.
        if case .screenCover(let key) = request,
           let cover = state.presentedScreenCover,
           cover.key == key,
           !state.pendingCoverDismissal {
            return
        }

        // Deduplicate by id within this window's queue only; still attempt promotion when idle.
        if let index = state.queue.firstIndex(where: { $0.request.id == request.id }) {
            state.queue[index].request = request
            windowModals[window] = state
            if promoteIfIdle {
                presentNextIfReady(window: window)
            }
            return
        }

        let seq = sequence ?? nextSequence()
        state.queue.append(QueuedWindowModal(request: request, sequence: seq))
        windowModals[window] = state

        if promoteIfIdle {
            presentNextIfReady(window: window)
        }
    }

    /// Prune stale entries from `window`'s queue with `resolvedValidRequest`, then pop the
    /// highest-priority (FIFO within equal priority) eligible entry when `window` is idle
    /// (`active == nil && !dismissing && !pendingCoverDismissal`) and has a live presentation
    /// surface for that entry.
    private func presentNextIfReady(window: String) {
        guard !isShutDown, var state = windowModals[window] else { return }

        let prunedQueue = state.queue.compactMap { entry -> QueuedWindowModal? in
            guard let updated = resolvedValidRequest(entry.request, inWindow: window) else { return nil }
            return QueuedWindowModal(request: updated, sequence: entry.sequence)
        }
        if prunedQueue != state.queue {
            state.queue = prunedQueue
            windowModals[window] = state
        }

        guard state.active == nil, !state.dismissing, !state.pendingCoverDismissal, !state.dismissingUnmountedCover else { return }

        let coverPresent = state.presentedScreenCover != nil || state.screenCoverVisible
        let canPresentSheet: Bool
        let canPresentCover: Bool
        if coverPresent {
            // While a cover is mounting (`requested && !visible`) or dismissing (`!requested && visible`),
            // neither attachment point can present a sheet. Once visible (`requested && visible`),
            // sheets present on top of the cover while a replacement cover waits for cover dismissal.
            canPresentSheet = state.presentedScreenCover != nil && state.screenCoverVisible
            canPresentCover = false
        } else {
            canPresentSheet = true
            canPresentCover = true
        }

        guard canPresentSheet || canPresentCover else { return }

        var bestIndex: Int?
        for index in state.queue.indices {
            let entry = state.queue[index]
            switch entry.request {
            case .modal:
                guard canPresentSheet else { continue }
            case .screenCover:
                guard canPresentCover else { continue }
            }
            guard let currentBest = bestIndex else {
                bestIndex = index
                continue
            }
            let best = state.queue[currentBest]
            if entry.request.priority < best.request.priority
                || (entry.request.priority == best.request.priority && entry.sequence < best.sequence) {
                bestIndex = index
            }
        }

        guard let index = bestIndex else { return }
        let next = state.queue.remove(at: index)
        switch next.request {
        case .modal(let modal):
            state.active = modal
            state.activeSequence = next.sequence
            state.mounted = false
            windowModals[window] = state
        case .screenCover(let key):
            state.presentedScreenCover = PresentedScreenCover(key: key)
            windowModals[window] = state
            syncGroupsCoverMirror()
        }
    }

    private func resolvedValidRequest(_ request: WindowModalRequest, inWindow win: String) -> WindowModalRequest? {
        switch request {
        case .modal(let modal):
            return resolvedValidModal(modal, inWindow: win, allowConsumedLinkToken: false).map(WindowModalRequest.modal)
        case .screenCover(let key):
            guard gateway(key.gatewayId) != nil else { return nil }
            return .screenCover(key)
        }
    }

    private func resolvedValidModal(
        _ modal: AppModal,
        inWindow win: String,
        allowConsumedLinkToken: Bool
    ) -> AppModal? {
        switch modal {
        case .sshHostKey(let gatewayId, _), .sshPassphrase(let gatewayId):
            guard let prompt = sshPrompts[gatewayId] else { return nil }
            return Self.sshModal(gatewayId: gatewayId, prompt: prompt)
        case .secureInput(let request):
            guard let state = sessions[request.ref],
                  !state.interrupted,
                  let live = state.shownSecureInputs.first(where: { $0.requestId == request.requestId })
            else { return nil }
            let eligibleHere = isOnScreen(request.ref, inWindow: win)
                || isScreenCoverActive(inWindow: win)
            guard eligibleHere else { return nil }
            return .secureInput(live)
        case .openFile(let file):
            guard let open = rail.openFile, open.id == file.id else { return nil }
            if followsNavigation {
                guard windowChats[win]?.shown.contains(where: { tab($0)?.ref == open.ref }) == true else {
                    return nil
                }
            }
            return .openFile(open)
        case .gatewayEditor(let target):
            if let gatewayId = target.gatewayId, gateway(gatewayId) == nil { return nil }
            if let token = target.linkToken {
                let valid = allowConsumedLinkToken
                    ? isPendingP2pLinkTokenAlive(token)
                    : hasValidPendingP2pLink(token)
                if !valid { return nil }
            }
            return .gatewayEditor(target)
        case .moveProject(let target):
            guard gateway(target.ref.gatewayId) != nil else { return nil }
            return .moveProject(target)
        case .projectEditor(let request):
            guard gateway(request.scope.gatewayId) != nil else { return nil }
            return .projectEditor(request)
        case .projectFolders(let request):
            guard gateway(request.scope.gatewayId) != nil else { return nil }
            return .projectFolders(request)
        case .repoReview(let request):
            guard gateway(request.scope.gatewayId) != nil else { return nil }
            return .repoReview(request)
        }
    }

    private func resolvedValidPendingRegistrationRequest(_ request: WindowModalRequest) -> WindowModalRequest? {
        switch request {
        case .modal(let modal):
            switch modal {
            case .sshHostKey(let gatewayId, _), .sshPassphrase(let gatewayId):
                guard let prompt = sshPrompts[gatewayId] else { return nil }
                return .modal(Self.sshModal(gatewayId: gatewayId, prompt: prompt))
            case .secureInput(let req):
                guard let state = sessions[req.ref],
                      !state.interrupted,
                      let live = state.shownSecureInputs.first(where: { $0.requestId == req.requestId })
                else { return nil }
                return .modal(.secureInput(live))
            case .openFile(let file):
                guard let open = rail.openFile, open.id == file.id else { return nil }
                return .modal(.openFile(open))
            case .gatewayEditor(let target):
                if let gatewayId = target.gatewayId, gateway(gatewayId) == nil { return nil }
                if let token = target.linkToken, !hasValidPendingP2pLink(token) { return nil }
                return .modal(.gatewayEditor(target))
            case .moveProject(let target):
                guard gateway(target.ref.gatewayId) != nil else { return nil }
                return .modal(.moveProject(target))
            case .projectEditor(let req):
                guard gateway(req.scope.gatewayId) != nil else { return nil }
                return .modal(.projectEditor(req))
            case .projectFolders(let req):
                guard gateway(req.scope.gatewayId) != nil else { return nil }
                return .modal(.projectFolders(req))
            case .repoReview(let req):
                guard gateway(req.scope.gatewayId) != nil else { return nil }
                return .modal(.repoReview(req))
            }
        case .screenCover(let key):
            guard gateway(key.gatewayId) != nil else { return nil }
            return .screenCover(key)
        }
    }

    private func destinationWindowForSecureInput(_ ref: SessionRef) -> String? {
        if followsNavigation {
            for win in windowActivationOrder.reversed() where isOnScreen(ref, inWindow: win) {
                return win
            }
        } else if isOnScreen(ref) {
            return activeModalWindowId
        }
        return activeCoverWindowId
    }

    private var activeCoverWindowId: String? {
        for win in windowActivationOrder.reversed() where isScreenCoverActive(inWindow: win) {
            return win
        }
        return windowModals.keys.sorted().first { isScreenCoverActive(inWindow: $0) }
    }

    private func eligibleSecureInputPrompts() -> [(SecureInputRequest, String?)] {
        var result: [(SecureInputRequest, String?)] = []
        var seenRequestIds = Set<String>()

        func appendSession(_ ref: SessionRef, window win: String?) {
            guard let state = sessions[ref], !state.interrupted else { return }
            for request in state.shownSecureInputs where seenRequestIds.insert(request.requestId).inserted {
                result.append((request, win))
            }
        }

        if followsNavigation {
            for win in windowActivationOrder.reversed() {
                if let tabId = windowChats[win]?.onScreen, let ref = tab(tabId)?.ref {
                    appendSession(ref, window: win)
                }
            }
        } else {
            var seenRefs = Set<SessionRef>()
            for ref in [focusedTab?.ref, selectedTab?.ref, splitTab?.ref].compactMap({ $0 })
            where seenRefs.insert(ref).inserted {
                appendSession(ref, window: activeModalWindowId)
            }
        }

        if let coverWin = activeCoverWindowId {
            for ref in tabs.compactMap(\.ref) {
                appendSession(ref, window: coverWin)
            }
            let remainingRefs = sessions.keys.sorted {
                ($0.gatewayId, $0.sessionId) < ($1.gatewayId, $1.sessionId)
            }
            for ref in remainingRefs {
                appendSession(ref, window: coverWin)
            }
        }

        return result
    }

    private func hostWindowForOpenFile(_ file: OpenFile) -> String? {
        guard followsNavigation else { return activeModalWindowId }
        for win in windowActivationOrder.reversed() {
            if windowChats[win]?.shown.contains(where: { tab($0)?.ref == file.ref }) == true {
                return win
            }
        }
        return windowChats.keys.sorted().first { candidate in
            windowChats[candidate]?.shown.contains(where: { tab($0)?.ref == file.ref }) == true
        }
    }

    // MARK: - Bot Screen Cover

    /// Keep `groups.presentedScreenCover` / `screenCoverVisible` / `visibleScreenCoverToken`
    /// synchronized with per-window `windowModals` for `hasOpenSheet` and single-window observers.
    func syncGroupsCoverMirror() {
        let preferred: WindowModalState? = {
            if let active = activeModalWindowId,
               let state = windowModals[active],
               state.presentedScreenCover != nil || state.screenCoverVisible {
                return state
            }
            for win in windowActivationOrder.reversed() {
                if let state = windowModals[win],
                   state.presentedScreenCover != nil || state.screenCoverVisible {
                    return state
                }
            }
            for win in windowModals.keys.sorted() {
                if let state = windowModals[win],
                   state.presentedScreenCover != nil || state.screenCoverVisible {
                    return state
                }
            }
            return nil
        }()
        groups.presentedScreenCover = preferred?.presentedScreenCover
        groups.screenCoverVisible = preferred?.screenCoverVisible ?? false
        groups.visibleScreenCoverToken = preferred?.visibleScreenCoverToken
    }

    /// The token-identified Bot Screen cover bound to `window`'s `.fullScreenCover(item:onDismiss:)`.
    func presentedScreenCover(inWindow window: String = "") -> PresentedScreenCover? {
        if !window.isEmpty {
            return windowModals[window]?.presentedScreenCover
        }
        if let state = windowModals[""], let cover = state.presentedScreenCover {
            return cover
        }
        if let active = activeModalWindowId, let cover = windowModals[active]?.presentedScreenCover {
            return cover
        }
        return nil
    }

    /// Request presenting Bot Screen in `window`. Enqueued in `window`'s per-window modal queue
    /// at cover priority (below prompts and editors), so it waits behind active/dismissing sheets
    /// and editors without ever being discarded. If called before any window registers, queues in
    /// `pendingRegistrationModals` instead of creating an orphan `""` bucket. If another cover is
    /// open in `window`, begins dismissing it first (child sheet first if mounted) and opens the
    /// latest requested bot in `screenCoverDidDismiss(window:)`.
    func openScreenCover(_ key: BotScreenKey, window: String? = nil) {
        guard !isShutDown, gateway(key.gatewayId) != nil else { return }
        let targetWindow: String? = {
            if let window, !window.isEmpty { return window }
            return activeModalWindowId
        }()
        guard let win = targetWindow else {
            enqueuePendingRegistration(.screenCover(key))
            return
        }
        guard !closedModalWindows.contains(win) else { return }
        let existing = windowModals[win]
        if existing?.presentedScreenCover?.key == key, existing?.pendingCoverDismissal != true {
            return
        }
        enqueueInWindow(.screenCover(key), window: win, promoteIfIdle: false)
        if existing?.presentedScreenCover != nil {
            beginScreenCoverDismissal(window: win, clearQueuedCover: false)
        } else {
            presentNextIfReady(window: win)
        }
        syncPreviewActivity(reconcileNow: true)
    }

    /// Called by `GroupBotScreenView.onAppear`: marks the cover visible in `window` (only for the
    /// matching presentation token) so prompt sheets present on top of the cover.
    func screenCoverDidAppear(_ cover: PresentedScreenCover, window: String? = nil) {
        guard !isShutDown else { return }
        let win = resolvedCoverWindow(window, matchingToken: cover.id)
        guard var state = windowModals[win], state.presentedScreenCover?.id == cover.id else { return }
        state.screenCoverVisible = true
        state.visibleScreenCoverToken = cover.id
        state.dismissingUnmountedCover = false
        cancelUnmountedCoverDismissFallback(window: win)
        windowModals[win] = state
        if windowActivationOrder.isEmpty {
            recordWindowActivation(win)
            drainPendingRegistration(into: win)
        }
        syncGroupsCoverMirror()
        syncModalQueue()
    }

    /// Begin dismissing the Bot Screen cover in `window` (called on Done, notification tap,
    /// gateway removal, or switching to another bot's screen). Never nils both the cover and its
    /// child sheet in the same transaction: if a child sheet is active or dismissing on the cover,
    /// dismisses the child sheet FIRST (preserving still-valid modals in the queue) and defers
    /// clearing `presentedScreenCover` until that child sheet's `modalDidDismiss(window:)`.
    func beginScreenCoverDismissal(window: String? = nil, clearQueuedCover: Bool = true) {
        let win = resolvedCoverWindow(window)
        guard var state = windowModals[win] else {
            groups.presentedScreenCover = nil
            groups.screenCoverVisible = false
            groups.visibleScreenCoverToken = nil
            return
        }
        if clearQueuedCover {
            state.queue.removeAll { if case .screenCover = $0.request { return true }; return false }
        }
        guard state.presentedScreenCover != nil else {
            windowModals[win] = state
            return
        }
        if state.screenCoverVisible {
            if let active = state.active {
                // Only re-enqueue modals that can be mounted fresh on RootView. A `.newFromLink`
                // editor whose one-shot token was already consumed must NEVER be re-queued (Agy 6).
                if let valid = resolvedValidModal(active, inWindow: win, allowConsumedLinkToken: false) {
                    if let existingIdx = state.queue.firstIndex(where: { $0.request.id == valid.id }) {
                        state.queue[existingIdx].request = .modal(valid)
                    } else {
                        state.queue.append(QueuedWindowModal(request: .modal(valid), sequence: state.activeSequence))
                    }
                } else if case .gatewayEditor(let target) = active, let token = target.linkToken {
                    let droppedConsumedConfirmation = p2pTasks.consumedLinkInvites[token] != nil
                    discardPendingP2pLink(token)
                    if droppedConsumedConfirmation {
                        lastNotice = P2pPairingCopy.linkConfirmationClosedNotice
                    }
                }
                let wasMounted = state.mounted
                state.active = nil
                state.mounted = false
                if wasMounted {
                    state.dismissing = true
                    state.pendingCoverDismissal = true
                    windowModals[win] = state
                    runModalTeardown(window: win, modalId: active.id)
                    return
                }
                windowModals[win] = state
                runModalTeardown(window: win, modalId: active.id)
                // Child sheet never mounted in UIKit: no `modalDidDismiss` will fire, so fall
                // through and dismiss the cover directly without raising `dismissing`.
            }
            if state.dismissing {
                state.pendingCoverDismissal = true
                windowModals[win] = state
                return
            }
        }
        state.presentedScreenCover = nil
        state.pendingCoverDismissal = false
        let unshown = !state.screenCoverVisible
        if unshown {
            state.dismissingUnmountedCover = true
        }
        windowModals[win] = state
        syncGroupsCoverMirror()
        if unshown {
            // Prune now-invalid queued entries (such as off-screen secure inputs that were only
            // eligible while the cover was active), without promoting the next root sheet or cover
            // immediately: wait for a late UIKit `screenCoverDidDismiss` or the bounded fallback.
            let pruned = state.queue.compactMap { entry -> QueuedWindowModal? in
                guard let updated = resolvedValidRequest(entry.request, inWindow: win) else { return nil }
                return QueuedWindowModal(request: updated, sequence: entry.sequence)
            }
            if pruned != state.queue {
                state.queue = pruned
                windowModals[win] = state
            }
            scheduleUnmountedCoverDismissFallback(window: win)
        }
        syncPreviewActivity(reconcileNow: true)
    }

    /// Dismiss any open or queued Bot Screen cover across all windows (e.g. when tapping a chat
    /// notification sets `chatToShow`).
    func dismissAllScreenCovers() {
        pendingRegistrationModals.removeAll { if case .screenCover = $0.request { return true }; return false }
        let coverWindows = windowModals.keys.sorted().filter { win in
            guard let state = windowModals[win] else { return false }
            return state.presentedScreenCover != nil
                || state.queue.contains { if case .screenCover = $0.request { return true }; return false }
        }
        for win in coverWindows {
            beginScreenCoverDismissal(window: win, clearQueuedCover: true)
        }
        if coverWindows.isEmpty, groups.presentedScreenCover != nil {
            groups.presentedScreenCover = nil
            groups.screenCoverVisible = false
            groups.visibleScreenCoverToken = nil
        }
    }

    /// Called by `.fullScreenCover(item:onDismiss:)` for `window`: clears `screenCoverVisible` /
    /// `dismissingUnmountedCover` (switching modal presentation back to `RootView`), reconciles
    /// modals, and promotes the next queued prompt, editor, or cover request in priority order.
    /// Stale callbacks arriving after a newer cover has already been requested or while no cover
    /// was visible or dismissing-unmounted are ignored so they can never clear a dismissing root
    /// sheet's `dismissing` fence.
    func screenCoverDidDismiss(window: String? = nil) {
        guard !isShutDown else { return }
        let win = resolvedCoverWindow(window)
        guard var state = windowModals[win] else { return }
        guard state.presentedScreenCover == nil,
              state.screenCoverVisible || state.dismissingUnmountedCover else { return }
        let wasVisible = state.screenCoverVisible
        state.screenCoverVisible = false
        state.visibleScreenCoverToken = nil
        state.pendingCoverDismissal = false
        state.dismissingUnmountedCover = false
        cancelUnmountedCoverDismissFallback(window: win)
        // Because `screenCoverVisible` was true, no root sheet could be dismissing here; any
        // leftover `dismissing` flag belonged to a cover-hosted child sheet whose `onDismiss`
        // UIKit skipped during cover teardown, so clearing it recovers cleanly. When only
        // `dismissingUnmountedCover` was set, keep any root sheet's `dismissing` fence untouched.
        if wasVisible, state.active == nil {
            state.dismissing = false
            state.mounted = false
        }
        windowModals[win] = state
        syncGroupsCoverMirror()
        syncModalQueue()
    }

    // MARK: - Events

    /// `display.status` / `display.lease` from `gatewayId`, for every Screen window on it whose
    /// last status named the event's `profile_key` (desktop `isEventForBotScreen`).
    func screenGatewayEvent(gatewayId: String, type: String, payloadJson: String) {
        for (key, state) in screens where key.gatewayId == gatewayId {
            guard let profileKey = state.status?.profileKey,
                  let event = displayEventForScreen(eventType: type, payloadJson: payloadJson, profileKey: profileKey,
                                                    leaseEpoch: state.lease?.epoch)
            else { continue }
            switch event {
            case .status(let status): applyScreenStatus(key, status)
            case .lease(let lease): screens[key]?.lease = lease
            }
        }
    }

    /// The gateway came back: re-read each window's status, and observe again for any stream that
    /// is not live (a live one rides its own socket and kept going).
    func screensGatewayConnected(_ gatewayId: String) {
        guard !isShutDown else { return }
        for (key, state) in screens where key.gatewayId == gatewayId {
            if !state.stream.isLive, state.stream != .idle { detachScreen(key) }
            Task { await refreshScreenStatus(key) }
        }
    }
}
