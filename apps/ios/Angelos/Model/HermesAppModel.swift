import Foundation
import HermesCore
import Observation

/// App-wide state: the gateway registry, one live connection per gateway (all at once, like
/// Hermes Desktop), the sidebar per gateway, open session tabs and each session's transcript.
///
/// Every core callback names its gateway and session, so any number of sessions — on any
/// gateway — stream concurrently. The registry's active gateway is only the *focused* one: new
/// sessions and ⌘K's default target.
@MainActor
@Observable
final class HermesAppModel {
    /// One gateway's connection, as the UI shows it.
    enum ConnectionState: Equatable {
        case disconnected
        case connecting
        case connected
        case reconnecting(attempt: Int, message: String)
        case failed(message: String)
    }

    /// An open chat tab: a session, or a draft that becomes one with its first prompt.
    struct ChatTab: Identifiable, Equatable {
        let id = UUID()
        let gatewayId: String
        var profile: String
        var sessionId: String?
        /// A draft started in a project: the session is created in this folder (gateway host).
        var cwd: String?
        /// Explicit active project id for `session.create` (and project breadcrumb).
        var projectId: String?
        /// Human-readable project label for the header breadcrumb and Drafts list.
        var projectLabel: String?
        /// Model, provider, reasoning and fast mode picked before the session exists; sent with
        /// `session.create` (desktop `session-create-request.ts` sends the composer's current
        /// model the same way). `nil` fields keep the gateway's defaults.
        var draft = CreateSessionOptions.inherit

        var ref: SessionRef? { sessionId.map { SessionRef(gatewayId: gatewayId, sessionId: $0) } }
    }

    /// The owner asked to confirm a guarded model before switching.
    struct ModelConfirmation: Identifiable, Equatable {
        let id = UUID()
        let ref: SessionRef
        let model: String
        let provider: String?
        let message: String
    }

    /// What an SSH gateway's connect needs the owner to decide. Only a connect the owner started
    /// asks (`connect(gatewayId:interactive:)`), or a return to the app (or a network change in
    /// front) shortly after one that failed (`askOnReturn`); a background one fails with a plain
    /// message.
    enum SshPrompt: Equatable {
        /// First connect to this host: trust its key?
        case hostKeyUnknown(algorithm: String, fingerprint: String)
        /// The host's key is not the one trusted before. There is no accept: forget it or stop.
        case hostKeyChanged(algorithm: String, fingerprint: String)
        /// The private key is encrypted; `incorrect` after a wrong passphrase.
        case passphraseRequired(keyId: String, incorrect: Bool)
    }

    // MARK: Gateways

    private(set) var gateways: [GatewayConfig] = []
    private(set) var connections: [String: ConnectionState] = [:]
    private(set) var connectionPhaseStarts: [String: ContinuousClock.Instant] = [:]
    private(set) var reconnectDelaysMs: [String: UInt64] = [:]
    /// When the connection rows of a gateway were last due a look: it moves as a connect starts and
    /// at each debounce threshold (1.5 s, 5 s), so the rows need no timer of their own. A row that
    /// shows nothing yet has no view to run one.
    private(set) var connectionLooks: [String: ContinuousClock.Instant] = [:]
    @ObservationIgnored private var connectionLookTasks: [String: Task<Void, Never>] = [:]
    private(set) var isNetworkOnline = true
    /// Open SSH questions, by gateway. Changes automatically synchronize the modal queue.
    private(set) var sshPrompts: [String: SshPrompt] = [:] {
        didSet {
            guard !isShutDown, sshPrompts != oldValue else { return }
            syncModalQueue()
        }
    }
    /// The focused gateway (⌘K selection; new sessions go here).
    var activeGateway: GatewayConfig? { gateways.first(where: \.isActive) ?? gateways.first }
    /// The invite redemption started from the gateway form's P2P tab (`HermesAppModel+P2p.swift`).
    var p2pRedeemState = P2pRedeemState.idle
    /// Editor instance token owning the current P2P redemption so unrelated gateway editors in
    /// other windows never consume, clear, or dismiss on another editor's pairing completion.
    var p2pRedeemOwner: UUID?
    @ObservationIgnored var p2pTasks = P2pTasks()

    /// Per-tab draft lifecycle phase (from core `draftTransition` / `draftRetryPlan`).
    var draftPhases: [ChatTab.ID: DraftPhase] = [:]
    /// Tabs that just promoted from local draft to live session (drives one BotFace glance).
    var draftJustPromoted: Set<ChatTab.ID> = []
    /// Locally persisted non-empty drafts (per gateway, 7-day TTL).
    var persistedDrafts: [String: PersistedDraftRecord] = [:]
    /// Mapping from open draft tab id to its stable local draft record id.
    var tabDraftRecordIds: [ChatTab.ID: String] = [:]
    /// Mapping from open draft tab id to its stable `session.create` `request_id`.
    var tabDraftCreateRequestIds: [ChatTab.ID: String] = [:]
    /// Cached attachment upload batch per draft tab so retrying a failed Submit skips re-upload.
    var tabDraftUploadedBatches: [ChatTab.ID: PersistedUploadedBatch] = [:]
    /// The last send of a draft's first message without a receipt: the gateway may have it, so a
    /// retry of the same message looks for it in the session before it sends (`submit`).
    var draftTries: [ChatTab.ID: DraftTry] = [:]
    /// Coalesced in-flight `session.create` task per draft tab (prevents duplicate creates on double-tap).
    @ObservationIgnored private var inFlightSessionCreates: [ChatTab.ID: Task<SessionRef, Error>] = [:]
    /// Injectable local draft store (defaults to App Support; injectable in tests).
    @ObservationIgnored var localDraftStore: LocalDraftStore = LocalDraftStore()

    // MARK: Sidebar

    private(set) var sidebar: [String: [ProfileSessions]] = [:]
    private(set) var loadingSidebar: Set<String> = []
    /// Profile for new sessions, per gateway.
    private(set) var selectedProfiles: [String: String] = [:]

    // MARK: Sessions & tabs

    /// Open sessions (non-observed backing store). Views observe `sessionBox(for:)` for fine-grained
    /// per-session, per-property tracking (so streaming tokens only redraw the streaming bubble), or
    /// `sessionMarks` for lightweight title / status-dot metadata.
    @ObservationIgnored private(set) var sessions: [SessionRef: SessionState] = [:] {
        didSet {
            guard !suppressSessionsDidSet else { return }
            syncAllSessions()
        }
    }
    @ObservationIgnored private var suppressSessionsDidSet = false
    /// Per-session observable boxes. This dictionary only mutates when a session is opened or closed.
    private var sessionBoxes: [SessionRef: SessionBox] = [:]
    /// Each open session's title and status, changed only when one of them changes.
    private(set) var sessionMarks: [SessionRef: SessionMark] = [:]

    func sessionBox(for ref: SessionRef) -> SessionBox? {
        sessionBoxes[ref]
    }

    var focusedSessionBox: SessionBox? {
        focusedTab?.ref.flatMap { sessionBoxes[$0] }
    }

    private func syncAllSessions() {
        var nextBoxes = sessionBoxes
        var boxesStructureChanged = false
        for (ref, state) in sessions {
            if let existing = nextBoxes[ref] {
                existing.sync(from: state)
            } else {
                nextBoxes[ref] = SessionBox(state)
                boxesStructureChanged = true
            }
        }
        if nextBoxes.count != sessions.count {
            for ref in Array(nextBoxes.keys) where sessions[ref] == nil {
                nextBoxes.removeValue(forKey: ref)
                boxesStructureChanged = true
            }
        }
        if boxesStructureChanged {
            sessionBoxes = nextBoxes
        }
        let marks = sessions.mapValues(SessionMark.init)
        if marks != sessionMarks {
            let secureInputsChanged = marks.count != sessionMarks.count
                || marks.contains { ref, mark in
                    sessionMarks[ref]?.secureInput != mark.secureInput
                        || sessionMarks[ref]?.pendingRequests != mark.pendingRequests
                }
            sessionMarks = marks
            if secureInputsChanged {
                syncModalQueue()
            }
        }
    }
    private(set) var tabs: [ChatTab] = []
    /// The tab in the primary pane.
    private(set) var selectedTabId: ChatTab.ID?
    /// The tab in the secondary (split) pane; never the selected tab.
    private(set) var splitTabId: ChatTab.ID?
    /// Which pane menu commands, ⌘. and the palette act on.
    private(set) var focusedPane: WorkspacePane = .primary
    /// The chat the phone shows: the top of the stack in front, `nil` on a list or a tab without
    /// chats (`showingChats(_:onScreen:)`). Once the navigation has said what it shows
    /// (`followsNavigation`), only this chat is on screen (`isOnScreen`).
    @ObservationIgnored var chatOnScreen: ChatTab.ID?
    @ObservationIgnored var followsNavigation = false
    /// What each window's navigation holds and shows, by window (an iPad can show several): a
    /// chat stays open while any window holds it and is on screen while any window shows it.
    var windowChats: [String: WindowChats] = [:]
    /// Registered windows ordered least-recently-active to most-recently-active (MRU at `.last`).
    /// New global prompts (SSH, off-screen secure input) are assigned to `.last`;
    /// navigation never moves already-assigned requests between windows.
    var windowActivationOrder: [String] = []
    /// Per-window modal state: each window owns its own active sheet, mount state, in-flight
    /// dismissal fence, priority FIFO queue (including Bot Screen cover requests), and cover state.
    var windowModals: [String: WindowModalState] = [:]
    static let maxClosedModalWindows = 64
    /// Recently closed windows (`windowClosed(_:)`), bounded FIFO (`maxClosedModalWindows`) to
    /// prevent unbounded growth across long multi-window sessions. Late async completions targeting
    /// a closed window must not recreate its modal state unless the window re-registers.
    @ObservationIgnored var closedModalWindows: Set<String> = []
    @ObservationIgnored var closedModalWindowOrder: [String] = []
    /// Requests that arrived before the first window registered (before `RootView.onAppear`) or
    /// while no window is open. Moved in order into the first window that registers, never dropped.
    var pendingRegistrationModals: [QueuedWindowModal] = []
    @ObservationIgnored var nextModalSequence: UInt64 = 0
    /// Synchronous idempotent teardown callbacks registered by live modal sheets (such as
    /// `GatewayEditorView`), keyed by `[window][modalId]`. Fired whenever the model dismisses,
    /// purges, closes, or shuts down that modal so cleanup is never skipped even if the view was
    /// already transiently covered by a full-screen child in landscape.
    @ObservationIgnored var modalTeardowns: [String: [String: (token: UUID, cleanup: @MainActor () -> Void)]] = [:]
    /// Files staged in each tab's composer.
    private(set) var attachments: [ChatTab.ID: [ComposerAttachment]] = [:]
    /// Each tab's unsent composer text: kept while the tab is off screen or the window rearranged.
    private(set) var drafts: [ChatTab.ID: String] = [:]
    /// Undo can finish after a bot tab has moved to another session.
    @ObservationIgnored private var retryDrafts: [SessionRef: (profile: String, text: String)] = [:]
    /// Local-draft and Share landing writes from `HermesAppModel+Drafts.swift` / `+Share.swift`
    /// (extensions in other files cannot use the private setters above).
    func appendDraftTab(_ tab: ChatTab) { tabs.append(tab) }
    func setTabProjectLabel(_ id: ChatTab.ID, _ label: String) {
        if let idx = tabs.firstIndex(where: { $0.id == id }) { tabs[idx].projectLabel = label }
    }
    func setDraftText(_ id: ChatTab.ID, _ text: String?) { drafts[id] = text }
    func setTabAttachments(_ id: ChatTab.ID, _ list: [ComposerAttachment]) { attachments[id] = list.isEmpty ? nil : list }
    func removeAttachments(_ id: ChatTab.ID) { attachments.removeValue(forKey: id) }
    var shareFailures: [ChatTab.ID: [String]] = [:]
    @ObservationIgnored var deferredShareId: String? {
        didSet { if oldValue != deferredShareId { deferredBotShare = nil } }
    }
    @ObservationIgnored var deferredBotShare: (gatewayId: String, store: PendingShareStore, previous: ChatTab.ID?, retryAfterOpen: Bool)?
    @ObservationIgnored var resolvingBotShares: Set<String> = []
    /// Tabs holding content landed from the Share Extension until the next send or clear.
    var shareLandedTabs: Set<ChatTab.ID> = []
    /// The share sheet opened the app with a share of its own (`angelos://share/<id>`): until the
    /// app goes to the background, no older one is collected, which would put its chat on top.
    @ObservationIgnored var openedByShare = false
    /// A composer that should take keyboard focus (consumed by its `PromptInputBar`).
    var composerFocusRequest: ChatTab.ID?
    /// The tab whose model picker `/model` asked to open; its pill opens it and clears this.
    var modelPickerRequest: ChatTab.ID?

    // MARK: Phase 2: search, projects, context, usage

    private(set) var searchQuery = ""
    /// Gateway search results per gateway (every profile it lists, merged).
    private(set) var searchResults: [String: LoadState<[SessionSearchHit]>] = [:]
    private(set) var projectTrees: [ProfileScope: LoadState<ProjectTree>] = [:]
    /// Every stored project per profile (`projects.list`, archived ones included): the folders and
    /// archive state the tree does not carry.
    private(set) var storedProjects: [ProfileScope: LoadState<[ProjectInfo]>] = [:]
    /// Each project's own chat list (`projectSessions`), as the core's list rules keep it
    /// (`HermesAppModel+ProjectSessions`): the Projects view lists these chats, not only the ones
    /// the sidebar's rows hold.
    var projectLists: [ProjectRef: ProjectList] = [:]
    /// Projects on screen: their chats are read again whenever the lists move.
    @ObservationIgnored var shownProjects: Set<ProjectRef> = []
    /// Projects views on screen (the Projects tab, its detail): `sessions.changed` then re-reads the
    /// project tree too, whatever the sidebar's mode.
    @ObservationIgnored var projectsViewsShown = 0
    /// Git repos the gateway found that no stored project holds yet, per profile (see
    /// `HermesAppModel+RepoDiscovery`). Empty until a scan finds some.
    var repoSuggestions: [ProfileScope: [DiscoveredRepo]] = [:]
    /// Profiles whose repos were scanned this connection (the scan walks the host's disk, so it
    /// runs once, then only when asked).
    var scannedRepoScopes: Set<ProfileScope> = []
    /// The active or queued repo review sheet (per-window state, defaulting to the active window).
    var repoReview: RepoReviewRequest? {
        get { anyRepoReview() }
        set {
            if let request = newValue {
                enqueuePerWindowModal(.repoReview(request), inWindow: nil)
            } else {
                dismissRepoReview()
            }
        }
    }
    private(set) var contextBreakdowns: [SessionRef: LoadState<ContextBreakdown>] = [:]
    private(set) var usage: [ProfileScope: LoadState<UsageBars>] = [:]
    /// Session edits in flight (rows show a spinner, menus disable).
    private(set) var busySessions: Set<SessionRef> = []
    var pendingConfirmation: PendingConfirmation?
    var renameRequest: RenameRequest?
    /// The active or queued project editor sheet (per-window state, defaulting to the active window).
    var projectEditor: ProjectEditorRequest? {
        get { anyProjectEditor() }
        set {
            if let request = newValue {
                enqueuePerWindowModal(.projectEditor(request), inWindow: nil)
            } else {
                dismissProjectEditor()
            }
        }
    }
    /// The active or queued project folders sheet (per-window state, defaulting to the active window).
    var projectFolders: ProjectFoldersRequest? {
        get { anyProjectFolders() }
        set {
            if let request = newValue {
                enqueuePerWindowModal(.projectFolders(request), inWindow: nil)
            } else {
                dismissProjectFolders()
            }
        }
    }
    /// A short confirmation of a finished action ("Archived “Plan”.").
    var lastNotice: String? {
        didSet {
            if lastNotice != nil { lastNoticeNonce &+= 1 }
        }
    }
    var lastNoticeNonce = 0
    /// In-app banner for an off-screen session currently waiting on the user.
    var promptBanner: PromptBanner?
    /// A chat a notice or the in-app banner opened, for the phone's navigation to push; the
    /// navigation clears it once it has (also when the tap launched the app, before any view).
    /// Setting it brings a chat forward over everything, so the Bot Screen cover gives way.
    var chatToShow: ChatTab.ID? {
        get { _chatToShow }
        set {
            _chatToShow = newValue
            if newValue != nil {
                dismissAllScreenCovers()
            }
        }
    }
    private var _chatToShow: ChatTab.ID?
    /// One-shot signal for `RootView` to reveal a chat's Workspace on the Preview pane (D5).
    var workspaceToShow: PreviewRevealRequest?
    /// One-shot signal for `RootView` to switch to Kanban and open a specific task (K3 D9).
    var kanbanTaskToShow: KanbanTaskRevealRequest?
    private(set) var preferences: WorkspacePreferences
    var notificationPreferences: NotificationPreferences
    /// "Hide Nous Research models" (Android's switch in Settings): this device's own choice, off
    /// until chosen. It only leaves that provider out of the model pickers
    /// (`ModelOptions.pickerSections`); the chats' models, the gateway's settings and its keys stay
    /// as they are. `setHidesNousModels` keeps it.
    private(set) var hidesNousModels: Bool
    /// The sites whose links in chats open without asking, sorted; each covers its subdomains
    /// (`linkIsTrusted`). Kept on this device (`trustLinkSite`, `removeTrustedLinkSite`).
    private(set) var trustedLinkSites: [String]
    /// A link from a chat that waits for the owner's answer in the "Open Link?" popup
    /// (`openChatLink`).
    var pendingChatLink: PendingChatLink?

    // MARK: Phase 3: the right rail (`HermesAppModel+Workspace.swift`)

    /// Every open session's Files / Preview / Review / Artifacts / Agents / Checkpoints state.
    var rail = WorkspaceRailState()
    /// Opens a forward to the gateway host's loopback port for a preview; tests replace it. The
    /// default asks the core's active transport (`forwardPreview`, SSH or P2P).
    @ObservationIgnored var previewForwarder: (@MainActor (String, UInt16) async throws -> UInt16)?
    /// Debounced rail refreshes (a review after a file-changing tool, a roster after a child ends).
    @ObservationIgnored var railRefreshTasks: [RailRefreshKey: Task<Void, Never>] = [:]
    /// Single-owner coalesced activity pollers shared across Workspace and Process-detail views
    /// for the same session so pushed screens never duplicate activity RPCs.
    @ObservationIgnored var workspaceActivityPollers: [SessionRef: WorkspaceActivityPoller] = [:]
    /// Releases a preview forward of a gateway-host port once no tab shows it; tests replace it.
    /// The default gives the forward back to the core (`releasePreview`).
    @ObservationIgnored var previewForwardReleaser: (@MainActor (String, UInt16) -> Void)?
    /// Preview bindings, stat watch, and non-cancelled generation counters (`HermesAppModel+Preview.swift`).
    @ObservationIgnored var previewTasks = PreviewTasks()

    // MARK: Batch 5: Hermes Bots (`HermesAppModel+Bots.swift`)

    var bots = BotsState()
    @ObservationIgnored var botTasks = BotTasks()
    /// Batch 7: group chats the gateway runs (`HermesAppModel+Groups.swift`).
    var groups = GroupsState()
    @ObservationIgnored var groupTasks = GroupTasks()
    /// Batch 6: the Capabilities page (`HermesAppModel+Capabilities.swift`).
    var capabilities = CapabilitiesState()
    @ObservationIgnored var capabilityTasks = CapabilityTasks()
    /// Batch 8: Settings and admin (`HermesAppModel+Settings.swift`).
    var settings = SettingsState()
    @ObservationIgnored var settingsTasks = SettingsTasks()
    /// Phase I10: the phone's admin screens' timers (`HermesAppModel+Admin.swift`).
    @ObservationIgnored var adminTasks = AdminSettingsTasks()
    /// Batch 9: Command Center & external Session Import (`HermesAppModel+Ops.swift`).
    var commandCenter = CommandCenterState()
    var sessionImport = SessionImportState()
    @ObservationIgnored var opsTasks = OpsTasks()
    /// Batch 9 Slice 4: Quick Entry & HUD floating overlays (`HermesAppModel+Overlays.swift`).
    var quickEntry = QuickEntryState()
    var hud = HudState()
    @ObservationIgnored var hudTasks = HudTasks()
    @ObservationIgnored var openOverlayWindow: (@MainActor (String) -> Void)?
    /// Batch 9 Slice 5: Voice STT/TTS & wake word (`HermesAppModel+Voice.swift`, wake off by default).
    var voice = VoiceWakeState()
    @ObservationIgnored var voiceTasks = VoiceTasks()
    @ObservationIgnored var audioController: (any AudioControllerProtocol)?
    /// Batch 9 Slice 6: Learning Star Map & Pet Companion (`HermesAppModel+{Starmap,Pet}.swift`).
    var starmap = StarmapState()
    @ObservationIgnored var starmapTasks = StarmapTasks()
    var pet = PetWorkspaceState()
    @ObservationIgnored var petTasks = PetTasks()
    /// App localization, RTL direction, and optional gateway pack overlays (`HermesAppModel+I18n.swift`).
    var i18n = I18nState()
    @ObservationIgnored var i18nTasks = I18nTasks()
    /// Kanban K1 read-only board (`HermesAppModel+Kanban.swift`).
    var kanban = KanbanState()
    @ObservationIgnored var kanbanTasks = KanbanTasks()
    /// Bot Screen windows, watch only (`HermesAppModel+Screen.swift`).
    var screens: [BotScreenKey: BotScreenState] = [:]
    @ObservationIgnored var screenTasks = ScreenTasks()
    /// Opens a web page in the user's browser (set by the window: `NSWorkspace`); a connector's
    /// sign-in goes there, as desktop's does (`hosted-actions.ts:65-77`).
    @ObservationIgnored var openInBrowser: (@MainActor (URL) -> Void)?

    // MARK: Per-gateway caches

    private(set) var commands: [String: [CommandEntry]] = [:]
    private(set) var modelOptions: [String: ModelOptions] = [:]

    // MARK: UI state

    var lastError: String?
    var isCommandPalettePresented = false
    var isGatewaySwitcherPresented = false
    var modelConfirmation: ModelConfirmation?
    /// §3o.C: picks made in a chat's composer while its live history was not in, by tab: shown at
    /// once (`shownInfo(_:in:)`), applied once the history lands (`HermesAppModel+HeldPicks.swift`).
    var heldPicks: [ChatTab.ID: HeldPicks] = [:]
    @ObservationIgnored var applyingPicks: Set<ChatTab.ID> = []

    // MARK: Derived

    var selectedTab: ChatTab? { tabs.first { $0.id == selectedTabId } }

    var selectedSession: SessionState? { selectedTab?.ref.flatMap { sessions[$0] } }

    var splitTab: ChatTab? { tabs.first { $0.id == splitTabId } }

    /// The tab of the focused pane: the target of keyboard commands and the palette.
    var focusedTabId: ChatTab.ID? {
        focusedPane == .secondary && splitTabId != nil ? splitTabId : selectedTabId
    }

    var focusedTab: ChatTab? { tabs.first { $0.id == focusedTabId } }

    var focusedSession: SessionState? { focusedTab?.ref.flatMap { sessions[$0] } }

    /// The focused session has a turn in flight; from `sessionMarks`, so the menu bar doesn't
    /// rebuild on every streamed chunk.
    var focusedIsRunning: Bool { focusedTab?.ref.flatMap { sessionMarks[$0] }?.isRunning == true }

    func tab(_ id: ChatTab.ID) -> ChatTab? {
        tabs.first { $0.id == id }
    }

    func state(for gatewayId: String) -> ConnectionState {
        if isShutDown { return .disconnected }
        return connections[gatewayId] ?? .disconnected
    }

    func isConnected(_ gatewayId: String) -> Bool {
        state(for: gatewayId) == .connected
    }

    func gateway(_ id: String) -> GatewayConfig? {
        gateways.first { $0.id == id }
    }

    func selectedProfile(for gatewayId: String) -> String {
        selectedProfiles[gatewayId] ?? Self.defaultProfile
    }

    func profiles(for gatewayId: String) -> [ProfileSummary] {
        (sidebar[gatewayId] ?? []).map(\.profile)
    }

    /// The sidebar row's title, preferring what the session itself reported.
    func title(for ref: SessionRef, fallback: String?) -> String {
        sessionMarks[ref]?.title ?? fallback ?? "Untitled session"
    }

    /// Tabs of sessions with a turn in flight (for status dots and the Stop command).
    var runningRefs: [SessionRef] {
        sessionMarks.filter(\.value.isRunning).map(\.key)
    }

    static let defaultProfile = "default"

    // MARK: Private

    @ObservationIgnored private let manager: MultiGatewayManager
    @ObservationIgnored let client: any GatewayClient
    @ObservationIgnored let defaults: UserDefaults
    @ObservationIgnored private let bridge = StreamBridge()
    @ObservationIgnored private var eventPump: Task<Void, Never>?
    private struct QueuedAutomaticConnect {
        let task: Task<Void, Never>
        let previousToken: UUID?
        let previousTask: Task<Void, Never>?
    }

    @ObservationIgnored private(set) var connectTasks: [String: Task<Void, Never>] = [:]
    @ObservationIgnored private(set) var connectTokens: [String: UUID] = [:]
    /// Per-gateway attempt generation, bumped on disconnect, removal, connection-changing update,
    /// token clear, and shutdown. Any in-flight or queued connect attempt whose captured generation
    /// no longer matches aborts after every await without redialling, re-arming `askOnReturn`, or
    /// replaying stale `SshAnswers`.
    @ObservationIgnored private var connectGenerations: [String: UInt64] = [:]
    /// All currently executing or queued connect tasks per gateway (including invalidated attempts
    /// still unwinding), so `invalidateConnectAttempts` cancels every one.
    @ObservationIgnored private(set) var activeConnectTasks: [String: [UUID: Task<Void, Never>]] = [:]
    /// Automatic connect tasks that have been queued and have not yet started dialing; an offline
    /// `.unsatisfied` transition cancels and unlinks them so they never dial into a dead path or
    /// block a later online redial.
    @ObservationIgnored private var queuedAutomaticConnects: [String: [UUID: QueuedAutomaticConnect]] = [:]
    /// Test-only hook invoked when a connect task is queued (`(gatewayId, token)`) or cleared on
    /// `shutdown()` (`nil`). Unused (`nil`) in shipping builds.
    @ObservationIgnored var connectQueueObserverForTesting: (@MainActor ((String, UUID)?) -> Void)?
    /// Bumped each time the app comes back to the front (`setAppActive(true)`): a dial that sees it
    /// change went on while something covered the app, a system alert for one.
    @ObservationIgnored var appActivations: UInt64 = 0
    /// SSH gateways whose connect the owner started failed, and when: on a device, the Local
    /// Network alert can refuse it before the owner taps Allow. For `askOnReturnWindow` after that,
    /// a return to the app, or a network change in front, dials the gateway as the owner's connect,
    /// so it can still ask (the new host key, the key's passphrase) once the alert is gone
    /// (`connectIdleGateways`). An answer from the SSH host (a question or a connect), a
    /// disconnect, or the end of the window ends it.
    @ObservationIgnored private var askOnReturn: [String: ContinuousClock.Instant] = [:]
    /// How long a return to the app (or a network change in front) still dials a failed SSH
    /// connect of the owner's as theirs.
    @ObservationIgnored var askOnReturnWindow: Duration = .seconds(120)
    /// Monotonic clock for `askOnReturnWindow` checks; tests replace it with a controllable clock.
    @ObservationIgnored var now: () -> ContinuousClock.Instant = { .now }
    /// Monotonic clock that keeps advancing while the device sleeps (`ContinuousClock`, backed by
    /// `mach_continuous_time` on Darwin / `CLOCK_BOOTTIME` on Linux) for expiring abandoned
    /// unconsumed `hermes-p2p://pair` links (`P2pTasks.pendingLinkTTL`); immune to wall-clock
    /// adjustments and injectable in tests (including scheduled expiry ticks).
    @ObservationIgnored var pendingLinkClock: any PendingLinkClocking = SystemContinuousPendingLinkClock()
    /// Bumped by each network change that dials the gateways that are down (`enqueueNetworkChange`,
    /// with the app in front): a dial that sees it change went on while the network changed, and
    /// may have failed on the old one.
    @ObservationIgnored var networkChanges: UInt64 = 0
    /// Preview forwards open on each gateway's SSH session, by gateway and host port.
    @ObservationIgnored private var previewForwards: [String: [UInt16: SshPreview]] = [:]
    @ObservationIgnored private var sidebarRefresh: [String: Task<Void, Never>] = [:]
    @ObservationIgnored private var projectRefresh: [String: Task<Void, Never>] = [:]
    @ObservationIgnored private var cronRefresh: [String: Task<Void, Never>] = [:]
    /// The `session.detach` of a closed session's last tab, until it is sent: a reopen waits for it,
    /// so the detach can never tear down the reopen's attachment.
    @ObservationIgnored private var pendingCloses: [SessionRef: (token: UUID, task: Task<Void, Never>)] = [:]
    /// Bumped by every open of a session's tab: an open superseded (closed and reopened) while it
    /// waited for a detach does not attach; only the newest does.
    @ObservationIgnored private var openGenerations: [SessionRef: Int] = [:]
    /// Live events of a session whose history is being read: its snapshot replaces the
    /// transcript, and the core already counted these, so they go on top of it (Android
    /// `ChatSession.openingEvents`, desktop `opening_events`). One read at a time, so an older
    /// snapshot never lands after a newer one: a read asked meanwhile goes after it (`rereads`).
    @ObservationIgnored private var openingEvents: [SessionRef: [SessionEvent]] = [:]
    @ObservationIgnored private var rereads: Set<SessionRef> = []
    /// Each open messaging conversation's sidebar row as of its last load
    /// (`reloadChangedMessagingChats`).
    @ObservationIgnored private(set) var messagingSeen: [SessionRef: MessagingMark] = [:]
    /// Telegram forum topic names from each gateway's Hermes settings (`topicNames`), by gateway
    /// and profile.
    private(set) var topicNames: [String: [String: [TopicName]]] = [:]
    /// The profiles whose topic names were asked for since their gateway last connected.
    @ObservationIgnored private var topicNamesAsked: Set<ProfileScope> = []
    /// Each profile's cron jobs (`askForCronJobs`), by gateway and profile name; a gateway is
    /// missing until one profile's jobs were read.
    var cronJobs: [String: [String: [CronJob]]] = [:]
    /// When each profile's cron jobs were last asked for since its gateway connected.
    @ObservationIgnored var cronJobsAsked: [ProfileScope: Date] = [:]
    /// Cron jobs an action is under way for (`CronJobEntry.id`): a run now lasts as long as the run.
    var cronJobsBusy: Set<String> = []
    /// Gateways whose `gateway.ready` said they broadcast change events (`change_events`), so the
    /// Cron Jobs timers are only backstops (`LiveSync`).
    private(set) var changeEvents: [String: Bool] = [:]
    /// Bumped on each `cron.changed` of a gateway: an open runs list re-reads (desktop's
    /// `$cronChangeTick`, `store/live-sync.ts`).
    private(set) var cronChangeTick: [String: Int] = [:]
    /// Bumped on each `pairing.changed` / `platforms.changed`: an open Settings -> Messaging
    /// re-reads that part (desktop's `$pairingChangeTick` / `$platformsChangeTick`).
    private(set) var pairingChangeTick: [String: Int] = [:]
    private(set) var platformsChangeTick: [String: Int] = [:]
    /// Pin / unread writes of this app not yet confirmed by a sidebar read (`FlagWrite`).
    @ObservationIgnored var flagWrites: [SessionRef: FlagWrite] = [:]
    /// Sudo / secret prompt sends in flight.
    var secureInputsBusy: Set<String> = []
    /// Approval answers sent from this app and not yet confirmed, by `ApprovalRequest.id`: the
    /// pressed button shows a ring; a failed send says so under the buttons with Retry.
    var approvalAnswers: [String: ApprovalAnswer] = [:]
    /// Clarify requests with a Submit or Skip RPC currently in flight, by `ClarifyRequest.id`.
    var clarifySubmitting: Set<String> = []
    /// Batch clarify per-question lock RPCs currently in flight (`"\(request.id)::\(questionId)"`).
    var clarifyLocking: Set<String> = []
    /// Each open chat's own "Show reasoning" (the session's `show_reasoning`, rule R14), once read.
    var chatShowsReasoning: [SessionRef: Bool] = [:]
    /// Archived Chats (`showArchivedChats`), by gateway and profile.
    var archivedChats: [ProfileScope: LoadState<[SessionSummary]>] = [:]
    var archivedChatsShown = false
    /// An archived chat waiting for the user to confirm its permanent deletion.
    var archivedDeletion: SessionTarget?
    /// Where an export or download is saved: the Files picker, set at launch; tests set a fake.
    @ObservationIgnored var fileSaver: (any FileSaving)? = FileSavers.platform()
    /// Images messages name, by gateway and path (`messageImage`), at most 64 MB of them.
    /// Files messages name that the gateway answered "not found" for, and those already asked
    /// about, by gateway and path (`messageFileIsGone`).
    @ObservationIgnored var messageFilesGone: Set<String> = []
    @ObservationIgnored var messageFilesChecked: Set<String> = []
    @ObservationIgnored var messageFileSizes: [String: Int] = [:]
    @ObservationIgnored let messageImages: NSCache<NSString, NSData> = {
        let cache = NSCache<NSString, NSData>()
        cache.totalCostLimit = 64 << 20
        return cache
    }()
    @ObservationIgnored var searchTask: Task<Void, Never>?
    @ObservationIgnored private(set) var didStart = false
    /// Set/incremented by `shutdown()` so late-completing awaits can never restart polls,
    /// refreshes, reconnects, or keep a late-connecting socket open.
    @ObservationIgnored private(set) var isShutDown = false
    @ObservationIgnored private(set) var lifecycleGeneration: UInt64 = 0

    func isLifecycleActive(_ generation: UInt64) -> Bool {
        !isShutDown && lifecycleGeneration == generation
    }
    @ObservationIgnored var notificationDeliverer: any NotificationDelivering
    @ObservationIgnored var activePromptNotifications: [String: (ref: SessionRef, requestId: String, executionGeneration: Int64?)] = [:]
    @ObservationIgnored var lastDockBadgeCount = 0
    @ObservationIgnored let localCache: LocalCacheStore

    /// `client` defaults to a real `HermesClient` over `manager`; `defaults` holds the workspace
    /// preferences.
    init(
        manager: MultiGatewayManager,
        client: (any GatewayClient)? = nil,
        defaults: UserDefaults = .standard,
        notifications: (any NotificationDelivering)? = nil,
        localCache: LocalCacheStore = LocalCacheStore(directory: nil),
        localDraftStore: LocalDraftStore = LocalDraftStore()
    ) {
        self.manager = manager
        self.client = client ?? HermesClient(manager: manager)
        self.defaults = defaults
        self.localCache = localCache
        self.localDraftStore = localDraftStore
        preferences = WorkspacePreferences.load(from: defaults)
        notificationPreferences = NotificationPreferences.load(from: defaults)
        hidesNousModels = defaults.bool(forKey: Self.hidesNousModelsKey)
        trustedLinkSites = (defaults.stringArray(forKey: Self.trustedLinkSitesKey) ?? []).sorted()
        notificationDeliverer = notifications ?? NotificationDeliverers.platform()
        gateways = manager.listGateways()
        for gateway in gateways {
            if let cachedSidebar = localCache.loadSidebar(gatewayId: gateway.id) {
                sidebar[gateway.id] = cachedSidebar
                if selectedProfiles[gateway.id] == nil {
                    selectedProfiles[gateway.id] = cachedSidebar.first(where: \.profile.isDefault)?.profile.name
                        ?? cachedSidebar.first?.profile.name ?? Self.defaultProfile
                }
            }
        }
        restoreI18nPreferences()
        loadPersistedDrafts()
        // Settings shows the stored relay choice from the start, not only once it is applied.
        groups.relayEnabled = defaults.bool(forKey: Self.botRelayDefaultsKey)

        notificationDeliverer.setActivationHandler { [weak self] target in
            switch target {
            case .chat(let ref): self?.openSessionFromNotification(ref)
            case .kanban(let route, let sceneId): _ = self?.launchOpenKanbanTask(route, sceneSessionId: sceneId)
            }
        }
        (notificationDeliverer as? any NoticePresentationAsking)?.setPresentationHandler { [weak self] target, identifier in
            switch target {
            case .chat(let ref): self?.noticePresentation(for: ref, identifier: identifier) ?? .banner
            case .kanban(let route, _): self?.kanbanNoticePresentation(for: route) ?? .banner
            }
        }
        self.client.setListener(listener: bridge)
        eventPump = Task { [weak self, events = bridge.events] in
            for await event in events {
                self?.apply(event)
            }
        }
    }

    /// Model backed by `Application Support/HermesNative/gateways.json`. With a `secretStore`,
    /// tokens, SSH keys and P2P device keys (`p2p-key/<id>`) live there instead of in the file (and
    /// built-in SSH and P2P pairing work). `p2pTransport` is the platform's P2P runtime (Bare Kit's
    /// worklet), handed to the core before any gateway connects. An unreadable registry is moved
    /// aside rather than blocking launch.
    static func makeDefault(secretStore: (any SecretStore)? = nil, p2pTransport: (any P2pTransport)? = nil) -> HermesAppModel {
        initLogging()
        let dir = configDirectory()
        let cache = LocalCacheStore(directory: LocalCacheStore.defaultDirectory())
        func open(_ path: String) throws -> MultiGatewayManager {
            guard let secretStore else { return try MultiGatewayManager(configDir: path) }
            return try MultiGatewayManager.withSecretStore(configDir: path, secretStore: secretStore)
        }
        let model: HermesAppModel
        do {
            model = HermesAppModel(manager: try open(dir.path), localCache: cache)
        } catch {
            let registry = dir.appendingPathComponent("gateways.json")
            let backup = dir.appendingPathComponent("gateways.json.corrupt-\(Int(Date().timeIntervalSince1970))")
            try? FileManager.default.moveItem(at: registry, to: backup)
            // A second failure means the directory itself is unusable; fall back to a temp dir.
            let manager = (try? open(dir.path))
                ?? (try! open(FileManager.default.temporaryDirectory.appendingPathComponent("HermesNative").path))
            model = HermesAppModel(manager: manager, localCache: cache)
            model.lastError = "Gateway settings could not be read (\(error.hermesMessage)). "
                + "The old file was moved to \(backup.lastPathComponent)."
        }
        if let p2pTransport { model.attachPlatformP2p(transport: p2pTransport) }
        return model
    }

    nonisolated static func configDirectory() -> URL {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? URL(fileURLWithPath: NSHomeDirectory(), isDirectory: true).appendingPathComponent("Library/Application Support")
        return base.appendingPathComponent("HermesNative", isDirectory: true)
    }

    /// Update a gateway's inline connection state from `HermesAppModel` extensions (`+P2p`).
    func setConnectionState(_ state: ConnectionState, for gatewayId: String, delayMs: UInt64? = nil) {
        let previous = connections[gatewayId]
        connections[gatewayId] = state
        // Both explicit dials and core redials finish here, before sidebar and roster reads.
        if state == .connected, previous != .connected, !openedByShare,
           let pending = deferredBotShare, pending.gatewayId == gatewayId, let id = deferredShareId {
            if resolvingBotShares.contains(id) {
                // A failed RPC on the old socket can finish after the new connection is up.
                deferredBotShare?.retryAfterOpen = true
            } else {
                resumePendingShare(store: pending.store)
            }
        }
        let inPhase: Bool = switch state {
        case .connecting, .reconnecting: true
        default: false
        }
        if inPhase {
            let wasInPhase: Bool = switch previous {
            case .connecting, .reconnecting: true
            default: false
            }
            if !wasInPhase || connectionPhaseStarts[gatewayId] == nil {
                connectionPhaseStarts[gatewayId] = now()
            }
            reconnectDelaysMs[gatewayId] = delayMs.flatMap { $0 > 0 ? $0 : nil }
        } else {
            connectionPhaseStarts[gatewayId] = nil
            reconnectDelaysMs[gatewayId] = nil
        }
        lookAtConnection(gatewayId)
    }

    func setNetworkOnline(_ online: Bool) {
        if isNetworkOnline != online {
            isNetworkOnline = online
            connectionPhaseStarts.keys.forEach(lookAtConnection)
        }
    }

    /// Have the connection rows of `gatewayId` look at the time now, and again at the next debounce
    /// threshold while it still connects.
    private func lookAtConnection(_ gatewayId: String) {
        connectionLookTasks.removeValue(forKey: gatewayId)?.cancel()
        guard !isShutDown, let start = connectionPhaseStarts[gatewayId] else {
            connectionLooks[gatewayId] = nil
            return
        }
        let instant = now()
        connectionLooks[gatewayId] = instant
        guard let wait = ConnectionDisplay.nextThresholdDelay(
            status: state(for: gatewayId).displayInput,
            isOnline: isNetworkOnline,
            elapsed: ConnectionDisplay.elapsed(since: start, at: instant),
            paused: isGatewayPaused(gatewayId)
        ) else { return }
        let ms = max(1, Int64((wait * 1000).rounded(.up)))
        connectionLookTasks[gatewayId] = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(ms))
            guard !Task.isCancelled else { return }
            self?.lookAtConnection(gatewayId)
        }
    }

    func isGatewayPaused(_ gatewayId: String) -> Bool { gateway(gatewayId)?.paused == true }
    func isGatewaySignedOutPassword(_ gatewayId: String) -> Bool { gateway(gatewayId)?.isSignedOutPassword == true }

    /// D9: reuse the focused (or most recently added) gateway's operator name, else blank.
    func defaultOperatorNameForNewGateway() -> String {
        ([activeGateway?.operatorName] + gateways.reversed().map { Optional($0.operatorName) })
            .compactMap { $0?.trimmingCharacters(in: .whitespacesAndNewlines) }
            .first { !$0.isEmpty } ?? ""
    }

    func connectionBanner(
        for gatewayId: String,
        isRunning: Bool = false,
        at instant: ContinuousClock.Instant? = nil,
        transport: ConnectionDisplay.TransportHint = .none
    ) -> ConnectionDisplay.Presentation {
        let status = state(for: gatewayId)
        let elapsed = ConnectionDisplay.elapsed(
            since: connectionPhaseStarts[gatewayId],
            at: instant ?? now()
        )
        return ConnectionDisplay.resolve(
            status: status.displayInput,
            isOnline: isNetworkOnline,
            elapsed: elapsed,
            delayMs: reconnectDelaysMs[gatewayId],
            isRunning: isRunning,
            transport: transport,
            paused: isGatewayPaused(gatewayId),
            needsSignIn: isGatewaySignedOutPassword(gatewayId)
        )
    }

    /// Order unpaused, signed-in gateways so the focused (`activeGateway`) connects first and the rest follow.
    func gatewaysOrderedForConnect() -> [GatewayConfig] {
        let eligible = gateways.filter { !$0.paused && !$0.isSignedOutPassword }
        guard let activeId = activeGateway?.id else { return eligible }
        return eligible.filter { $0.id == activeId } + eligible.filter { $0.id != activeId }
    }

    private static func isP2pSuspendedError(_ error: Error) -> Bool {
        if case HermesError.P2p(let kind, _) = error {
            return kind == .suspended
        }
        return false
    }

    /// Connect saved gateways on first appearance of the main window.
    /// Starts the focused gateway first with the rest right behind it (no cross-gateway wait),
    /// relying on the worklet's FIFO per-DHT queue when on randomized NAT.
    func start() async {
        guard !didStart, !isShutDown else { return }
        didStart = true
        // A first run (no gateway yet) asks in the permission onboarding instead, local network
        // first (`PermissionOnboardingPresenter`); there is nothing to notify about before a gateway.
        if !gateways.isEmpty {
            requestNotificationAuthorizationIfEnabled()
        }
        // The core's relay loop takes each gateway as it connects, so the stored choice applies
        // now rather than after the slowest (or an offline) gateway's dial.
        let relay = Task { await self.applyStoredBotRelay() }
        // Start every initial connect task synchronously before the first `await` so
        // `connectTasks[id]` is populated immediately once `didStart` becomes true (preventing
        // any concurrent network-change or foreground event from double-dialling at launch).
        let connects = gatewaysOrderedForConnect().map {
            startConnectTask(gatewayId: $0.id, automatic: true)
        }
        for task in connects {
            await task.value
        }
        await relay.value
    }

    // MARK: - Connection

    /// (Re)connect one gateway. Calls per gateway are serialised so a slow older attempt never
    /// replaces a newer socket. Once connected, the core redials dropped sockets (and SSH
    /// sessions) by itself.
    ///
    /// `interactive` only for a connect the owner started from the screen in front of them: an SSH
    /// gateway may then ask about its host key or key passphrase (`sshPrompts`). A background
    /// connect (launch, returning to the app) never asks; it fails with a message saying why. The
    /// one exception: for a short time after an SSH connect the owner started failed, a return to
    /// the app, or a network change in front, dials it as theirs (`askOnReturn`). Such a
    /// carried-over dial (`carriedOver`) that fails does not make that time longer.
    ///
    /// On a device, the first connect to a gateway on the local network brings up the Local Network
    /// alert, and iOS can refuse the connect before the owner taps Allow (Apple TN3179; the
    /// Simulator has no such alert). The alert makes the app inactive. A dial that failed before
    /// the app came back is dialled again by the return (`AngelosApp` calls `appDidBecomeActive`,
    /// which atomically marks the app active and calls `connectIdleGateways`).
    /// The return skips a gateway that is still dialling, so a dial that fails after the app came
    /// back during it is dialled again here, at once, unless a newer connect of that gateway is
    /// queued, or it is a P2P gateway whose runtime sleeps (the wake dials it). For SSH, a
    /// carried-over retry recomputes `interactive` from `askOnReturnWindow` (downgrading to a
    /// non-interactive background retry with empty answers once expired), and an owner-started
    /// dial's automatic retry runs as `carriedOver` so a second failure never extends the window.
    /// Host keys are never auto-accepted. Each new dial does this again only if the app comes back
    /// again during it, so "Don't Allow" ends it.
    ///
    /// A network change in front dials what is down the same way (`enqueueNetworkChange`) and
    /// skips a gateway still dialling, such as a LAN gateway dialled on cellular just before the
    /// phone joined the home Wi-Fi. So a dial that fails after a network change during it is also
    /// dialled again here, with the same rules. Each new dial does this again only if the app comes
    /// back, or the network changes, again during it.
    /// Whether a connect attempt for `gatewayId` is still the current generation (not cancelled,
    /// not shut down, not invalidated by disconnect/removal/update, and gateway still registered).
    private func isConnectAttemptCurrent(gatewayId: String, lifecycle: UInt64, generation: UInt64) -> Bool {
        !Task.isCancelled
            && isLifecycleActive(lifecycle)
            && connectGenerations[gatewayId, default: 0] == generation
            && gateway(gatewayId).map { !$0.paused } == true
    }

    /// Invalidate every in-flight and queued connect attempt for `gatewayId`: bumps its generation,
    /// clears the active task/token slots, and cancels every active task for that gateway.
    private func invalidateConnectAttempts(for gatewayId: String) {
        connectGenerations[gatewayId, default: 0] &+= 1
        connectTasks[gatewayId] = nil
        connectTokens[gatewayId] = nil
        queuedAutomaticConnects[gatewayId] = nil
        activeConnectTasks[gatewayId]?.values.forEach { $0.cancel() }
    }

    /// Cancel and unlink every queued (not-yet-started) automatic connect attempt when the network
    /// path becomes `.unsatisfied`, restoring any still-running non-cancelled predecessor slot so
    /// in-flight dials remain serialized and the next online transition never loses a redial.
    func cancelQueuedAutomaticConnects() {
        let queued = queuedAutomaticConnects
        queuedAutomaticConnects.removeAll()
        for (gatewayId, entries) in queued {
            let cancelledTokens = Set(entries.keys)
            for entry in entries.values {
                entry.task.cancel()
            }
            if let currentToken = connectTokens[gatewayId], cancelledTokens.contains(currentToken) {
                var cursor: UUID? = currentToken
                var restoredToken: UUID?
                var restoredTask: Task<Void, Never>?
                while let token = cursor, let entry = entries[token] {
                    let prevToken = entry.previousToken
                    if let prevToken, !cancelledTokens.contains(prevToken),
                       let liveTask = activeConnectTasks[gatewayId]?[prevToken] {
                        restoredToken = prevToken
                        restoredTask = liveTask
                        break
                    }
                    cursor = prevToken
                }
                connectTokens[gatewayId] = restoredToken
                connectTasks[gatewayId] = restoredTask
            }
        }
    }

    /// Whether `gatewayId` is still inside its `askOnReturnWindow`, pruning an expired entry.
    private func isAskOnReturnActive(gatewayId: String) -> Bool {
        guard askOnReturnWindow > .zero, let started = askOnReturn[gatewayId] else {
            askOnReturn[gatewayId] = nil
            return false
        }
        if now() - started <= askOnReturnWindow {
            return true
        }
        askOnReturn[gatewayId] = nil
        return false
    }

    /// Whether an automatic dial queued at `offlineEpoch` is still permitted to start.
    /// Owner-initiated connects (`automatic == false`) are never blocked by the offline flag.
    private func isAutomaticDialAllowed(automatic: Bool, offlineEpoch: UInt64) -> Bool {
        !automatic || (p2pTasks.networkAllowsAutomaticRedial && p2pTasks.networkOfflineEpoch == offlineEpoch)
    }

    @discardableResult
    func startConnectTask(
        gatewayId: String,
        interactive: Bool = false,
        answers: SshAnswers = SshAnswers(),
        carriedOver: Bool = false,
        automatic: Bool = false
    ) -> Task<Void, Never> {
        guard !isShutDown, !isGatewayPaused(gatewayId) else { return Task {} }
        if automatic && (!p2pTasks.networkAllowsAutomaticRedial || isGatewaySignedOutPassword(gatewayId)) { return Task {} }
        if automatic && state(for: gatewayId) == .connected { return Task {} }
        let lifecycle = lifecycleGeneration
        let generation = connectGenerations[gatewayId, default: 0]
        let offlineEpoch = p2pTasks.networkOfflineEpoch
        let token = UUID()
        let previousToken = connectTokens[gatewayId]
        let previous = connectTasks[gatewayId]
        let task = Task { [weak self] in
            defer {
                if let self {
                    self.queuedAutomaticConnects[gatewayId]?[token] = nil
                    if self.queuedAutomaticConnects[gatewayId]?.isEmpty == true {
                        self.queuedAutomaticConnects[gatewayId] = nil
                    }
                    if self.connectTokens[gatewayId] == token {
                        self.connectTokens[gatewayId] = nil
                        self.connectTasks[gatewayId] = nil
                    }
                    self.activeConnectTasks[gatewayId]?[token] = nil
                    if self.activeConnectTasks[gatewayId]?.isEmpty == true {
                        self.activeConnectTasks[gatewayId] = nil
                    }
                }
            }
            // Always wait for the predecessor first, even if this attempt is about to be
            // dropped: a cancelled automatic attempt must not let a later owner dial overtake
            // an unfinished older dial (whose late failure would overwrite the newer success).
            await previous?.value
            guard let self,
                  self.isConnectAttemptCurrent(gatewayId: gatewayId, lifecycle: lifecycle, generation: generation),
                  self.isAutomaticDialAllowed(automatic: automatic, offlineEpoch: offlineEpoch)
            else { return }
            if automatic {
                self.queuedAutomaticConnects[gatewayId]?[token] = nil
                if self.queuedAutomaticConnects[gatewayId]?.isEmpty == true {
                    self.queuedAutomaticConnects[gatewayId] = nil
                }
                if self.state(for: gatewayId) == .connected { return }
            }
            let activations = self.appActivations
            let changes = self.networkChanges
            guard let error = await self.performConnect(
                gatewayId: gatewayId, interactive: interactive, answers: answers, carriedOver: carriedOver,
                automatic: automatic, lifecycle: lifecycle, generation: generation, offlineEpoch: offlineEpoch
            ),
                  self.isConnectAttemptCurrent(gatewayId: gatewayId, lifecycle: lifecycle, generation: generation),
                  let gateway = self.gateway(gatewayId)
            else { return }
            if gateway.credential == .password { self.reloadGateways() }

            if interactive && !carriedOver && gateway.isSSH {
                self.askOnReturn[gatewayId] = self.now()
            }

            // Immediate retry when the app returned to foreground or network changed mid-dial.
            if self.isAppActive,
               self.p2pTasks.networkAllowsAutomaticRedial,
               self.appActivations != activations || self.networkChanges != changes,
               self.connectTokens[gatewayId] == token,
               !(gateway.isP2P && !self.p2pTasks.awake),
               !self.isGatewaySignedOutPassword(gatewayId) {
                let retryInteractive: Bool
                let retryCarriedOver: Bool
                if gateway.isSSH {
                    if carriedOver {
                        let inWindow = self.isAskOnReturnActive(gatewayId: gatewayId)
                        retryInteractive = inWindow
                        retryCarriedOver = inWindow
                    } else if interactive {
                        // `askOnReturn` already started on this failure; mark the automatic retry
                        // as carried-over so a second failure cannot extend the window.
                        retryInteractive = true
                        retryCarriedOver = true
                    } else {
                        retryInteractive = false
                        retryCarriedOver = false
                    }
                } else {
                    retryInteractive = interactive
                    retryCarriedOver = carriedOver
                }
                let retryAnswers = retryInteractive ? answers : SshAnswers()
                self.setConnectionState(.reconnecting(attempt: 1, message: ""), for: gatewayId)
                self.startConnectTask(
                    gatewayId: gatewayId, interactive: retryInteractive, answers: retryAnswers,
                    carriedOver: retryCarriedOver, automatic: true
                )
                return
            }

            guard !(automatic && self.state(for: gatewayId) == .connected) else { return }
            self.sshPrompts[gatewayId] = nil
            self.stopVoiceOnDisconnect(gatewayId: gatewayId)
            self.setConnectionState(.failed(message: error.hermesMessage), for: gatewayId)
        }
        connectTokens[gatewayId] = token
        connectTasks[gatewayId] = task
        activeConnectTasks[gatewayId, default: [:]][token] = task
        if automatic {
            queuedAutomaticConnects[gatewayId, default: [:]][token] = QueuedAutomaticConnect(
                task: task, previousToken: previousToken, previousTask: previous
            )
        }
        connectQueueObserverForTesting?((gatewayId, token))
        return task
    }

    func connect(gatewayId: String, interactive: Bool = false, answers: SshAnswers = SshAnswers()) async {
        await startConnectTask(gatewayId: gatewayId, interactive: interactive, answers: answers).value
    }

    /// Kept for menus: reconnect the focused gateway (or open Sign in when signed out).
    func reconnect() async {
        guard let gateway = activeGateway, !gateway.paused else { return }
        if gateway.isSignedOutPassword {
            presentGatewayEditor(.edit(gatewayId: gateway.id))
            return
        }
        await connect(gatewayId: gateway.id, interactive: true)
    }

    /// Single owner entry point for `AngelosApp`'s `scenePhase == .active` transition: marks the
    /// app active, bumps `appActivations` (for in-flight dials), and dials idle/failed gateways in
    /// the same main-actor turn so an in-flight dial can never fail in a gap between two observers
    /// and drop the Local Network alert redial. Before `start()` has run (`!didStart`), only updates
    /// the active flag so launch does not double-dial saved gateways.
    func appDidBecomeActive() {
        setAppActive(true)
        if didStart {
            connectIdleGateways()
        }
    }

    /// The app came back to the screen, or the network changed with the app in front
    /// (`enqueueNetworkChange`): dial every gateway that is down and not waiting on the owner.
    /// Ones already connecting, queued to connect, or connected are left alone. A P2P
    /// gateway waits while its runtime sleeps or wakes: `enqueueAppForeground` dials it once the
    /// DHT is back. An SSH gateway whose connect the owner started failed a short time ago
    /// (`askOnReturn`) is dialled as the owner's connect, so it may ask. Never dials while the
    /// device's network path is `.unsatisfied`.
    func connectIdleGateways(retrying: Set<String> = []) {
        guard !isShutDown, p2pTasks.networkAllowsAutomaticRedial else { return }
        let current = now()
        if askOnReturnWindow > .zero {
            askOnReturn = askOnReturn.filter { current - $0.value <= askOnReturnWindow }
        } else {
            askOnReturn.removeAll()
        }
        for gateway in gatewaysOrderedForConnect() where sshPrompts[gateway.id] == nil && connectTasks[gateway.id] == nil {
            if gateway.isP2P && !p2pTasks.awake { continue }
            let shouldDial: Bool
            switch state(for: gateway.id) {
            case .disconnected, .failed:
                shouldDial = true
            case .reconnecting where retrying.contains(gateway.id):
                shouldDial = true
            default:
                shouldDial = false
            }
            if shouldDial {
                let carried = askOnReturn[gateway.id] != nil
                startConnectTask(
                    gatewayId: gateway.id, interactive: carried, carriedOver: carried, automatic: true
                )
            }
        }
    }

    private func performConnect(
        gatewayId: String,
        interactive: Bool,
        answers: SshAnswers,
        carriedOver: Bool,
        automatic: Bool,
        lifecycle: UInt64,
        generation: UInt64,
        offlineEpoch: UInt64
    ) async -> Error? {
        guard isConnectAttemptCurrent(gatewayId: gatewayId, lifecycle: lifecycle, generation: generation),
              isAutomaticDialAllowed(automatic: automatic, offlineEpoch: offlineEpoch),
              let gateway = gateway(gatewayId)
        else { return nil }
        if automatic && state(for: gatewayId) == .connected {
            return nil
        }
        if automatic && gateway.isP2P, case .reconnecting = state(for: gatewayId) {
            // Keep quiet "Reconnecting…" instead of flickering back to "Connecting…".
        } else {
            setConnectionState(.connecting, for: gatewayId)
        }
        do {
            if gateway.isSSH {
                let outcome = try await client.connectSsh(gatewayId: gatewayId, answers: answers)
                guard isConnectAttemptCurrent(gatewayId: gatewayId, lifecycle: lifecycle, generation: generation) else {
                    if connectTasks[gatewayId] == nil && connections[gatewayId] != .connected {
                        client.disconnect(gatewayId: gatewayId)
                    }
                    return nil
                }
                askOnReturn[gatewayId] = nil
                if let question = Self.sshQuestion(outcome) {
                    if interactive { sshPrompts[gatewayId] = question.prompt }
                    setConnectionState(.failed(message: question.message), for: gatewayId)
                    return nil
                }
            } else {
                try await client.connect(gatewayId: gatewayId)
                guard isConnectAttemptCurrent(gatewayId: gatewayId, lifecycle: lifecycle, generation: generation) else {
                    if connectTasks[gatewayId] == nil && connections[gatewayId] != .connected {
                        client.disconnect(gatewayId: gatewayId)
                    }
                    return nil
                }
            }
            sshPrompts[gatewayId] = nil
            setConnectionState(.connected, for: gatewayId)
            // A pairing whose answer was lost is confirmed by this connect, and a previously
            // unreadable secret store has now recovered: refresh the list so the state clears.
            if gateway.p2pPending || self.gateway(gatewayId)?.tokenUnreadableReason != nil { reloadGateways() }
            await didConnect(gatewayId: gatewayId, lifecycle: lifecycle, generation: generation)
            return nil
        } catch {
            guard isConnectAttemptCurrent(gatewayId: gatewayId, lifecycle: lifecycle, generation: generation) else {
                return nil
            }
            if automatic && state(for: gatewayId) == .connected {
                return nil
            }
            if gateway.isP2P && (!p2pTasks.awake || p2pTasks.suspended || Self.isP2pSuspendedError(error)) {
                setConnectionState(.reconnecting(attempt: 0, message: ""), for: gatewayId)
                return nil
            }
            return error
        }
    }

    /// The question an SSH connect's outcome asks, and the failure shown until it is answered
    /// (the core's own words for a background redial). `nil` once connected.
    static func sshQuestion(_ outcome: SshConnectOutcome) -> (prompt: SshPrompt, message: String)? {
        switch outcome {
        case .connected:
            return nil
        case let .hostKeyUnknown(algorithm, fingerprint):
            return (.hostKeyUnknown(algorithm: algorithm, fingerprint: fingerprint),
             "The SSH host key needs explicit verification. Reconnect to review it.")
        case let .hostKeyChanged(algorithm, fingerprint):
            return (.hostKeyChanged(algorithm: algorithm, fingerprint: fingerprint),
             "The SSH host key changed. Reconnect to review it.")
        case let .passphraseRequired(keyId):
            return (.passphraseRequired(keyId: keyId, incorrect: false),
             "The SSH key needs its passphrase. Reconnect to unlock it.")
        case let .passphraseIncorrect(keyId):
            return (.passphraseRequired(keyId: keyId, incorrect: true),
             "The SSH key's passphrase was incorrect. Reconnect to unlock it.")
        }
    }

    /// Trust a new host key, or give the key's passphrase, and connect again at once.
    func answerSshPrompt(gatewayId: String, answers: SshAnswers) async {
        await connect(gatewayId: gatewayId, interactive: true, answers: answers)
    }

    /// The owner closed an SSH question without answering. The gateway stays failed, with a
    /// message saying how to come back to it.
    func cancelSshPrompt(gatewayId: String) {
        sshPrompts[gatewayId] = nil
    }

    /// A changed host key has no accept: forget the old key, then connect and review the new one.
    func forgetSshHostKeyAndReconnect(gatewayId: String) async {
        guard let gateway = gateway(gatewayId), let host = gateway.sshHost, !host.isEmpty else { return }
        do {
            try client.forgetSshHostKey(host: host, port: gateway.sshPort ?? 22)
        } catch {
            sshPrompts[gatewayId] = nil
            setConnectionState(.failed(message: error.hermesMessage), for: gatewayId)
            return
        }
        await connect(gatewayId: gatewayId, interactive: true)
    }

    /// A new Ed25519 key in the secret store; its id goes in the gateway's `sshKeyId`.
    func generateSshKey() throws -> SshKey {
        try client.generateSshKey()
    }

    /// Store an OpenSSH or PEM private key. `passphrase` only checks an encrypted key; it is not
    /// saved (the connect asks for it, and may save it then).
    func importSshKey(data: Data, passphrase: String?) async throws -> SshKey {
        try await client.importSshKey(data: data, passphrase: passphrase)
    }

    /// Whether `importSshKey` failed because the private key is encrypted and needs its passphrase.
    static func sshKeyImportNeedsPassphrase(_ error: Error) -> Bool {
        guard case HermesError.InvalidConfig(let message) = error else { return false }
        return message.localizedCaseInsensitiveContains("passphrase")
    }

    /// Remove a stored private key and any passphrase saved for it.
    func deleteSshKey(keyId: String) throws {
        try client.deleteSshKey(keyId: keyId)
    }

    private func deleteSshKeyIfUnreferenced(_ keyId: String?) {
        guard let keyId, !keyId.isEmpty else { return }
        guard !gateways.contains(where: { $0.sshKeyId == keyId }) else { return }
        try? deleteSshKey(keyId: keyId)
    }

    /// A local port forwarded to `remotePort` on `gatewayId`'s host loopback, for a preview.
    func forwardPreviewPort(gatewayId: String, remotePort: UInt16) async throws -> UInt16 {
        guard !isShutDown else { throw CancellationError() }
        let lifecycle = lifecycleGeneration
        if let previewForwarder { return try await previewForwarder(gatewayId, remotePort) }
        if let open = previewForwards[gatewayId]?[remotePort] { return open.localPort }
        let preview = try await client.forwardPreview(gatewayId: gatewayId, remotePort: remotePort)
        guard isLifecycleActive(lifecycle),
              gateway(gatewayId) != nil,
              isGatewayLiveForPreview(gatewayId) else {
            Task { [client] in await client.releasePreview(gatewayId: gatewayId, preview: preview) }
            throw CancellationError()
        }
        if let existing = previewForwards[gatewayId]?[remotePort] {
            if existing.leaseId != preview.leaseId {
                Task { [client] in await client.releasePreview(gatewayId: gatewayId, preview: preview) }
            }
            return existing.localPort
        }
        previewForwards[gatewayId, default: [:]][remotePort] = preview
        return preview.localPort
    }

    /// No preview tab shows `remotePort` on `gatewayId` any more: close its forward.
    func releasePreviewPort(gatewayId: String, remotePort: UInt16) {
        if let previewForwardReleaser { return previewForwardReleaser(gatewayId, remotePort) }
        guard let preview = previewForwards[gatewayId]?.removeValue(forKey: remotePort) else { return }
        Task { [client] in await client.releasePreview(gatewayId: gatewayId, preview: preview) }
    }

    /// The gateway's connection went down: its preview forwards went with it.
    private func dropPreviewForwards(_ gatewayId: String) {
        _ = previewForwards.removeValue(forKey: gatewayId)
        onPreviewGatewayInactive(gatewayId)
    }

    /// Real P2P suspension after background grace (`client.p2pSuspend()`): core has retired all
    /// P2P preview listeners, so clear cached P2P leases and reset forwarded tabs to re-acquire
    /// once the app returns to foreground and the gateway is live.
    func dropP2pPreviewForwardsForSuspend() {
        let p2pIds = Set(gateways.filter(\.isP2P).map(\.id))
        guard !p2pIds.isEmpty else { return }
        for id in p2pIds {
            _ = previewForwards.removeValue(forKey: id)
        }
        onPreviewP2pSuspended(gatewayIds: p2pIds)
    }

    private func teardownGatewayConnection(_ gatewayId: String, disconnectCore: Bool) {
        invalidateConnectAttempts(for: gatewayId)
        stopVoiceOnDisconnect(gatewayId: gatewayId)
        resetStarmapOnDisconnect(gatewayId: gatewayId)
        resetPetOnDisconnect(gatewayId: gatewayId)
        resetI18nOnDisconnect(gatewayId: gatewayId)
        if disconnectCore {
            client.disconnect(gatewayId: gatewayId)
        }
        dropPreviewForwards(gatewayId)
        sshPrompts[gatewayId] = nil
        askOnReturn[gatewayId] = nil
        setConnectionState(.disconnected, for: gatewayId)
        onKanbanGatewayInactive(gatewayId)
        for ref in sessions.keys where ref.gatewayId == gatewayId {
            sessions[ref]?.abandonTurn(note: nil)
        }
    }

    func disconnect(gatewayId: String) {
        teardownGatewayConnection(gatewayId, disconnectCore: true)
    }

    /// The Pet (spritesheet, its 30 s poll, its beats) and the gateway's language packs came with the
    /// Mac model; the iOS app shows neither, so on iOS a connect fetches neither. The model tests
    /// (Linux) keep exercising them.
    #if os(iOS)
    static let syncsPetAndLanguagePacks = false
    #else
    static let syncsPetAndLanguagePacks = true
    #endif

    /// App quit: cancel feature tasks and polls, close every socket, and end the P2P runtime.
    func shutdown() {
        isShutDown = true
        retryDrafts.removeAll()
        deferredShareId = nil
        lifecycleGeneration &+= 1
        // Cancel connection, sidebar, search, rail and pending-close tasks before closing sockets.
        eventPump?.cancel()
        eventPump = nil
        for id in Set(connectGenerations.keys).union(connectTasks.keys).union(activeConnectTasks.keys) {
            connectGenerations[id, default: 0] &+= 1
        }
        connectTasks.values.forEach { $0.cancel() }
        connectTasks.removeAll()
        connectTokens.removeAll()
        queuedAutomaticConnects.removeAll()
        activeConnectTasks.values.flatMap(\.values).forEach { $0.cancel() }
        connectQueueObserverForTesting?(nil)
        askOnReturn.removeAll()
        sidebarRefresh.values.forEach { $0.cancel() }
        sidebarRefresh.removeAll()
        projectRefresh.values.forEach { $0.cancel() }
        projectRefresh.removeAll()
        cronRefresh.values.forEach { $0.cancel() }
        cronRefresh.removeAll()
        pendingCloses.values.forEach { $0.task.cancel() }
        pendingCloses.removeAll()
        openGenerations.removeAll()
        connectionLookTasks.values.forEach { $0.cancel() }
        connectionLookTasks.removeAll()
        searchTask?.cancel()
        searchTask = nil
        railRefreshTasks.values.forEach { $0.cancel() }
        railRefreshTasks.removeAll()
        stopAllWorkspaceActivityPollers()
        shutdownPreview()

        // Feature polls (Capabilities, Settings/Admin, Groups, Bots, Ops) stop, and secret drafts
        // go, before the connections do.
        closeCapabilities()
        adminPaneLeft()
        adminTasks.cronLivePoll?.cancel()
        adminTasks.cronLivePoll = nil
        adminTasks.cronLivePollToken = nil
        settingsTasks.generation &+= 1
        settingsTasks.relayPollTask?.cancel()
        settingsTasks.relayPollTask = nil
        settingsTasks.telegramOnboardingPollTask?.cancel()
        settingsTasks.telegramOnboardingPollTask = nil
        settingsTasks.telegramSetupToken = nil
        settingsTasks.billingPollTask?.cancel()
        settingsTasks.billingPollTask = nil

        shutdownGroups()
        shutdownBots()
        shutdownKanban()
        opsTasks.ccGeneration &+= 1
        opsTasks.importGeneration &+= 1
        opsTasks.previewGeneration &+= 1

        shutdownVoice()
        resetStarmapOnDisconnect()
        resetPetOnDisconnect()
        resetI18nOnDisconnect()
        hudTasks.cancelAll()
        runAllModalTeardowns()
        clearNotificationsOnShutdown()
        closeAllScreens()
        cancelPendingP2pLinkExpiryTimer()
        p2pTasks.redeemAttempt &+= 1
        p2pTasks.sequence &+= 1
        p2pTasks.networkChangeSequence &+= 1
        p2pTasks.redeem?.cancel()
        p2pTasks.redeem = nil
        p2pTasks.lifecycleChain?.cancel()
        p2pTasks.lifecycleChain = nil
        p2pTasks.networkChain?.cancel()
        p2pTasks.networkChain = nil
        p2pTasks.liveOwners.removeAll()
        p2pTasks.pendingLinks.removeAll()
        p2pTasks.consumedLinkTokens.removeAll()
        p2pTasks.consumedLinkInvites.removeAll()
        p2pTasks.confirmingInvites.removeAll()
        p2pRedeemOwner = nil
        p2pRedeemState = .idle
        for id in Array(connections.keys) {
            setConnectionState(.disconnected, for: id)
        }
        sshPrompts.removeAll()
        windowModals.removeAll()
        closedModalWindows.removeAll()
        closedModalWindowOrder.removeAll()
        pendingRegistrationModals.removeAll()
        windowActivationOrder.removeAll()
        nextModalSequence = 0
        loadingSidebar.removeAll()
        client.disconnectAll()
        client.shutdownP2p()
    }

    /// After a (re)connect: refresh the sidebar and the composer's command list, and resync any
    /// open session whose replay window was lost.
    private func didConnect(gatewayId: String, lifecycle: UInt64? = nil, generation: UInt64? = nil) async {
        let lifecycle = lifecycle ?? lifecycleGeneration
        let generation = generation ?? connectGenerations[gatewayId, default: 0]
        guard isConnectAttemptCurrent(gatewayId: gatewayId, lifecycle: lifecycle, generation: generation) else { return }
        topicNamesAsked = topicNamesAsked.filter { $0.gatewayId != gatewayId }
        cronJobsAsked = cronJobsAsked.filter { $0.key.gatewayId != gatewayId }
        await refreshSidebar(gatewayId: gatewayId)
        guard isConnectAttemptCurrent(gatewayId: gatewayId, lifecycle: lifecycle, generation: generation) else { return }
        drainPendingCapabilityRefreshes(for: gatewayId)
        Task { await loadCommands(gatewayId: gatewayId) }
        // The composer's `@bot` completion reads the roster, so it is read on every gateway open,
        // Bots pane shown or not (desktop `primeRoster` on gateway open, `plugin.tsx:375-385`).
        Task { await refreshBotRoster(gatewayId: gatewayId) }
        // A reconnect loses every push sent while the socket was down: re-read now.
        Task { await refreshGroupRooms(gatewayId: gatewayId) }
        if let open = groups.open, open.gatewayId == gatewayId { Task { await readGroupRoom(open) } }
        if preferences.sidebarGrouping == .project || preferences.sidebarMode == .projects { scheduleProjectRefresh(gatewayId) }
        screensGatewayConnected(gatewayId)
        onPreviewGatewayConnected(gatewayId)
        onKanbanGatewayConnected(gatewayId)
        if Self.syncsPetAndLanguagePacks {
            Task {
                await refreshActivePet()
                guard isLifecycleActive(lifecycle) else { return }
                startPetPollingIfNeeded()
            }
            if i18n.syncedGatewayId == nil || i18n.syncedGatewayId == gatewayId {
                Task { await syncLanguagePacks(gatewayId: gatewayId) }
            }
        }
        if voice.optedIn, voice.wakeGatewayId == gatewayId {
            voiceTasks.wakeStatusTask?.cancel()
            voiceTasks.wakeStatusTask = Task { await armWakeWordIfOptedIn(gatewayId: gatewayId) }
        }
        for (ref, state) in sessions where ref.gatewayId == gatewayId && state.needsResync {
            guard isConnectAttemptCurrent(gatewayId: gatewayId, lifecycle: lifecycle, generation: generation) else { return }
            await resync(ref)
        }
    }

    // MARK: - Gateways

    func reloadGateways() {
        gateways = manager.listGateways()
    }

    func addGateway(_ config: GatewayConfig) throws {
        try manager.addGateway(config: config)
        reloadGateways()
        if !config.paused && !isGatewaySignedOutPassword(config.id) {
            _ = startConnectTask(gatewayId: config.id, interactive: true)
        }
    }

    func updateGateway(_ config: GatewayConfig) throws {
        let before = gateway(config.id)
        try manager.updateGateway(config: config)
        reloadGateways()
        if let oldKeyId = before?.sshKeyId, oldKeyId != config.sshKeyId {
            deleteSshKeyIfUnreferenced(oldKeyId)
        }
        // Connection settings or the token changed: reconnect that gateway (its sessions stay
        // open). The registry never lists a stored token, so a new one only shows in `config`.
        // Start the replacement connect synchronously right after `disconnect` so an invalidated
        // in-flight attempt can never redial or replay stale `SshAnswers` in a gap.
        let newToken = !(config.authToken ?? "").isEmpty
        if let after = gateway(config.id), newToken || before.map({ !Self.sameConnection($0, after) }) ?? true {
            disconnect(gatewayId: config.id)
            if !after.paused && !after.isSignedOutPassword {
                _ = startConnectTask(gatewayId: config.id, interactive: true)
            }
        }
    }

    private func isIdleConnectionState(_ id: String) -> Bool {
        switch state(for: id) {
        case .disconnected, .failed: true
        case .connected, .connecting, .reconnecting: false
        }
    }

    private func cancelGatewayRefreshes(_ id: String) {
        sidebarRefresh.removeValue(forKey: id)?.cancel()
        projectRefresh.removeValue(forKey: id)?.cancel()
        cronRefresh.removeValue(forKey: id)?.cancel()
    }

    /// Pause or resume connections to one gateway via the dedicated core setter (D1/D2/D5).
    /// Cached sessions and local history stay intact; pausing stops all polls/dials and
    /// withdraws pending notifications, while resuming starts one idempotent connect.
    @discardableResult
    func setGatewayPaused(id: String, paused: Bool) throws -> GatewayConfig {
        let wasPaused = isGatewayPaused(id)
        let updated = try client.setGatewayPaused(gatewayId: id, paused: paused)
        reloadGateways()
        if paused {
            cancelGatewayRefreshes(id)
            stopWorkspaceActivityPollers(gatewayId: id)
            teardownGatewayConnection(id, disconnectCore: false)
            withdrawNotifications(gatewayId: id)
        } else if wasPaused && !isGatewaySignedOutPassword(id) && connectTasks[id] == nil && isIdleConnectionState(id) {
            _ = startConnectTask(gatewayId: id, interactive: true)
        }
        return updated
    }

    func toggleGatewayPaused(id: String, paused: Bool) {
        do {
            _ = try setGatewayPaused(id: id, paused: paused)
        } catch {
            lastError = error.hermesMessage
        }
    }

    /// Forget a gateway's stored token; it reconnects without one.
    func clearGatewayToken(id: String) throws {
        try manager.clearGatewayToken(id: id)
        reloadGateways()
        disconnect(gatewayId: id)
        if !isGatewayPaused(id) {
            _ = startConnectTask(gatewayId: id, interactive: true)
        }
    }

    /// In-app PKCE password sign-in (D9): saves only on success, then reloads and force-reconnects.
    @discardableResult
    func signInGateway(_ config: GatewayConfig, username: String, password: String) async throws -> GatewayConfig {
        let beforeKeyId = gateway(config.id)?.sshKeyId
        let saved = try await client.signInGateway(gateway: config, username: username, password: password)
        guard !isShutDown else { return saved }
        reloadGateways()
        if let beforeKeyId, beforeKeyId != saved.sshKeyId { deleteSshKeyIfUnreferenced(beforeKeyId) }
        disconnect(gatewayId: saved.id)
        if !saved.paused { _ = startConnectTask(gatewayId: saved.id, interactive: true) }
        return saved
    }

    /// Local sign-out (D11): disconnects, deletes the stored password session, keeps config; no auto-redial.
    func signOutGateway(id: String) async throws {
        do { try await client.signOutGateway(gatewayId: id) } catch {
            if !isShutDown { reloadGateways() }
            throw error
        }
        guard !isShutDown else { return }
        reloadGateways()
        teardownGatewayConnection(id, disconnectCore: false)
    }

    func removeGateway(id: String) throws {
        let removedKeyId = gateway(id)?.sshKeyId
        do {
            try manager.removeGateway(id: id)
        } catch {
            // Core keeps the gateway registered if secret-store deletion fails (e.g. locked
            // Keychain -> `HermesError.Storage`). Refresh the gateway list so it stays visible
            // and leave its runtime state intact so the user can see the error and retry.
            reloadGateways()
            throw error
        }
        reloadGateways()
        // A dial or a sidebar refresh still on its way must not bring the gateway's state back.
        invalidateConnectAttempts(for: id)
        if deferredBotShare?.gatewayId == id { deferredShareId = nil }
        cancelGatewayRefreshes(id)
        openGenerations = openGenerations.filter { $0.key.gatewayId != id }
        retryDrafts = retryDrafts.filter { $0.key.gatewayId != id }
        // Purge the removed gateway's tabs, sessions, modals, and groups BEFORE
        // `disconnect(gatewayId:)` clears `sshPrompts[id]`.
        let removedTabIds = Set(tabs.filter { $0.gatewayId == id }.map(\.id))
        if let pendingShow = chatToShow, removedTabIds.contains(pendingShow) {
            chatToShow = nil
        }
        if (voice.transcribingTabId.map { removedTabIds.contains($0) } == true)
            || voice.transcribingClipKey?.gatewayId == id {
            voiceTasks.activeTranscriptionToken = nil
            voice.transcribing = false
            voice.transcribingTabId = nil
            voice.transcribingClipKey = nil
        }
        forgetGroups(gatewayId: id)
        for tab in tabs where tab.gatewayId == id {
            attachments[tab.id] = nil
            drafts[tab.id] = nil
            shareLandedTabs.remove(tab.id)
            shareFailures[tab.id] = nil
            inFlightSessionCreates.removeValue(forKey: tab.id)?.cancel()
        }
        removeDrafts(forGateway: id, removedTabIds: removedTabIds)
        dropPendingDictationClips(gatewayId: id)
        tabs.removeAll { $0.gatewayId == id }
        sessions = sessions.filter { $0.key.gatewayId != id }
        contextBreakdowns = contextBreakdowns.filter { $0.key.gatewayId != id }
        if selectedTab == nil {
            // The primary pane's tab went: the split one (when it stayed) takes its place, as in
            // `closeTab`, so no split is left pointing at a removed tab.
            let split = splitTab?.id
            splitTabId = nil
            select(split ?? tabs.last?.id)
        } else if splitTab == nil {
            closeSplit()
        }
        // Settings and a Bot Screen pinned to the removed gateway let go of it (Capabilities
        // moves its own scope on to another gateway when the list changes).
        if settings.scope?.gatewayId == id {
            selectSettingsScope(nil)
        }
        purgeModals(gatewayId: id)
        let affectedCoverWindows = windowModals.keys.sorted().filter {
            windowModals[$0]?.presentedScreenCover?.key.gatewayId == id
        }
        for win in affectedCoverWindows {
            beginScreenCoverDismissal(window: win, clearQueuedCover: false)
        }
        if affectedCoverWindows.isEmpty, groups.presentedScreenCover?.key.gatewayId == id {
            groups.presentedScreenCover = nil
            groups.screenCoverVisible = false
            groups.visibleScreenCoverToken = nil
        }
        sidebar[id] = nil
        loadingSidebar.remove(id)
        topicNames[id] = nil
        topicNamesAsked = topicNamesAsked.filter { $0.gatewayId != id }
        cronJobs[id] = nil
        cronJobsAsked = cronJobsAsked.filter { $0.key.gatewayId != id }
        commands[id] = nil
        modelOptions[id] = nil
        localCache.removeGateway(id)
        forgetBots(gatewayId: id)
        forgetKanban(gatewayId: id)
        searchResults[id] = nil
        projectTrees = projectTrees.filter { $0.key.gatewayId != id }
        PendingShareStore().purge(gatewayId: id)
        syncShareDestinationSnapshot()
        storedProjects = storedProjects.filter { $0.key.gatewayId != id }
        projectLists = projectLists.filter { $0.key.scope.gatewayId != id }
        shownProjects = shownProjects.filter { $0.scope.gatewayId != id }
        repoSuggestions = repoSuggestions.filter { $0.key.gatewayId != id }
        scannedRepoScopes = scannedRepoScopes.filter { $0.gatewayId != id }
        usage = usage.filter { $0.key.gatewayId != id }
        withdrawNotifications(gatewayId: id)
        disconnect(gatewayId: id)
        connections[id] = nil
        connectionPhaseStarts[id] = nil
        reconnectDelaysMs[id] = nil
        lookAtConnection(id)
        forgetRail(gatewayId: id)
        deleteSshKeyIfUnreferenced(removedKeyId)
    }

    /// Focus a gateway (⌘K): the sidebar's first section and new sessions' default target.
    func selectGateway(id: String) {
        if preferences.sidebarShowsAllGateways {
            setSidebarShowsAllGateways(false)
        }
        guard id != activeGateway?.id else {
            onKanbanGatewaySelected(id)
            return
        }
        do {
            try manager.setActiveGateway(id: id)
            reloadGateways()
            syncShareDestinationSnapshot()
            if !isGatewayPaused(id) && !isGatewaySignedOutPassword(id) && isIdleConnectionState(id) {
                _ = startConnectTask(gatewayId: id)
            } else {
                onKanbanGatewaySelected(id)
            }
        } catch {
            lastError = error.hermesMessage
        }
    }

    static func sameConnection(_ a: GatewayConfig, _ b: GatewayConfig) -> Bool {
        var a = a
        a.name = b.name
        a.isActive = b.isActive
        a.operatorName = b.operatorName
        // Pausing keeps cached history and connection identity intact.
        a.paused = b.paused
        // Where the gateway runs only changes how previews are reached, not the connection.
        a.runsOnThisMac = b.runsOnThisMac
        // A P2P pairing confirmed on connect keeps its connection.
        a.p2pPending = b.p2pPending
        a.p2pInviteId = b.p2pInviteId
        return a == b
    }

    /// Connect to a direct gateway's `config` without touching the app's connections and `ping`
    /// it; a blank token uses the one stored for `config.id`. Returns the round-trip time. A P2P
    /// gateway (saved, as pairing does) is reached the same way through the app's P2P runtime. An
    /// SSH gateway is tested by saving it: that connect also asks about the host key and passphrase.
    func testGateway(_ config: GatewayConfig, passwordCredentials: (username: String, password: String)? = nil) async throws -> Duration {
        if config.paused || (!config.id.isEmpty && isGatewayPaused(config.id)) {
            throw HermesError.Unavailable(message: "Gateway is paused.")
        }
        if config.isP2P {
            let ms = try await client.probeP2pGateway(gatewayId: config.id, timeoutMs: 30_000)
            return .milliseconds(Int64(ms))
        }
        guard !config.isSSH else {
            let error: HermesError = .Unavailable(message: "Save an SSH gateway to test it: connecting checks the host key and key passphrase, then the gateway behind the tunnel.")
            throw error
        }
        var probe = config
        probe.id = probe.id.isEmpty ? "probe" : probe.id
        probe.isActive = true
        var reloadAfterProbe = false
        if probe.credential == .password {
            if let creds = passwordCredentials {
                probe.authToken = nil
                let ms = try await client.probePasswordGateway(gateway: probe, username: creds.username, password: creds.password, timeoutMs: 15_000)
                return .milliseconds(Int64(ms))
            }
            guard let saved = gateway(config.id), saved.credential == .password, !saved.isSignedOutPassword,
                  GatewayAddress.samePasswordTarget(saved, probe)
            else {
                throw HermesError.Refused(reason: "sign_in_required", message: "Enter your username and password to test this connection.")
            }
            reloadAfterProbe = saved.tokenUnreadableReason != nil
        }
        do {
            let ms = try await probeGatewayInManager(manager: manager, gateway: probe, timeoutMs: 10_000)
            if reloadAfterProbe && !isShutDown { reloadGateways() }
            return .milliseconds(Int64(ms))
        } catch {
            if probe.credential == .password,
               case HermesError.Refused(let reason, _) = error, reason == "sign_in_required",
               !isShutDown {
                reloadGateways()
            }
            throw error
        }
    }

    // MARK: - Profiles & sidebar

    func selectProfile(_ profile: String, gatewayId: String) {
        selectedProfiles[gatewayId] = profile
    }

    /// Pick the profile a draft tab's session will be created in (and the default for new ones).
    func setDraftProfile(_ profile: String, tabId: ChatTab.ID) {
        guard let index = tabs.firstIndex(where: { $0.id == tabId }), tabs[index].sessionId == nil,
              !draftIdentityLocked(phase: draftPhases[tabId] ?? .draft) else { return }
        tabs[index].profile = profile
        selectedProfiles[tabs[index].gatewayId] = profile
        savePersistedDraft(for: tabId)
    }

    /// A profile was renamed: its tabs and open sessions now belong to `new`, so later calls for
    /// them name a profile that exists.
    func renameTabsProfile(gatewayId: String, from old: String, to new: String) {
        for index in tabs.indices where tabs[index].gatewayId == gatewayId && tabs[index].profile == old {
            tabs[index].profile = new
        }
        for ref in sessions.keys where ref.gatewayId == gatewayId && sessions[ref]?.profile == old {
            sessions[ref]?.profile = new
        }
    }

    /// Refresh one gateway's sidebar. Only explicit user-initiated refreshes (`userInitiated: true`)
    /// may surface a modal `lastError` alert — background refreshes (e.g. from `didConnect` or
    /// `sessions.changed` debounce) fail silently so transient P2P REST errors never interrupt the
    /// user with false-alarm alerts while a gateway is connected.
    func refreshSidebar(gatewayId: String, userInitiated: Bool = false) async {
        guard !isShutDown, !isGatewayPaused(gatewayId), isConnected(gatewayId) else { return }
        let lifecycle = lifecycleGeneration
        loadingSidebar.insert(gatewayId)
        defer { loadingSidebar.remove(gatewayId) }
        do {
            let listed = try await client.sidebar(gatewayId: gatewayId, limitPerProfile: 100)
            // Removed or shut down while the list was loading: nothing of it may come back (or reach the cache).
            guard isLifecycleActive(lifecycle), gateway(gatewayId) != nil else { return }
            sidebar[gatewayId] = listed
            localCache.saveSidebar(listed, gatewayId: gatewayId)
            reapplyFlagWrites(gatewayId: gatewayId)
            reloadChangedMessagingChats(gatewayId: gatewayId)
            askForTopicNames(gatewayId: gatewayId)
            askForCronJobs(gatewayId: gatewayId)
            if selectedProfiles[gatewayId] == nil {
                selectedProfiles[gatewayId] = listed.first(where: \.profile.isDefault)?.profile.name
                    ?? listed.first?.profile.name ?? Self.defaultProfile
            }
            // The lists moved: projects on screen read their own chats again, the others are marked
            // stale (after this read, so the sidebar's loading state does not wait for them).
            Task { await self.projectListsMoved(gatewayId: gatewayId) }
            if activeGateway?.id == gatewayId {
                syncShareDestinationSnapshot()
            }
        } catch {
            guard isLifecycleActive(lifecycle), gateway(gatewayId) != nil else { return }
            if userInitiated {
                lastError = error.hermesMessage
            }
        }
    }

    func refreshAllSidebars(userInitiated: Bool = true) async {
        for gateway in gateways where isConnected(gateway.id) {
            await refreshSidebar(gatewayId: gateway.id, userInitiated: userInitiated)
        }
    }

    /// `sessions.changed` arrives in bursts: refresh once after a short pause.
    private func scheduleSidebarRefresh(_ gatewayId: String) {
        guard !isShutDown else { return }
        let lifecycle = lifecycleGeneration
        sidebarRefresh[gatewayId]?.cancel()
        sidebarRefresh[gatewayId] = Task { [weak self] in
            try? await Task.sleep(for: LiveSync.changeDebounce)
            guard !Task.isCancelled, let self, self.isLifecycleActive(lifecycle) else { return }
            await self.refreshSidebar(gatewayId: gatewayId)
        }
    }

    /// Reload the open messaging conversations whose sidebar row moved since their history was
    /// loaded. Their turns run in the messaging gateway (a message in Telegram), which tells this
    /// app only through `sessions.changed`; desktop re-reads an open messaging transcript on those
    /// events too (`use-background-sync.ts`, the active messaging refresh). One mid-turn here or
    /// waiting on an answer is left alone; the refresh after its turn ends reloads it.
    private func reloadChangedMessagingChats(gatewayId: String) {
        guard !isShutDown else { return }
        let lifecycle = lifecycleGeneration
        for ref in Set(tabs.compactMap(\.ref)) where ref.gatewayId == gatewayId {
            guard let row = messagingRow(for: ref) else { continue }
            if sessions[ref]?.info.model == nil, let name = row.model, !name.isEmpty { sessions[ref]?.info.model = name }
            let mark = messagingMark(row: row)
            guard let seen = messagingSeen[ref] else {
                messagingSeen[ref] = mark
                continue
            }
            guard mark != seen, let state = sessions[ref], state.historyLoaded, !state.isRunning,
                  state.pendingRequestCount == 0 else { continue }
            messagingSeen[ref] = mark
            let newMessages = mark.messageCount > seen.messageCount
            Task { [weak self] in
                guard let self, self.isLifecycleActive(lifecycle) else { return }
                await self.resync(ref)
                guard self.isLifecycleActive(lifecycle), self.sessions[ref] != nil else { return }
                if newMessages, !self.isOnScreen(ref) { self.sessions[ref]?.unread = true }
            }
        }
    }

    /// What the sidebar says about `ref` now that its history was loaded (not for a session
    /// closed while it loaded).
    private func noteMessagingLoaded(_ ref: SessionRef) {
        guard sessions[ref] != nil else { return }
        messagingSeen[ref] = messagingRow(for: ref).map { messagingMark(row: $0) }
    }

    // MARK: - Tabs

    /// Open (or focus) a stored session: attach with its full history and follow its stream.
    /// `inSplit` shows it in the secondary pane beside the selected tab. Without `readHistory`
    /// it shows the device's copy and its history is read later (a bot's chat being confirmed).
    func openSession(gatewayId: String, sessionId: String, profile: String, title: String?, inSplit: Bool = false, foreground: Bool = true,
                     readHistory: Bool = true) {
        let ref = SessionRef(gatewayId: gatewayId, sessionId: sessionId)
        if foreground { clearUnreadMarkOnOpen(ref, profile: profile) }
        if let tab = tabs.first(where: { $0.ref == ref }) {
            guard foreground else { return }
            if inSplit, tab.id != selectedTabId { openInSplit(tab.id) } else if tab.id == splitTabId { focus(.secondary) } else { select(tab.id) }
            return
        }
        var tab = ChatTab(gatewayId: gatewayId, profile: profile)
        tab.sessionId = sessionId
        tabs.append(tab)
        if sessions[ref] == nil {
            var state = SessionState(ref: ref, profile: profile, title: title)
            if let cached = localCache.loadChat(ref), cached.snapshot.profile == profile {
                state.load(cached.snapshot, includesMessages: true)
                if let card = cached.failure {
                    state.entries.append(.notice(Notice(kind: .error, text: card.title, failure: card)))
                    state.historyLoaded = false
                }
            }
            sessions[ref] = state
        }
        if inSplit, selectedTabId != nil { openInSplit(tab.id) } else if foreground { select(tab.id) }
        let generation = openGenerations[ref, default: 0] + 1
        openGenerations[ref] = generation
        guard readHistory else { return }
        if isGatewayPaused(gatewayId) {
            restoreRetryDraft(ref)
            sessions[ref]?.needsResync = true
            return
        }
        guard !isShutDown else { return }
        let lifecycle = lifecycleGeneration
        Task { [weak self] in
            guard let self, self.isLifecycleActive(lifecycle) else { return }
            await self.resume(ref, profile: profile, opening: generation)
        }
    }

    /// A fresh draft tab; the gateway session is created by its first prompt (in `cwd` / `projectId`,
    /// when a project is given).
    func newSession(
        gatewayId: String? = nil,
        profile: String? = nil,
        cwd: String? = nil,
        projectId: String? = nil,
        projectLabel: String? = nil
    ) {
        guard let gatewayId = gatewayId ?? activeGateway?.id else { return }
        var tab = ChatTab(gatewayId: gatewayId, profile: profile ?? selectedProfile(for: gatewayId))
        tab.cwd = cwd
        tab.projectId = projectId?.trimmingCharacters(in: .whitespacesAndNewlines).nilIfEmpty
        tab.projectLabel = projectLabel?.trimmingCharacters(in: .whitespacesAndNewlines).nilIfEmpty
        tabs.append(tab)
        draftPhases[tab.id] = .draft
        tabDraftRecordIds[tab.id] = tab.id.uuidString
        select(tab.id)
        composerFocusRequest = tab.id
    }

    /// Show `tabId` in the primary pane. A tab already in the split pane trades places with the
    /// primary one, so both stay on screen.
    func select(_ tabId: ChatTab.ID?) {
        // The phone's stack manages room visibility. The pane model closes a room on selection.
        if !followsNavigation, groups.open != nil { closeGroupRoom() }
        let previous = selectedTabId
        if let tabId, tabId == splitTabId {
            splitTabId = previous
        }
        selectedTabId = tabId
        // Closing an empty draft must not select and mark its neighbour read.
        if let previous, previous != tabId {
            leaveDraft(previous)
        }
        focusedPane = .primary
        if splitTabId == nil || splitTabId == selectedTabId { splitTabId = nil }
        markRead(selectedTab)
        syncModalQueue()
        syncPreviewActivity(reconcileNow: true)
    }

    /// Show `tabId` beside the selected tab and focus it.
    func openInSplit(_ tabId: ChatTab.ID) {
        guard tab(tabId) != nil else { return }
        guard selectedTabId != nil, tabId != selectedTabId else {
            select(tabId)
            return
        }
        splitTabId = tabId
        focusedPane = .secondary
        markRead(splitTab)
        syncModalQueue()
        syncPreviewActivity(reconcileNow: true)
    }

    func closeSplit() {
        splitTabId = nil
        focusedPane = .primary
        syncModalQueue()
        syncPreviewActivity(reconcileNow: true)
    }

    /// Which pane keyboard commands act on (a click or a focused composer in that pane).
    func focus(_ pane: WorkspacePane) {
        let pane = pane == .secondary && splitTabId == nil ? .primary : pane
        guard focusedPane != pane else { return }
        focusedPane = pane
        syncPreviewActivity(reconcileNow: true)
        markRead(focusedTab)
    }

    func focusOtherPane() {
        focus(focusedPane == .primary ? .secondary : .primary)
    }

    /// A tab coming on screen is read: this app's dot, and the gateway's mark, which desktop clears
    /// on every selection (`store/session.ts:1594-1609`; it comes back with newer activity). A tab
    /// selected while the phone shows something else is read once it shows (`showingChats`).
    func markRead(_ tab: ChatTab?) {
        guard let tab, let ref = tab.ref, isOnScreen(ref) else { return }
        sessions[ref]?.unread = false
        clearUnreadMarkOnOpen(ref, profile: tab.profile)
        clearDeliveredNotificationsOnScreen(for: ref)
    }

    func closeTab(_ tabId: ChatTab.ID) {
        guard let index = tabs.firstIndex(where: { $0.id == tabId }) else { return }
        stopDictationIfRecording(tabId: tabId)
        let tab = tabs.remove(at: index)
        voice.pendingDictationClips.removeValue(forKey: .draftTab(gatewayId: tab.gatewayId, tabId: tabId))
        attachments[tabId] = nil
        drafts[tabId] = nil
        draftTries[tabId] = nil
        heldPicks[tabId] = nil
        if tab.isBotPlaceholder, let ref = tab.ref {
            // A bot's chat the gateway never named (§3o.B round 2): nothing was attached.
            if !tabs.contains(where: { $0.ref == ref }) {
                bots.confirming[ref] = nil
                bots.openFailed[ref] = nil
            }
        } else if let ref = tab.ref, !tabs.contains(where: { $0.ref == ref }) {
            // Its last tab: detach on the gateway and forget the transcript; events still in
            // flight for it are ignored (`apply`). A reopen waits for this detach to be sent.
            sessions[ref] = nil
            openingEvents[ref]?.removeAll()
            contextBreakdowns[ref] = nil
            messagingSeen[ref] = nil
            forgetRail(ref)
            withdrawNotifications(for: ref)
            let client = self.client
            let previous = pendingCloses[ref]?.task
            let token = UUID()
            let task = Task { [weak self] in
                await previous?.value
                try? await client.closeSession(gatewayId: ref.gatewayId, sessionId: ref.sessionId)
                self?.closeFinished(ref, token: token)
            }
            pendingCloses[ref] = (token, task)
        }
        if splitTabId == tabId {
            closeSplit()
        } else if selectedTabId == tabId {
            let next = tabs.indices.contains(index) ? tabs[index].id : tabs.last?.id
            if let split = splitTabId {
                // The split pane's tab moves into the primary pane.
                splitTabId = nil
                select(split)
            } else {
                select(next)
            }
        }
    }

    private func closeFinished(_ ref: SessionRef, token: UUID) {
        if pendingCloses[ref]?.token == token { pendingCloses[ref] = nil }
    }

    /// The detach of `ref` has been sent (or there is none pending).
    func waitForPendingClose(_ ref: SessionRef) async {
        await pendingCloses[ref]?.task.value
    }

    func selectTab(offset: Int) {
        guard !tabs.isEmpty else { return }
        let current = tabs.firstIndex { $0.id == selectedTabId } ?? 0
        select(tabs[(current + offset + tabs.count) % tabs.count].id)
    }

    /// Attach `ref` with its history. `opening` is the open it serves: a newer open (after a
    /// close) does its own attach.
    private func resume(_ ref: SessionRef, profile: String, opening: Int? = nil, continuingRead: Bool = false) async {
        var reading = continuingRead
        defer {
            if reading { finishOpening(ref) }
            // Loading history replaces local notices, so restore after the read.
            restoreRetryDraft(ref)
        }
        guard !isShutDown, !isGatewayPaused(ref.gatewayId) else { return }
        let lifecycle = lifecycleGeneration
        // A detach of this session still on its way would land after this attach and end it.
        await waitForPendingClose(ref)
        guard isLifecycleActive(lifecycle), gateway(ref.gatewayId) != nil, sessions[ref] != nil else { return }
        if let opening, openGenerations[ref] != opening { return }
        let generation = openGenerations[ref]
        if !continuingRead, openingEvents[ref] != nil {
            rereads.insert(ref)
            return
        }
        if isConnected(ref.gatewayId) {
            sessions[ref]?.historyLoadError = nil
            bots.openFailed[ref] = nil
        }
        if !continuingRead { openingEvents[ref] = [] }
        reading = true
        sessions[ref]?.historyLoading = true
        do {
            let snapshot = try await client.resumeSession(
                gatewayId: ref.gatewayId, sessionId: ref.sessionId, profile: profile, includeMessages: true
            )
            // Closed, removed, or shut down while the snapshot was loading: it must not come back
            // (or reach the cache, or start follow-up process polls).
            guard isLifecycleActive(lifecycle), gateway(ref.gatewayId) != nil,
                  openGenerations[ref] == generation, sessions[ref] != nil
            else { return }
            sessions[ref]?.load(snapshot, includesMessages: true)
            reading = false
            finishOpening(ref)
            localCache.saveSession(snapshot, for: ref, failure: sessions[ref]?.lastFailure)
            reconcileLoadedNotifications(for: ref)
            // A messaging conversation's snapshot names no model (its runtime is the messaging
            // gateway's); its sidebar row has the one it last ran with.
            if snapshot.info.model == nil, let name = sidebarRow(for: ref)?.model, !name.isEmpty {
                sessions[ref]?.info.model = name
            }
            noteMessagingLoaded(ref)
            // What was picked while it loaded goes now, before Send comes back (§3o.C).
            await applyHeldPicks(ref)
            // What the session left running in the background (desktop reads it when the
            // session's composer appears, `status-stack/index.tsx:173-176`).
            if let t = railTarget(for: ref) { await refreshProcesses(t) }
        } catch {
            guard isLifecycleActive(lifecycle), gateway(ref.gatewayId) != nil,
                  openGenerations[ref] == generation, sessions[ref] != nil
            else { return }
            // Opened while its gateway is down (a notice tapped as the app launches, before the
            // first connect): it loads once the gateway is up (`didConnect`); the chat's bar says
            // why meanwhile.
            if !isConnected(ref.gatewayId) {
                sessions[ref]?.needsResync = true
                return
            }
            let message = error.hermesMessage
            sessions[ref]?.historyLoadError = message
            // With nothing cached the chat shows the failure with Retry (`ChatView.emptyChat`); a
            // cached transcript stays readable, with the failure and Retry over it (§3o.B).
        }
    }

    /// Hand the entire stream to the queued read. Its snapshot can omit an unfinished reply,
    /// so even deltas that arrived during the first read must survive the second snapshot.
    private func finishOpening(_ ref: SessionRef) {
        if rereads.remove(ref) != nil, let profile = sessions[ref]?.profile, !isShutDown {
            sessions[ref]?.needsResync = true
            Task { await resume(ref, profile: profile, continuingRead: true) }
            return
        }
        sessions[ref]?.historyLoading = false
        let events = openingEvents.removeValue(forKey: ref) ?? []
        for event in events {
            apply(.session(ref, event))
        }
    }

    /// Re-read a session's transcript after its replay window was lost.
    func resync(_ ref: SessionRef) async {
        guard !isShutDown, let state = sessions[ref] else { return }
        await resume(ref, profile: state.profile)
    }

    func loadOlderMessages(_ ref: SessionRef) async {
        guard !isShutDown, let state = sessions[ref], let cursor = state.olderCursor else { return }
        let lifecycle = lifecycleGeneration
        let generation = openGenerations[ref]
        do {
            let page = try await client.sessionTranscript(
                gatewayId: ref.gatewayId, sessionId: ref.sessionId, profile: state.profile, cursor: cursor, limit: 100
            )
            // A page of an open that was closed, removed, or shut down since: not this transcript's.
            guard isLifecycleActive(lifecycle), gateway(ref.gatewayId) != nil,
                  openGenerations[ref] == generation, sessions[ref] != nil
            else { return }
            sessions[ref]?.prepend(page.messages, cursor: page.nextCursor)
        } catch {
            guard isLifecycleActive(lifecycle), gateway(ref.gatewayId) != nil else { return }
            lastError = error.hermesMessage
        }
    }

    // MARK: - Composer

    func addAttachment(_ attachment: ComposerAttachment, to tabId: ChatTab.ID) {
        guard attachment.data.count <= ComposerAttachment.maxBytes else {
            lastError = "\(attachment.filename) is too large to attach (\(attachment.sizeLabel))."
            return
        }
        let existingBytes = (attachments[tabId] ?? []).reduce(0) { $0 + $1.data.count }
        guard existingBytes + attachment.data.count <= ComposerAttachment.maxTotalBytes else {
            let limitLabel = ByteCountFormatter.string(fromByteCount: Int64(ComposerAttachment.maxTotalBytes), countStyle: .file)
            lastError = "Staged attachments cannot exceed \(limitLabel) in total."
            return
        }
        attachments[tabId, default: []].append(attachment)
        tabDraftUploadedBatches.removeValue(forKey: tabId)
        if let tab = tabs.first(where: { $0.id == tabId }), tab.sessionId == nil || draftPhases[tabId] != nil {
            savePersistedDraft(for: tabId)
        }
    }

    func removeAttachment(_ id: ComposerAttachment.ID, from tabId: ChatTab.ID) {
        attachments[tabId]?.removeAll { $0.id == id }
        tabDraftUploadedBatches.removeValue(forKey: tabId)
        clearShareLandedIfEmpty(for: tabId)
        if let tab = tabs.first(where: { $0.id == tabId }), tab.sessionId == nil || draftPhases[tabId] != nil {
            savePersistedDraft(for: tabId)
        }
    }

    func draft(for tabId: ChatTab.ID) -> String {
        drafts[tabId] ?? ""
    }

    func setDraft(_ text: String, for tabId: ChatTab.ID) {
        guard let tab = tabs.first(where: { $0.id == tabId }) else { return }
        drafts[tabId] = text.isEmpty ? nil : text
        clearShareLandedIfEmpty(for: tabId)
        if tab.sessionId == nil || draftPhases[tabId] != nil {
            savePersistedDraft(for: tabId)
        }
    }

    /// Put `text` in the composer of the focused tab and focus it (a palette command, an undone
    /// message going back).
    func insertIntoComposer(_ text: String, tabId: ChatTab.ID? = nil) {
        guard let tabId = tabId ?? focusedTabId else { return }
        setDraft(text, for: tabId)
        composerFocusRequest = tabId
    }

    /// Completions for the composer's current word: slash commands or `@` paths.
    func completions(for text: String, in tabId: ChatTab.ID) async -> [CompletionItem] {
        guard !isShutDown, let tab = tabs.first(where: { $0.id == tabId }), isConnected(tab.gatewayId),
              let trigger = CompletionTrigger.detect(in: text)
        else { return [] }
        let lifecycle = lifecycleGeneration
        do {
            switch trigger {
            case .slash(let typed):
                let items = try await client.completeSlash(gatewayId: tab.gatewayId, sessionId: tab.sessionId, profile: tab.profile, text: typed).items
                guard isLifecycleActive(lifecycle), gateway(tab.gatewayId) != nil else { return [] }
                // Command names only: leave out the ones with no surface here, as desktop's
                // popover does (`slash_command_offered`); subcommand completions pass through.
                guard !typed.contains(" ") else { return items }
                let catalog = commands[tab.gatewayId] ?? []
                return items.filter { slashCommandOffered(command: $0.text, catalog: catalog) }
            case .path(let word):
                // The roster's `@bot` rows come first; the gateway's own row for a bot they claim is
                // dropped (`plugin.tsx:98-102,201-206`).
                let mentions = botMentionCompletions(word, in: tab)
                let claimed = Set(mentions.flatMap(\.handles).map { $0.lowercased() })
                let paths = (try? await client.completePath(gatewayId: tab.gatewayId, sessionId: tab.sessionId, profile: tab.profile, word: word).items) ?? []
                guard isLifecycleActive(lifecycle), gateway(tab.gatewayId) != nil else { return [] }
                let bots = mentions.map {
                    CompletionItem(text: String($0.insert.dropFirst()) + " ", display: $0.insert, meta: $0.meta, kind: "bot")
                }
                return bots + paths.filter { item in
                    let text = item.text.lowercased()
                    return !claimed.contains(text) && !claimed.contains("@" + text)
                }
            }
        } catch {
            return []
        }
    }

    func loadCommands(gatewayId: String) async {
        guard !isShutDown, isConnected(gatewayId) else { return }
        let lifecycle = lifecycleGeneration
        if let catalog = try? await client.commandsCatalog(gatewayId: gatewayId, sessionId: nil, profile: nil),
           isLifecycleActive(lifecycle), gateway(gatewayId) != nil {
            commands[gatewayId] = catalog
        }
    }

    /// The tab's session, created on the gateway if it is still a draft.
    func ensureSession(_ tabId: ChatTab.ID) async throws -> SessionRef {
        guard !isShutDown else { throw CancellationError() }
        let lifecycle = lifecycleGeneration
        guard let index = tabs.firstIndex(where: { $0.id == tabId }),
              gateway(tabs[index].gatewayId) != nil
        else { throw HermesError.NotConnected }
        if let ref = tabs[index].ref { return ref }
        if let inFlight = inFlightSessionCreates[tabId] {
            return try await inFlight.value
        }
        let tab = tabs[index]
        var options = tab.draft
        options.cwd = tab.cwd
        options.projectId = tab.projectId
        let requestId = tabDraftCreateRequestIds[tabId] ?? {
            let id = UUID().uuidString
            tabDraftCreateRequestIds[tabId] = id
            return id
        }()
        options.requestId = requestId
        let client = self.client
        let task = Task<SessionRef, Error> { @MainActor in
            let snapshot = try await client.createSession(gatewayId: tab.gatewayId, profile: tab.profile, options: options)
            // Shutdown, gateway removal, or tab closure while `createSession` was in flight must never
            // recreate session state or schedule refreshes.
            guard self.isLifecycleActive(lifecycle),
                  self.gateway(tab.gatewayId) != nil,
                  let currentIndex = self.tabs.firstIndex(where: { $0.id == tabId }),
                  self.tabs[currentIndex].gatewayId == tab.gatewayId
            else {
                if self.isLifecycleActive(lifecycle), self.gateway(tab.gatewayId) != nil {
                    Task { try? await client.closeSession(gatewayId: tab.gatewayId, sessionId: snapshot.sessionId) }
                }
                throw CancellationError()
            }
            let ref = SessionRef(gatewayId: tab.gatewayId, sessionId: snapshot.sessionId)
            var state = self.sessions[ref] ?? SessionState(ref: ref, profile: tab.profile)
            state.load(snapshot, includesMessages: false)
            state.historyLoaded = true
            self.sessions[ref] = state
            self.tabs[currentIndex].sessionId = snapshot.sessionId
            self.promotePendingDictationClip(tabId: tabId, to: ref)
            self.scheduleSidebarRefresh(tab.gatewayId)
            return ref
        }
        inFlightSessionCreates[tabId] = task
        defer { inFlightSessionCreates.removeValue(forKey: tabId) }
        return try await task.value
    }

    /// A session the core already created and attached (Hermes Bots' new Bot Chat) as a tab, shown
    /// in the primary pane; an open one is just selected. A snapshot with messages (the owner
    /// answered a titled create with a chat it had) re-reads its history.
    @discardableResult
    func adoptAttachedSession(_ snapshot: SessionSnapshot, gatewayId: String, profile: String, title: String?, foreground: Bool = true) -> ChatTab.ID {
        let ref = SessionRef(gatewayId: gatewayId, sessionId: snapshot.sessionId)
        if let tab = tabs.first(where: { $0.ref == ref }) {
            if foreground { select(tab.id) }
            return tab.id
        }
        var tab = ChatTab(gatewayId: gatewayId, profile: profile)
        tab.sessionId = snapshot.sessionId
        tabs.append(tab)
        var state = SessionState(ref: ref, profile: profile, title: title)
        state.load(snapshot, includesMessages: false)
        state.historyLoaded = true
        sessions[ref] = state
        if foreground { select(tab.id) }
        if (snapshot.messageCount ?? 0) > 0 { Task { await resync(ref) } }
        else { restoreRetryDraft(ref) }
        return tab.id
    }

    /// A bot's chat before the gateway names it (§3o.B round 2): a tab under the bot, with an
    /// empty id, shown at once under the skeleton. Nothing reads, sends to or detaches it; the
    /// chat the gateway answers takes it over in place (`retargetTabs`), so a phone keeps the
    /// screen it pushed.
    func openBotPlaceholderTab(gatewayId: String, profile: String) -> ChatTab.ID {
        if let tab = tabs.first(where: { $0.isBotPlaceholder && $0.gatewayId == gatewayId && $0.profile == profile }) {
            select(tab.id)
            return tab.id
        }
        var tab = ChatTab(gatewayId: gatewayId, profile: profile)
        tab.sessionId = ""
        tabs.append(tab)
        select(tab.id)
        return tab.id
    }

    /// A chat the core just made and attached for a bot, shown in the bot's placeholder tab in
    /// place (round 2), as `adoptAttachedSession` shows one in a new tab. `false` when that tab is
    /// gone or the chat is open in another tab.
    func adoptBotPlaceholder(_ tabId: ChatTab.ID, snapshot: SessionSnapshot, profile: String, title: String?) -> Bool {
        guard let index = tabs.firstIndex(where: { $0.id == tabId && $0.isBotPlaceholder }) else { return false }
        let ref = SessionRef(gatewayId: tabs[index].gatewayId, sessionId: snapshot.sessionId)
        guard !snapshot.sessionId.isEmpty, !tabs.contains(where: { $0.ref == ref }) else { return false }
        tabs[index].sessionId = snapshot.sessionId
        var state = SessionState(ref: ref, profile: profile, title: title)
        state.load(snapshot, includesMessages: false)
        state.historyLoaded = true
        sessions[ref] = state
        if (snapshot.messageCount ?? 0) > 0 { Task { await resync(ref) } }
        else { restoreRetryDraft(ref) }
        return true
    }

    /// Point every tab showing `old` at `sessionId` instead, in place (no tab is selected or moved):
    /// a Bot Chat whose lineage tip moved. The old session is detached and the new one attached
    /// with its history.
    func retargetTabs(_ old: SessionRef, to sessionId: String, title: String?) {
        guard !isShutDown else { return }
        let new = SessionRef(gatewayId: old.gatewayId, sessionId: sessionId)
        guard new != old, let profile = tabs.first(where: { $0.ref == old })?.profile else { return }
        for i in tabs.indices where tabs[i].ref == old { tabs[i].sessionId = sessionId }
        retargetPendingDictationClip(from: old, to: new)
        openGenerations[old, default: 0] += 1
        sessions[old] = nil
        openingEvents[old]?.removeAll()
        contextBreakdowns[old] = nil
        messagingSeen[old] = nil
        forgetRail(old)
        // A bot's placeholder (an empty id) had nothing attached to detach.
        if !old.sessionId.isEmpty {
            let client = self.client
            let previousClose = pendingCloses[old]?.task
            let closeToken = UUID()
            let closeTask = Task { [weak self] in
                await previousClose?.value
                try? await client.closeSession(gatewayId: old.gatewayId, sessionId: old.sessionId)
                self?.closeFinished(old, token: closeToken)
            }
            pendingCloses[old] = (closeToken, closeTask)
        }
        if sessions[new] == nil { sessions[new] = SessionState(ref: new, profile: profile, title: title) }
        let generation = openGenerations[new, default: 0] + 1
        openGenerations[new] = generation
        let lifecycle = lifecycleGeneration
        Task { [weak self] in
            guard let self, self.isLifecycleActive(lifecycle) else { return }
            await self.resume(new, profile: profile, opening: generation)
        }
    }

    private enum SubmitOutcome { case sent, ambiguous, unsent }

    /// Send the composer's text (and staged files) from `tabId`. A `/command` runs instead, unless
    /// `asCommand` is false (a command's own prompt). `display` is what the chat shows when it is
    /// not the text sent (a skill's invocation rather than its expanded body).
    /// Returns `true` when the command ran or the prompt was accepted; `false` leaves the draft and
    /// staged attachments intact so the owner can retry or edit without losing work.
    @discardableResult
    func submit(_ raw: String, in tabId: ChatTab.ID, display: String? = nil, asCommand: Bool = true,
                includeStaged: Bool = true) async -> Bool {
        await submitOutcome(raw, in: tabId, display: display, asCommand: asCommand, includeStaged: includeStaged) == .sent
    }

    private func submitOutcome(_ raw: String, in tabId: ChatTab.ID, display: String? = nil, asCommand: Bool = true,
                               includeStaged: Bool = true) async -> SubmitOutcome {
        guard !isShutDown else { return .unsent }
        let lifecycle = lifecycleGeneration
        var text = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        let staged = includeStaged ? (attachments[tabId] ?? []) : []
        if includeStaged {
            shareLandedTabs.remove(tabId)
            shareFailures[tabId] = nil
        }
        guard !text.isEmpty || !staged.isEmpty else { return .unsent }
        guard let tab = tabs.first(where: { $0.id == tabId }), let gateway = gateway(tab.gatewayId) else { return .unsent }
        // A bot's placeholder has no chat to send to until the gateway names one (§3o.B).
        guard !tab.isBotPlaceholder else { return .unsent }
        guard isConnected(tab.gatewayId) else {
            lastError = HermesError.NotConnected.message
            return .unsent
        }
        func stillOwnsTab(_ expectedRef: SessionRef? = nil) -> Bool {
            guard isLifecycleActive(lifecycle),
                  self.gateway(tab.gatewayId) != nil,
                  let current = tabs.first(where: { $0.id == tabId && $0.gatewayId == tab.gatewayId })
            else { return false }
            if let expectedRef {
                return current.ref == expectedRef && sessions[expectedRef] != nil
            }
            return true
        }
        let platform = tab.ref.flatMap { messagingPlatform(for: $0) }
        if let ref = tab.ref, isEndedMessagingSession(ref) {
            lastError = "This \(platform ?? "messaging") chat is closed."
            return .unsent
        }
        // The gateway stages other files only in its own chats' folders (`attach_file` in
        // `gateway/session_ancillary.py` refuses any other source); say so before anything is sent.
        if let platform, let file = staged.first(where: { $0.kind == .file }) {
            lastError = "\(platform) chats take only images and PDFs, so \(file.filename) cannot be sent here."
            return .unsent
        }
        // Enforce gateway's 10-image limit upfront before uploading anything.
        let imageCount = staged.filter { $0.kind == .image }.count
        if imageCount > ComposerAttachment.maxImages {
            lastError = "A message can include at most \(ComposerAttachment.maxImages) images."
            return .unsent
        }
        if platform != nil, imageCount >= ComposerAttachment.maxImages, staged.contains(where: { $0.kind == .pdf }) {
            lastError = "A message can include at most \(ComposerAttachment.maxImages) images (including PDF pages)."
            return .unsent
        }
        // What the user typed passes Hermes Bots' composer middleware first, as every desktop send
        // does (`use-middleware-submit.ts`): `/new` in a Bot Chat, `@bot` notes. The chat shows the
        // text as sent, as desktop's does.
        if asCommand, display == nil, let rewritten = await applyBotMiddleware(text, in: tab) {
            text = rewritten
        }
        guard stillOwnsTab() else { return .unsent }
        if asCommand, text.hasPrefix("/"), staged.isEmpty {
            if drafts[tabId] == raw { drafts[tabId] = nil }
            await runSlash(text, in: tabId)
            guard stillOwnsTab() else { return .unsent }
            return .sent
        }
        let projected = display?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        let shown = projected.isEmpty ? text : projected
        let wasDraft = tab.sessionId == nil || draftPhases[tabId] != nil
        let hasAttachments = !staged.isEmpty
        var draftPlan: DraftRetryPlan?
        if wasDraft {
            let currentPhase = draftPhases[tabId] ?? .draft
            guard let plan = draftRetryPlan(phase: currentPhase, hasAttachments: hasAttachments) else {
                return .unsent
            }
            draftPlan = plan
            let isRetry: Bool
            if case .failed = currentPhase { isRetry = true } else { isRetry = false }
            let event: DraftEvent = isRetry
                ? .retryRequested(hasAttachments: hasAttachments)
                : .sendRequested(hasAttachments: hasAttachments)
            draftPhases[tabId] = draftTransition(phase: currentPhase, event: event)
        }
        /// The gateway has the prompt: take what was sent out of the composer, and make a draft the
        /// live chat it started.
        func settleSent(_ ref: SessionRef) {
            guard includeStaged else { return }
            let sentIds = Set(staged.map(\.id))
            if var current = attachments[tabId] {
                current.removeAll { sentIds.contains($0.id) }
                attachments[tabId] = current.isEmpty ? nil : current
            }
            if includeStaged, drafts[tabId] == raw { drafts[tabId] = nil }
            guard wasDraft else { return }
            draftPhases[tabId] = draftTransition(
                phase: draftPhases[tabId] ?? .submitting(sessionId: ref.sessionId),
                event: .promptSubmitted
            )
            draftJustPromoted.insert(tabId)
            draftTries.removeValue(forKey: tabId)
            tabDraftCreateRequestIds.removeValue(forKey: tabId)
            tabDraftUploadedBatches.removeValue(forKey: tabId)
            if let recordId = tabDraftRecordIds.removeValue(forKey: tabId) {
                persistedDrafts.removeValue(forKey: recordId)
                localDraftStore.deleteAttachments(for: recordId)
                localDraftStore.write(Array(persistedDrafts.values))
            }
            draftPhases.removeValue(forKey: tabId)
        }
        /// Copies of the text in the session before this try, read before its files go up: a turn that
        /// ends meanwhile can leave the local transcript without its message.
        var copiesRead = 0
        func copiesNow(_ ref: SessionRef) -> Int {
            sessions[ref].map { let copies = $0.copies(of: text); return copies.written + copies.waiting } ?? 0
        }
        let ref: SessionRef
        do {
            if wasDraft, let plan = draftPlan, !plan.needsCreate, let existingSid = plan.existingSessionId {
                let existingRef = SessionRef(gatewayId: tab.gatewayId, sessionId: existingSid)
                if let idx = tabs.firstIndex(where: { $0.id == tabId }), tabs[idx].sessionId == nil {
                    tabs[idx].sessionId = existingSid
                }
                if sessions[existingRef] == nil {
                    let snapshot = try await client.resumeSession(
                        gatewayId: existingRef.gatewayId,
                        sessionId: existingSid,
                        profile: tab.profile,
                        includeMessages: true
                    )
                    // The session isn't stored yet, so `stillOwnsTab(existingRef)` (which requires it) would refuse.
                    guard stillOwnsTab(), tabs.first(where: { $0.id == tabId })?.ref == existingRef else { return .unsent }
                    var state = SessionState(ref: existingRef, profile: tab.profile)
                    state.load(snapshot, includesMessages: true)
                    state.historyLoaded = true
                    sessions[existingRef] = state
                } else if draftTries[tabId] != nil {
                    try await reread(existingRef)
                    guard stillOwnsTab(existingRef) else { return .unsent }
                }
                // The very message of an earlier try, files included: anything changed since must go out.
                if plan.nextStep == .submit, let last = draftTries[tabId], last.sent(text, staged),
                   let copies = sessions[existingRef]?.copies(of: text), copies.written + copies.waiting > last.copiesBefore {
                    if copies.waiting > 0 {
                        sessions[existingRef]?.appendUserMessage(shown, operatorName: gateway.operatorName, attachments: staged.map(\.filename))
                    }
                    settleSent(existingRef)
                    return .sent
                }
                ref = existingRef
                copiesRead = copiesNow(existingRef)
            } else {
                ref = try await ensureSession(tabId)
                // Also when a slash command made the session before: the draft must know it, or a
                // retry would start over and not look for its message there.
                if wasDraft {
                    draftPhases[tabId] = draftTransition(
                        phase: draftPhases[tabId] ?? .creating,
                        event: .sessionCreated(sessionId: ref.sessionId, hasAttachments: hasAttachments)
                    )
                    // Persist the created session id to disk immediately before upload/submit so
                    // an app kill or crash never creates a duplicate session on restart.
                    savePersistedDraft(for: tabId)
                }
            }
        } catch {
            guard stillOwnsTab() else { return .unsent }
            if wasDraft {
                draftPhases[tabId] = draftTransition(
                    phase: draftPhases[tabId] ?? .creating,
                    event: .stepFailed(message: error.hermesMessage)
                )
                savePersistedDraft(for: tabId)
            }
            lastError = error.hermesMessage
            return .unsent
        }
        guard stillOwnsTab(ref) else { return .unsent }
        let isMessaging = platform != nil
        var remainingImageRoom = ComposerAttachment.maxImages - imageCount
        var shownEntry: String?
        var promptWentOut = false
        let earlierTry = draftTries[tabId]
        do {
            var rows: [PromptAttachment] = []
            var references: [String] = []
            var notes: [String] = []
            if includeStaged, wasDraft, let plan = draftPlan, !plan.needsUpload, let cached = tabDraftUploadedBatches[tabId] {
                rows = cached.rows.map { PromptAttachment(path: $0.path, mime: $0.mime) }
                references = cached.references
                notes = cached.notes
            } else {
                for file in staged {
                    guard stillOwnsTab(ref) else { return .unsent }
                    let result = try await stage(
                        file,
                        ref: ref,
                        profile: tab.profile,
                        isMessaging: isMessaging,
                        remainingImageRoom: &remainingImageRoom,
                        lifecycle: lifecycle
                    )
                    guard stillOwnsTab(ref) else { return .unsent }
                    rows += result.attachments
                    if let refText = result.refText { references.append(refText) }
                    if let note = result.message, !note.isEmpty { notes.append(note) }
                }
                if wasDraft && hasAttachments {
                    // A file added or removed meanwhile: a retry uploads what is staged then.
                    if (attachments[tabId] ?? []).map(\.id) == staged.map(\.id) {
                        tabDraftUploadedBatches[tabId] = PersistedUploadedBatch(
                            rows: rows.map { PersistedPromptAttachment(path: $0.path, mime: $0.mime) },
                            references: references,
                            notes: notes
                        )
                    }
                    draftPhases[tabId] = draftTransition(
                        phase: draftPhases[tabId] ?? .uploading(sessionId: ref.sessionId),
                        event: .attachmentsUploaded
                    )
                    savePersistedDraft(for: tabId)
                }
            }
            guard stillOwnsTab(ref) else { return .unsent }
            guard isConnected(ref.gatewayId) else {
                if wasDraft {
                    draftPhases[tabId] = draftTransition(
                        phase: draftPhases[tabId] ?? .submitting(sessionId: ref.sessionId),
                        event: .stepFailed(message: HermesError.NotConnected.message)
                    )
                    savePersistedDraft(for: tabId)
                }
                lastError = HermesError.NotConnected.message
                return .unsent
            }
            let prompt = (references + [text]).filter { !$0.isEmpty }.joined(separator: "\n\n")
            // `queued` is also the receipt for an idle session's first turn (desktop
            // `use-prompt-actions/submit.ts`), so it means "after the current turn" only when a
            // turn was already running when this was sent.
            let turnWasRunning = sessions[ref]?.isRunning == true
            // A send starts a new turn: a Stop before it no longer holds prompts back (`submit.ts:646-649`).
            sessions[ref]?.interrupted = false
            // For live chats, show the message before the prompt goes so early stream events land
            // under it. For drafts (variant B), keep text in the composer until submitPrompt accepts.
            if !wasDraft {
                shownEntry = sessions[ref]?.appendUserMessage(shown, operatorName: gateway.operatorName, attachments: staged.map(\.filename))
            }
            if wasDraft {
                // On disk before it goes: the app may be stopped before the receipt comes.
                draftTries[tabId] = DraftTry(text: text, files: staged, copiesBefore: max(copiesRead, copiesNow(ref)))
                savePersistedDraft(for: tabId)
            }
            promptWentOut = true
            let receipt = try await client.submitPrompt(
                gatewayId: ref.gatewayId, sessionId: ref.sessionId, profile: tab.profile, text: prompt, attachments: rows
            )
            // If shutdown, gateway removal, or tab close happened while `submitPrompt` was in flight,
            // leave any retained draft untouched and do not mutate closed/shut-down state.
            guard stillOwnsTab(ref) else { return .ambiguous }
            if wasDraft {
                shownEntry = sessions[ref]?.appendUserMessage(shown, operatorName: gateway.operatorName, attachments: staged.map(\.filename))
            } else if sessions[ref]?.title == nil {
                sessions[ref]?.title = String(shown.prefix(80))
            }
            settleSent(ref)
            for note in notes {
                sessions[ref]?.appendNotice(note)
            }
            if receipt.status == "queued", turnWasRunning {
                sessions[ref]?.appendNotice("Queued — runs after the current turn.")
            }
            return .sent
        } catch {
            let maybeSent = promptWentOut && Self.isAmbiguousSubmitError(error)
            guard stillOwnsTab(ref) else { return maybeSent ? .ambiguous : .unsent }
            let message = error.hermesMessage
            if wasDraft {
                // Refused: only the try before it can still have arrived.
                if !maybeSent { draftTries[tabId] = earlierTry }
                draftPhases[tabId] = draftTransition(
                    phase: draftPhases[tabId] ?? .submitting(sessionId: ref.sessionId),
                    event: .stepFailed(message: message)
                )
                savePersistedDraft(for: tabId)
            }
            // A timeout, connection drop, or protocol decode error after `submitPrompt` went on
            // the wire is ambiguous: the gateway may have already accepted the prompt. Keep the
            // user row visible as "maybe sent" and warn rather than rolling it back as unsent.
            // A draft shows no row yet; its next try looks for the message first.
            if maybeSent {
                let next = wasDraft ? "Try again looks for it in the chat first." : "Check the chat before retrying."
                let note = "Delivery could not be confirmed (\(message)) — this message may have already been sent. \(next)"
                lastError = note
                sessions[ref]?.appendNotice(note, kind: .error)
                return .ambiguous
            }
            // Definitively failed before acceptance (refused, RPC error, not connected, local error):
            // take the optimistic row back and keep the draft and attachments for a retry.
            if let shownEntry { sessions[ref]?.removeEntry(id: shownEntry) }
            lastError = message
            sessions[ref]?.appendNotice(message, kind: .error)
            return .unsent
        }
    }

    /// Read `ref`'s transcript again and wait for it, also when a read was under way (the one after
    /// a reconnect). Throws when it could not be read: what the gateway has is then unknown.
    private func reread(_ ref: SessionRef) async throws {
        await resync(ref)
        while sessions[ref]?.historyLoading == true {
            try await Task.sleep(for: .milliseconds(50))
        }
        guard let state = sessions[ref] else { return }
        if let failure = state.historyLoadError {
            let error: HermesError = .Unavailable(message: failure)
            throw error
        }
        guard !state.needsResync else { throw HermesError.NotConnected }
    }

    /// Whether an error from `client.submitPrompt` may have occurred *after* the prompt was written
    /// to the transport.
    ///
    /// Core returns `.NotConnected` when the transport was already closed before writing, and
    /// `.Unavailable` for pre-send local failures (such as request serialization errors or
    /// unsupported operations) — both are definitely unsent, along with definite server refusals,
    /// RPC errors, and pre-send `session.resume` auto-attach timeouts. Every `.Connection` error
    /// (including `"connection closed"`, which core emits for in-flight requests on post-send close
    /// or `Transport::retire`), `.Protocol`, and post-attach `.Timeout` remain ambiguous ("maybe
    /// sent").
    static func isAmbiguousSubmitError(_ error: Error) -> Bool {
        switch error {
        case HermesError.NotConnected, HermesError.Unavailable:
            return false
        case HermesError.Timeout(let method):
            return method != "session.resume"
        case HermesError.Connection, HermesError.P2p, HermesError.Protocol:
            return true
        default:
            return false
        }
    }

    private func stage(
        _ file: ComposerAttachment,
        ref: SessionRef,
        profile: String,
        isMessaging: Bool,
        remainingImageRoom: inout Int,
        lifecycle: UInt64
    ) async throws -> AttachmentResult {
        guard isLifecycleActive(lifecycle), gateway(ref.gatewayId) != nil else { throw CancellationError() }
        switch file.kind {
        case .image:
            var data = file.data
            var filename = file.filename
            if GatewayImage.needsJPEG(filename: filename, mime: file.mime) {
                let original = data
                let jpeg = await Task.detached(priority: .userInitiated) { GatewayImage.jpeg(original) }.value
                guard isLifecycleActive(lifecycle), gateway(ref.gatewayId) != nil else { throw CancellationError() }
                guard let jpeg, jpeg.count <= ComposerAttachment.maxBytes else {
                    let error: HermesError = .Unavailable(
                        message: jpeg == nil ? "\(file.filename) could not be read as a photo." : "\(file.filename) is too large to attach."
                    )
                    throw error
                }
                data = jpeg
                filename = GatewayImage.jpegName(for: filename)
            }
            return try await client.attachImage(gatewayId: ref.gatewayId, sessionId: ref.sessionId, profile: profile,
                                         contentBase64: data.base64EncodedString(), filename: filename)
        case .pdf:
            // In local chats, PDFs go whole through `file.attach` as `@file:` references (matching
            // Desktop/Android, avoiding the gateway's 10-image limit). Messaging chats refuse
            // `file.attach`, so render pages off the main actor within the remaining 10-image room.
            if !isMessaging {
                return try await client.attachFile(gatewayId: ref.gatewayId, sessionId: ref.sessionId, profile: profile,
                                            name: file.filename, dataUrl: file.dataURL)
            }
            let maxForPdf = min(PDFPages.maxPages, remainingImageRoom)
            guard maxForPdf > 0 else {
                return AttachmentResult(
                    attachments: [],
                    refText: nil,
                    name: file.filename,
                    message: "Skipped \(file.filename): a message can include at most \(ComposerAttachment.maxImages) images."
                )
            }
            let pdfData = file.data
            let rendered: (pages: [Data], totalCount: Int) = await Task.detached(priority: .userInitiated) {
                (PDFPages.render(pdfData, maxPages: maxForPdf), PDFPages.pageCount(pdfData))
            }.value
            guard isLifecycleActive(lifecycle), gateway(ref.gatewayId) != nil else { throw CancellationError() }
            guard !rendered.pages.isEmpty else {
                let error: HermesError = .Unavailable(message: "Could not read the pages of \(file.filename).")
                throw error
            }
            remainingImageRoom = max(0, remainingImageRoom - rendered.pages.count)
            var rows: [PromptAttachment] = []
            let stem = (file.filename as NSString).deletingPathExtension
            for (index, page) in rendered.pages.enumerated() {
                guard isLifecycleActive(lifecycle), gateway(ref.gatewayId) != nil else { throw CancellationError() }
                let staged = try await client.attachImage(gatewayId: ref.gatewayId, sessionId: ref.sessionId, profile: profile,
                                                          contentBase64: page.base64EncodedString(),
                                                          filename: "\(stem)-page\(index + 1).png")
                rows += staged.attachments
            }
            let note = rendered.totalCount > rendered.pages.count
                ? "Only the first \(rendered.pages.count) pages of \(file.filename) were attached." : nil
            return AttachmentResult(attachments: rows, refText: nil, name: file.filename, message: note)
        case .file:
            return try await client.attachFile(gatewayId: ref.gatewayId, sessionId: ref.sessionId, profile: profile,
                                        name: file.filename, dataUrl: file.dataURL)
        }
    }

    /// A line in the session's transcript (a slash command's answer, `HermesAppModel+Slash.swift`).
    func appendNotice(_ text: String, kind: Notice.Kind = .info, to ref: SessionRef) {
        sessions[ref]?.appendNotice(text, kind: kind)
    }

    /// A `/usage` answer as its own card in the session's transcript (`UsageReportCard`).
    func appendUsageReport(_ text: String, to ref: SessionRef) {
        sessions[ref]?.entries.append(.usage(UsageReport(text: text)))
    }

    // MARK: - Controls

    func interrupt(_ ref: SessionRef) async {
        // From the moment Stop is pressed, a sudo / secret prompt of this turn is not shown.
        sessions[ref]?.interrupted = true
        syncDockBadge(requestAttention: false)
        do {
            try await client.interrupt(gatewayId: ref.gatewayId, sessionId: ref.sessionId, profile: sessions[ref]?.profile)
            sessions[ref]?.abandonTurn(note: Notice.stoppedText, kind: .stopped)
        } catch {
            sessions[ref]?.interrupted = false
            syncDockBadge(requestAttention: false)
            lastError = error.hermesMessage
        }
    }

    /// Stop the focused pane's turn (⌘.).
    func interruptFocused() async {
        guard let ref = focusedTab?.ref else { return }
        await interrupt(ref)
    }

    @discardableResult
    func steer(_ ref: SessionRef, text: String) async -> Bool {
        let text = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return false }
        guard isConnected(ref.gatewayId) else {
            lastError = HermesError.NotConnected.message
            return false
        }
        if isEndedMessagingSession(ref) {
            let platform = messagingPlatform(for: ref) ?? "messaging"
            lastError = "This \(platform) chat is closed."
            return false
        }
        do {
            let status = try await client.steer(gatewayId: ref.gatewayId, sessionId: ref.sessionId, profile: sessions[ref]?.profile, text: text)
            let rejected = status == "rejected"
            sessions[ref]?.appendNotice(rejected ? "The turn did not take the steer." : "Steering: \(text)")
            return !rejected
        } catch {
            lastError = error.hermesMessage
            return false
        }
    }

    func cancelQueued(_ ref: SessionRef, admissionId: String) async {
        do {
            try await client.cancelQueued(gatewayId: ref.gatewayId, sessionId: ref.sessionId, profile: sessions[ref]?.profile, admissionId: admissionId)
            sessions[ref]?.pending.removeAll { $0.admissionId == admissionId }
        } catch {
            lastError = error.hermesMessage
        }
    }

    func replaceQueued(_ ref: SessionRef, admissionId: String, text: String) async {
        do {
            try await client.replaceQueued(gatewayId: ref.gatewayId, sessionId: ref.sessionId, profile: sessions[ref]?.profile,
                                           admissionId: admissionId, text: text)
        } catch {
            lastError = error.hermesMessage
        }
    }

    func steerQueued(_ ref: SessionRef, admissionId: String) async {
        do {
            try await client.steerQueued(gatewayId: ref.gatewayId, sessionId: ref.sessionId, profile: sessions[ref]?.profile, admissionId: admissionId)
        } catch {
            lastError = error.hermesMessage
        }
    }

    // MARK: - Prompts

    func respondApproval(_ request: ApprovalRequest, choice: String) {
        let ref = request.ref
        // Bind the action to the command rendered when the user tapped.
        let captured = request
        // One answer at a time: a second tap while the first is on its way does nothing.
        if case .sending = approvalAnswers[captured.id] { return }
        approvalAnswers[captured.id] = .sending(choice)
        Task {
            do {
                _ = try await client.respondApproval(gatewayId: ref.gatewayId, sessionId: ref.sessionId, promptId: captured.promptId, choice: choice, executionGeneration: captured.executionGeneration)
                approvalAnswers[captured.id] = nil
                sessions[ref]?.resolveApproval(
                    id: captured.id,
                    occurrence: captured.occurrence,
                    executionGeneration: captured.executionGeneration,
                    choice: choice
                )
                withdrawPromptNotification(
                    ref: ref,
                    requestId: captured.promptId,
                    matchingGeneration: captured.executionGeneration
                )
            } catch HermesError.StalePrompt(let message) {
                approvalAnswers[captured.id] = nil
                lastError = message
            } catch {
                // Only the original occurrence may offer Retry.
                if sessions[ref]?.entries.contains(where: { $0.id == captured.id && $0.isPendingRequest }) == true {
                    approvalAnswers[captured.id] = .failed(choice)
                } else {
                    approvalAnswers[captured.id] = nil
                }
            }
        }
    }

    func clarifyLockKey(requestId: String, questionId: String) -> String {
        "\(requestId)::\(questionId)"
    }

    /// `answers == nil` skips (single question) or cancels (batch). Guarded per request so
    /// repeated taps, Submit followed by Skip, or keyboard repeats never send concurrent answers.
    func respondClarify(_ request: ClarifyRequest, answers: [String: String]?) {
        let ref = request.ref
        guard clarifySubmitting.insert(request.id).inserted else { return }
        Task {
            defer { clarifySubmitting.remove(request.id) }
            do {
                try await client.respondClarify(gatewayId: ref.gatewayId, sessionId: ref.sessionId, requestId: request.requestId, answers: answers)
                sessions[ref]?.resolveClarify(requestId: request.requestId, answers.map { .submitted($0) } ?? .cancelled)
                withdrawPromptNotification(ref: ref, requestId: request.requestId)
            } catch {
                lastError = error.hermesMessage
            }
        }
    }

    /// The oldest sudo / secret prompt belonging to a session currently on screen across all
    /// windows, regardless of whether a higher-priority modal currently holds the gate.
    var onScreenSecureInput: SecureInputRequest? {
        var seen = Set<SessionRef>()
        let candidates: [SessionRef]
        if followsNavigation {
            candidates = windowChats.keys.sorted().compactMap { windowChats[$0]?.onScreen.flatMap { tab($0)?.ref } }
        } else {
            candidates = [focusedTab?.ref, selectedTab?.ref, splitTab?.ref].compactMap { $0 }
        }
        for ref in candidates where seen.insert(ref).inserted {
            // Held back while a stopped turn winds down (`SessionState.interrupted`).
            if let request = sessionMarks[ref]?.secureInput { return request }
        }
        return nil
    }

    /// The sudo / secret prompt for the session currently on screen in `window` (so independent
    /// iPad windows do not block one another's chat prompts).
    func onScreenSecureInput(inWindow window: String) -> SecureInputRequest? {
        if followsNavigation {
            guard let tabId = windowChats[window]?.onScreen, let ref = tab(tabId)?.ref else { return nil }
            return sessionMarks[ref]?.secureInput
        }
        var seen = Set<SessionRef>()
        for ref in [focusedTab?.ref, selectedTab?.ref, splitTab?.ref].compactMap({ $0 }) where seen.insert(ref).inserted {
            if let request = sessionMarks[ref]?.secureInput { return request }
        }
        return nil
    }

    /// Any sudo / secret prompt currently active in a modal sheet or waiting on screen (prefers
    /// the most recently activated window first, then other registered windows).
    var presentedSecureInput: SecureInputRequest? {
        for window in windowActivationOrder.reversed() {
            if case .secureInput(let request) = activeModal(window: window) {
                return request
            }
        }
        for window in windowModals.keys.sorted() where !windowActivationOrder.contains(window) {
            if case .secureInput(let request) = activeModal(window: window) {
                return request
            }
        }
        if followsNavigation {
            for window in windowActivationOrder.reversed() {
                if let request = onScreenSecureInput(inWindow: window) {
                    return request
                }
            }
            return nil
        }
        return onScreenSecureInput
    }

    /// Any open or tracked session waiting on a sudo / secret prompt (preferring an on-screen
    /// session first), surfaced directly over full-screen covers like Bot Screen even when no
    /// chat tab is focused.
    var pendingSecureInput: SecureInputRequest? {
        if let onScreen = onScreenSecureInput { return onScreen }
        for ref in tabs.compactMap(\.ref) {
            if let request = sessionMarks[ref]?.secureInput { return request }
        }
        return sessionMarks.values.compactMap(\.secureInput).first
    }

    /// Answer a sudo / secret prompt (`ValueResult`). `""` is Cancel, as desktop's dialogs answer
    /// it (`prompt-overlays.tsx:96-103,206-212`). A prompt answered or withdrawn meanwhile is just
    /// closed; any other failure keeps it so the user can try again.
    func respondSecureInput(_ request: SecureInputRequest, value: String) async {
        let ref = request.ref
        guard secureInputsBusy.insert(request.requestId).inserted else { return }
        defer { secureInputsBusy.remove(request.requestId) }
        do {
            switch request.kind {
            case .sudo: try await client.respondSudo(gatewayId: ref.gatewayId, requestId: request.requestId, password: value)
            case .secret: try await client.respondSecret(gatewayId: ref.gatewayId, requestId: request.requestId, value: value)
            }
            sessions[ref]?.secureInputs.removeAll { $0.requestId == request.requestId }
            withdrawPromptNotification(ref: ref, requestId: request.requestId)
        } catch HermesError.Unavailable {
            sessions[ref]?.secureInputs.removeAll { $0.requestId == request.requestId }
            withdrawPromptNotification(ref: ref, requestId: request.requestId)
        } catch {
            if case .sudo = request.kind {
                lastError = "Could not send sudo password: \(error.hermesMessage)"
            } else {
                lastError = "Could not send secret: \(error.hermesMessage)"
            }
        }
    }

    /// Put a sudo / secret sheet away without answering it (the owner swiped it down): its card
    /// stays in the thread and the pending bar brings it back.
    func hideSecureInput(_ request: SecureInputRequest) {
        guard sessions[request.ref]?.secureInputs.contains(where: { $0.requestId == request.requestId }) == true else { return }
        sessions[request.ref]?.hiddenSecureInputs.insert(request.requestId)
    }

    /// Bring a put-away sheet back: "Enter password…" on its card, View on the pending bar.
    func showSecureInput(_ request: SecureInputRequest) {
        guard sessions[request.ref]?.hiddenSecureInputs.contains(request.requestId) == true else { return }
        sessions[request.ref]?.hiddenSecureInputs.remove(request.requestId)
    }

    /// Lock one answer of a batch clarify as soon as the user gives it. Guarded per question and
    /// suppressed while the request's final submission/skip is in flight.
    func lockClarifyAnswer(_ request: ClarifyRequest, questionId: String, answer: String) {
        let ref = request.ref
        let lockKey = clarifyLockKey(requestId: request.id, questionId: questionId)
        guard !clarifySubmitting.contains(request.id),
              clarifyLocking.insert(lockKey).inserted else { return }
        Task {
            defer { clarifyLocking.remove(lockKey) }
            do {
                try await client.lockClarifyAnswer(gatewayId: ref.gatewayId, requestId: request.requestId, questionId: questionId, answer: answer)
                sessions[ref]?.lockClarify(requestId: request.requestId, questionId: questionId, answer: answer)
            } catch {
                lastError = error.hermesMessage
            }
        }
    }

    // MARK: - Model, reasoning, approvals mode

    func loadModelOptions(gatewayId: String, sessionId: String?, profile: String? = nil) async {
        guard !isShutDown, isConnected(gatewayId) else { return }
        let lifecycle = lifecycleGeneration
        do {
            let options = try await client.modelOptions(gatewayId: gatewayId, sessionId: sessionId, profile: profile)
            guard isLifecycleActive(lifecycle), gateway(gatewayId) != nil else { return }
            modelOptions[gatewayId] = options
        } catch {
            guard isLifecycleActive(lifecycle), gateway(gatewayId) != nil else { return }
            lastError = error.hermesMessage
        }
    }

    static let hidesNousModelsKey = "models.hideNous"

    /// Hide Nous Research's models in the model pickers, or show them again; kept on this device.
    func setHidesNousModels(_ hidden: Bool) {
        guard hidesNousModels != hidden else { return }
        hidesNousModels = hidden
        defaults.set(hidden, forKey: Self.hidesNousModelsKey)
    }

    static let trustedLinkSitesKey = "trustedLinkSites"

    /// Let links in chats to `site` and its subdomains open without asking; kept on this device.
    func trustLinkSite(_ site: String) {
        guard !site.isEmpty, !trustedLinkSites.contains(site) else { return }
        trustedLinkSites = (trustedLinkSites + [site]).sorted()
        defaults.set(trustedLinkSites, forKey: Self.trustedLinkSitesKey)
    }

    /// Make links to `site` ask again.
    func removeTrustedLinkSite(_ site: String) {
        guard trustedLinkSites.contains(site) else { return }
        trustedLinkSites.removeAll { $0 == site }
        defaults.set(trustedLinkSites, forKey: Self.trustedLinkSitesKey)
    }

    /// Pick the model for a new chat; it takes effect when the first message creates the session.
    func setDraftModel(_ tabId: ChatTab.ID, model: String, provider: String?) {
        guard let i = tabs.firstIndex(where: { $0.id == tabId }), tabs[i].sessionId == nil,
              !draftIdentityLocked(phase: draftPhases[tabId] ?? .draft) else { return }
        tabs[i].draft.model = model
        tabs[i].draft.provider = provider
        savePersistedDraft(for: tabId)
    }

    /// Reasoning effort for a new chat; `nil` keeps the gateway's default.
    func setDraftReasoning(_ tabId: ChatTab.ID, effort: String?) {
        guard let i = tabs.firstIndex(where: { $0.id == tabId }), tabs[i].sessionId == nil,
              !draftIdentityLocked(phase: draftPhases[tabId] ?? .draft) else { return }
        tabs[i].draft.reasoning = effort
        savePersistedDraft(for: tabId)
    }

    func setDraftFast(_ tabId: ChatTab.ID, enabled: Bool) {
        guard let i = tabs.firstIndex(where: { $0.id == tabId }), tabs[i].sessionId == nil,
              !draftIdentityLocked(phase: draftPhases[tabId] ?? .draft) else { return }
        tabs[i].draft.fast = enabled
        savePersistedDraft(for: tabId)
    }

    /// Switch the session's model; a guarded target asks first (`modelConfirmation`).
    func setModel(_ ref: SessionRef, model: String, provider: String?, confirmed: Bool = false) async {
        do {
            let outcome = try await client.setModel(gatewayId: ref.gatewayId, sessionId: ref.sessionId, profile: sessions[ref]?.profile,
                                                    model: model, provider: provider, confirmed: confirmed)
            switch outcome.status {
            case "confirmation_required":
                modelConfirmation = ModelConfirmation(ref: ref, model: model, provider: provider,
                                                      message: outcome.confirmMessage ?? "Switch to \(model)?")
            case "deferred":
                sessions[ref]?.appendNotice("\(model) will be used from the next turn.")
            default:
                var info = sessions[ref]?.info ?? .empty
                info.model = model
                if let provider { info.provider = provider }
                sessions[ref]?.info = info
            }
        } catch {
            lastError = error.hermesMessage
        }
    }

    func confirmModelSwitch(_ confirmed: ModelConfirmation? = nil) async {
        guard let pending = confirmed ?? modelConfirmation else { return }
        modelConfirmation = nil
        await setModel(pending.ref, model: pending.model, provider: pending.provider, confirmed: true)
    }

    func setReasoning(_ ref: SessionRef, effort: String) async {
        do {
            _ = try await client.setReasoning(gatewayId: ref.gatewayId, sessionId: ref.sessionId, profile: sessions[ref]?.profile, effort: effort)
            sessions[ref]?.info.reasoningEffort = effort
        } catch {
            lastError = error.hermesMessage
        }
    }

    func setFast(_ ref: SessionRef, enabled: Bool) async {
        do {
            try await client.setFast(gatewayId: ref.gatewayId, sessionId: ref.sessionId, profile: sessions[ref]?.profile, enabled: enabled)
            sessions[ref]?.info.fast = enabled
        } catch {
            lastError = error.hermesMessage
        }
    }

    func setApprovalMode(_ ref: SessionRef, mode: String) async {
        do {
            try await client.setApprovalMode(gatewayId: ref.gatewayId, sessionId: ref.sessionId, profile: sessions[ref]?.profile, mode: mode)
            sessions[ref]?.info.approvalMode = mode
        } catch {
            lastError = error.hermesMessage
        }
    }

    // MARK: - Command palette

    /// Everything ⌘K offers: sessions, gateways, slash commands, app actions.
    func paletteItems() -> [PaletteItem] {
        var items: [PaletteItem] = [
            PaletteItem(id: "new", title: "New Session", subtitle: activeGateway.map { "on \($0.name)" },
                        systemImage: "square.and.pencil", action: .newSession(gatewayId: nil)),
            PaletteItem(id: "switch", title: "Switch Gateway…", subtitle: nil, systemImage: "server.rack", action: .switchGateway),
        ]
        if focusedIsRunning {  // the marks, not the session: the palette need not redraw per streamed chunk
            items.append(PaletteItem(id: "stop", title: "Stop Generating", subtitle: nil, systemImage: "stop.circle", action: .stop))
        }
        if let target = focusedTarget {
            let on = "“\(target.title)”"
            items += [
                PaletteItem(id: "rename", title: "Rename Session…", subtitle: on, systemImage: "pencil", action: .renameSession),
                PaletteItem(id: "branch", title: "Branch Session", subtitle: on, systemImage: "arrow.triangle.branch", action: .branchSession),
                PaletteItem(id: "compress", title: "Compress Context…", subtitle: on, systemImage: "rectangle.compress.vertical", action: .compressSession),
                PaletteItem(id: "undo", title: "Undo Last Turn…", subtitle: on, systemImage: "arrow.uturn.backward", action: .undoTurn),
                PaletteItem(id: "archive", title: "Archive Session", subtitle: on, systemImage: "archivebox", action: .archiveSession),
                PaletteItem(id: "delete", title: "Delete Session…", subtitle: on, systemImage: "trash", action: .deleteSession),
            ]
        }
        if tabs.count > 1 {
            items.append(splitTabId == nil
                ? PaletteItem(id: "split", title: "Split Workspace", subtitle: "Show another tab beside this one", systemImage: "rectangle.split.2x1", action: .toggleSplit)
                : PaletteItem(id: "split", title: "Close Split", subtitle: nil, systemImage: "rectangle", action: .toggleSplit))
        }
        if let gatewayId = focusedTab?.gatewayId ?? activeGateway?.id, isConnected(gatewayId) {
            let profile = focusedTab?.profile ?? selectedProfile(for: gatewayId)
            items.append(PaletteItem(id: "new-project", title: "New Project…", subtitle: "\(gateway(gatewayId)?.name ?? gatewayId) · \(profile)",
                                     systemImage: "folder.badge.plus", action: .newProject(ProfileScope(gatewayId: gatewayId, profile: profile))))
        }
        let listed = Set(listedGateways.map(\.id))
        for gateway in gateways {
            if !gateway.isActive {
                let subtitle = gateway.paused ? "Paused · \(gateway.addressSummary)" : gateway.addressSummary
                items.append(PaletteItem(id: "focus-\(gateway.id)", title: "Focus \(gateway.name)", subtitle: subtitle,
                                         systemImage: gateway.connectionSystemImage, action: .focusGateway(gateway.id)))
            }
            if gateway.paused {
                items.append(PaletteItem(id: "resume-\(gateway.id)", title: "Resume \(gateway.name)", subtitle: "Paused",
                                         systemImage: "play.circle", action: .setPaused(gateway.id, false)))
            } else {
                if gateway.isSignedOutPassword {
                    items.append(PaletteItem(id: "sign-in-\(gateway.id)", title: "Sign in to \(gateway.name)", subtitle: "Signed out",
                                             systemImage: "person.badge.key", action: .reconnect(gateway.id)))
                } else {
                    items.append(PaletteItem(id: "reconnect-\(gateway.id)", title: "Reconnect \(gateway.name)", subtitle: nil,
                                             systemImage: "arrow.clockwise", action: .reconnect(gateway.id)))
                }
                items.append(PaletteItem(id: "pause-\(gateway.id)", title: "Pause \(gateway.name)", subtitle: nil,
                                         systemImage: "pause.circle", action: .setPaused(gateway.id, true)))
            }
            for group in sidebar[gateway.id] ?? [] where listed.contains(gateway.id) {
                for row in group.sessions {
                    let ref = SessionRef(gatewayId: gateway.id, sessionId: row.sessionId)
                    items.append(PaletteItem(id: "open-\(gateway.id)-\(row.sessionId)", title: title(for: ref, fallback: row.title),
                                             subtitle: "\(gateway.name) · \(group.profile.name)", systemImage: "bubble.left",
                                             action: .openSession(ref, profile: group.profile.name, title: row.title)))
                }
            }
        }
        if let gatewayId = focusedTab?.gatewayId ?? activeGateway?.id {
            let catalog = commands[gatewayId] ?? []
            for command in catalog where slashCommandOffered(command: command.name, catalog: catalog) {
                items.append(PaletteItem(id: "cmd-\(command.name)", title: command.name, subtitle: command.description,
                                         systemImage: "chevron.right.square", action: .insertCommand(command.name)))
            }
        }
        // Hermes Bots' palette item (`plugin.tsx:738-752`).
        items.append(PaletteItem(id: "hermes-bots.new-agent", title: "New bot…", subtitle: "Bot, agent, profile, teammate",
                                 systemImage: "person.crop.circle.badge.plus", action: .newBot))
        if canShowCapabilities {
            items.append(PaletteItem(id: "capabilities", title: "Capabilities…", subtitle: "Skills, plugins, connectors, MCP, tools",
                                     systemImage: "puzzlepiece.extension", action: .openCapabilities))
            items.append(PaletteItem(id: "commandCenter", title: "Command Center…", subtitle: "Gateway status, logs, system stats, usage, curator",
                                     systemImage: "waveform.path.ecg.rectangle", action: .openCommandCenter))
            items.append(PaletteItem(id: "sessionImport", title: "Import External Sessions…", subtitle: "Browse and import Claude Code or Codex sessions",
                                     systemImage: "square.and.arrow.down", action: .openSessionImport))
            if let gatewayId = focusedTab?.gatewayId ?? activeGateway?.id, hasRestAccess(gatewayId) {
                items.append(PaletteItem(id: "starmap", title: "Star Map…", subtitle: "Constellation of learned skills and memory",
                                         systemImage: "sparkles", action: .openStarmap))
            }
        }
        items.append(PaletteItem(id: "quickEntry", title: "Quick Entry…", subtitle: "Open floating prompt overlay",
                                 systemImage: "bolt.horizontal.circle", action: .openQuickEntry))
        items.append(PaletteItem(id: "hud", title: "HUD Overlay…", subtitle: "Open floating HUD chat window",
                                 systemImage: "macwindow.on.rectangle", action: .openHud))
        items.append(PaletteItem(id: "settings.profiles", title: "Profiles…", subtitle: "Manage agent profiles and SOUL.md", systemImage: "person.2", action: .openSettingsPane(.profiles)))
        items.append(PaletteItem(id: "settings.cronManage", title: "Cron Jobs…", subtitle: "Schedule jobs, blueprints, and run history", systemImage: "clock.arrow.2.circlepath", action: .openSettingsPane(.cronManage)))
        items.append(PaletteItem(id: "settings.memory", title: "Memory & Curator…", subtitle: "Memory layers, external providers, and curator", systemImage: "brain.head.profile", action: .openSettingsPane(.memory)))
        items.append(PaletteItem(id: "settings.delegation", title: "Delegation Routing…", subtitle: "Subagent backends, model routes, and profile routes", systemImage: "arrow.triangle.branch", action: .openSettingsPane(.delegation)))
        items.append(PaletteItem(id: "settings.messaging", title: "Messaging & Pairing…", subtitle: "Platforms, Team Relay, Telegram QR, and DM pairing", systemImage: "message.badge", action: .openSettingsPane(.messaging)))
        items.append(PaletteItem(id: "settings.webhooks", title: "Webhooks…", subtitle: "Inbound signed webhook routes", systemImage: "antenna.radiowaves.left.and.right", action: .openSettingsPane(.webhooks)))
        items.append(PaletteItem(id: "settings.vault", title: "Credential Vault…", subtitle: "Stored logins, cards, addresses, and password managers", systemImage: "lock.shield.fill", action: .openSettingsPane(.vault)))
        items.append(PaletteItem(id: "settings.billing", title: "Billing & Plan…", subtitle: "Credits, top-up, Auto-Reload, and subscription tiers", systemImage: "creditcard", action: .openSettingsPane(.billing)))
        items.append(PaletteItem(id: "settings", title: "Settings…", subtitle: nil, systemImage: "gearshape", action: .openSettings))
        return items
    }

    func perform(_ action: PaletteItem.Action) {
        isCommandPalettePresented = false
        switch action {
        case .newSession(let gatewayId): newSession(gatewayId: gatewayId)
        case .focusGateway(let id): selectGateway(id: id)
        case .switchGateway: isGatewaySwitcherPresented = true
        case .reconnect(let id):
            if isGatewaySignedOutPassword(id) { presentGatewayEditor(.edit(gatewayId: id)) }
            else { _ = startConnectTask(gatewayId: id) }
        case let .setPaused(id, paused):
            toggleGatewayPaused(id: id, paused: paused)
        case let .openSession(ref, profile, title): openSession(gatewayId: ref.gatewayId, sessionId: ref.sessionId, profile: profile, title: title)
        case .insertCommand(let name): insertIntoComposer(name + " ")
        case .stop: Task { await interruptFocused() }
        case .openSettings: break
        case .openSettingsPane(let pane): openSettingsPane(pane)
        case .renameSession: if let t = focusedTarget { requestRename(t) }
        case .branchSession: if let t = focusedTarget { Task { await branch(t) } }
        case .compressSession: if let t = focusedTarget { requestConfirmation(.compress(t)) }
        case .undoTurn: if let t = focusedTarget { requestConfirmation(.undo(t)) }
        case .archiveSession: if let t = focusedTarget { Task { await setArchived(t, true) } }
        case .deleteSession: if let t = focusedTarget { requestConfirmation(.deleteSession(t)) }
        case .toggleSplit:
            if splitTabId != nil {
                closeSplit()
            } else if let other = tabs.last(where: { $0.id != selectedTabId }) {
                openInSplit(other.id)
            }
        case .newProject(let scope): requestProjectEditor(.create(scope))
        case .newBot: newBotFromPalette()
        case .openCapabilities: showCapabilities()
        case .openCommandCenter: showCommandCenter()
        case .openSessionImport: showSessionImport()
        case .openStarmap: showStarmap()
        case .openQuickEntry:
            openQuickEntry()
            openOverlayWindow?(OverlayWindowId.quickEntry)
        case .openHud:
            openHud()
            openOverlayWindow?(OverlayWindowId.hud)
        }
    }

    /// The focused pane's session, as session actions name it.
    var focusedTarget: SessionTarget? {
        guard let tab = focusedTab, let ref = tab.ref else { return nil }
        return SessionTarget(ref: ref, profile: tab.profile, title: title(for: ref, fallback: nil))
    }

    // MARK: - Core events

    func apply(_ event: BridgeEvent) {
        guard !isShutDown else { return }
        switch event {
        case let .connection(gatewayId, status):
            if isGatewayPaused(gatewayId) {
                if case .disconnected = status {
                    setConnectionState(.disconnected, for: gatewayId)
                }
                return
            }
            let previous = state(for: gatewayId)
            switch status {
            case .disconnected:
                // `disconnect` already set the state shown.
                if case .connected = previous { setConnectionState(.disconnected, for: gatewayId) }
                dropPreviewForwards(gatewayId)
                suspendVoiceForConnectionLoss(gatewayId: gatewayId)
                onKanbanGatewayInactive(gatewayId)
            case .connecting:
                setConnectionState(.connecting, for: gatewayId)
            case .connected:
                setConnectionState(.connected, for: gatewayId)
                // A pending P2P pairing is confirmed, or a previously unreadable secret store recovered.
                if let g = gateway(gatewayId), g.p2pPending || g.tokenUnreadableReason != nil { reloadGateways() }
                onPreviewGatewayConnected(gatewayId)
                if previous != .connected, previous != .connecting {
                    // The core redialled by itself: sessions were replayed and re-attached.
                    Task { await didConnect(gatewayId: gatewayId) }
                }
            case let .reconnecting(attempt, delayMs, message):
                setConnectionState(.reconnecting(attempt: Int(attempt), message: message), for: gatewayId, delayMs: delayMs)
                dropPreviewForwards(gatewayId)
                suspendVoiceForConnectionLoss(gatewayId: gatewayId)
                onKanbanGatewayInactive(gatewayId)
            case .failed(let message):
                if gateway(gatewayId)?.isP2P == true && (p2pTasks.suspended || !p2pTasks.awake) {
                    setConnectionState(.reconnecting(attempt: 0, message: ""), for: gatewayId)
                    onKanbanGatewayInactive(gatewayId)
                    break
                }
                if gateway(gatewayId)?.credential == .password { reloadGateways() }
                dropPreviewForwards(gatewayId)
                stopVoiceOnDisconnect(gatewayId: gatewayId)
                setConnectionState(.failed(message: message), for: gatewayId)
                onKanbanGatewayInactive(gatewayId)
                for ref in sessions.keys where ref.gatewayId == gatewayId {
                    sessions[ref]?.abandonTurn(note: nil)
                }
            }

        case let .session(ref, sessionEvent):
            guard !isGatewayPaused(ref.gatewayId) else { return }
            if case let .modelConfirmationRequired(model, provider, message) = sessionEvent {
                modelConfirmation = ModelConfirmation(ref: ref, model: model, provider: provider,
                                                      message: message ?? "Switch to \(model)?")
                return
            }
            // Only sessions the app has open: a closed tab's late frames must not recreate it.
            guard var state = sessions[ref] else { return }
            // Its history is being read: applied on top of the snapshot (`finishOpening`).
            if openingEvents[ref] != nil {
                // The gap itself requests another read. Queue it now, while the stream is
                // still buffered; draining a prefix before acting on the gap would lose it.
                if case .replayGap = sessionEvent {
                    rereads.insert(ref)
                } else {
                    openingEvents[ref]?.append(sessionEvent)
                }
                return
            }
            let wasRunning = state.isRunning
            let wasUnread = state.unread
            let onScreen = isOnScreen(ref)

            // Hot path for streaming text & reasoning deltas: avoid full-dictionary mark rebuilds,
            // dock badge scans, and non-streaming view invalidations.
            let isStreamingChunk: Bool = switch sessionEvent {
            case .messageDelta, .reasoning: true
            default: false
            }
            if isStreamingChunk {
                state.apply(sessionEvent)
                if !onScreen, Self.isActivity(sessionEvent) { state.unread = true }
                suppressSessionsDidSet = true
                sessions[ref] = state
                suppressSessionsDidSet = false
                if let box = sessionBoxes[ref] {
                    box.syncStreamingOnly(from: state)
                } else {
                    sessionBoxes[ref] = SessionBox(state)
                }
                if wasRunning != state.isRunning || wasUnread != state.unread {
                    let mark = SessionMark(state)
                    if sessionMarks[ref] != mark { sessionMarks[ref] = mark }
                }
                hudObserveSessionEvent(ref: ref, wasRunning: wasRunning, nowRunning: state.isRunning, event: sessionEvent)
                return
            }

            let preparedPrompt = preparePromptNotification(for: sessionEvent, in: state, ref: ref)
            state.apply(sessionEvent)
            localCache.updateFailure(after: sessionEvent, state: state)
            if !onScreen, Self.isActivity(sessionEvent) { state.unread = true }
            sessions[ref] = state
            hudObserveSessionEvent(ref: ref, wasRunning: wasRunning, nowRunning: state.isRunning, event: sessionEvent)
            railDidReceive(ref, sessionEvent)
            handleSessionNotification(for: ref, event: sessionEvent, prepared: preparedPrompt, onScreen: onScreen)
            if case .replayGap = sessionEvent, isConnected(ref.gatewayId) {
                Task { await resync(ref) }
            }
            if wasRunning && !state.isRunning { scheduleSidebarRefresh(ref.gatewayId) }
            if voice.readAloudEnabled,
               case let .messageComplete(text, status, _, _, _, _, _) = sessionEvent,
               status == "complete" {
                let candidate: String? = if let text, !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    text
                } else if case let .message(msg)? = state.entries.last, msg.role == .assistant {
                    msg.text
                } else {
                    nil
                }
                if let spoken = candidate {
                    let profile = tabs.first { $0.ref == ref }?.profile
                    Task { await speakReply(spoken, gatewayId: ref.gatewayId, profile: profile) }
                }
            }
            if Self.syncsPetAndLanguagePacks, focusedTab?.ref == ref, case let .messageComplete(_, status, _, _, _, _, _) = sessionEvent {
                if status == "error" {
                    triggerPetBeat(.failed)
                } else if status == "complete" {
                    triggerPetBeat(.wave)
                }
            }

        case let .gateway(gatewayId, type, payloadJson):
            guard !isGatewayPaused(gatewayId) else { return }
            // Desktop's change-watcher routing (`gateway-event/lifecycle.ts:77-104`).
            switch type {
            case "gateway.ready":
                changeEvents[gatewayId] = LiveSync.changeEvents(inReady: payloadJson)
            case "sessions.changed":
                scheduleSidebarRefresh(gatewayId)
                // The Projects tab is not a sidebar mode on iOS: its views on screen count too.
                if preferences.sidebarGrouping == .project || preferences.sidebarMode == .projects || projectsViewsShown > 0 {
                    scheduleProjectRefresh(gatewayId)
                }
                // A bot's activity (its hidden Bot Chat included) rides the roster's session fields.
                // Desktop polls the roster while its pane is shown and has no profile event (the
                // contract names none); here the change event also re-reads it then.
                // On iOS the Bots tab is not a sidebar mode: a Bot Chat on screen counts too.
                if preferences.sidebarMode == .bots || selectedTab?.ref.flatMap({ botForChat($0) }) != nil {
                    botRosterChanged(gatewayId)
                }
            case "session.reclaimed":
                // The runtime behind an open Bot Chat was reaped: re-resume it in place
                // (`plugin.tsx:642-705`), never minting.
                botChatReclaimed(gatewayId: gatewayId, payloadJson: payloadJson)
            case "projects.changed":
                scheduleProjectRefresh(gatewayId)
            case "groups.changed":
                // A room's log, tasks or live status moved (`change_watcher._groups_changed_payload`).
                groupsChanged(gatewayId: gatewayId, payloadJson: payloadJson)
            case "cron.changed":
                // `cron/jobs.json` moved (a run, an edit, a scheduler tick's bookkeeping): the job
                // list and an open runs list, once a burst settles.
                scheduleCronRefresh(gatewayId)
            case "platforms.changed":
                // `gateway_state.json` moved, which in-flight bookkeeping does as often as every 5 s
                // (`change_watcher.py:473,486`). Read by Settings -> Messaging (`SettingsMessagingPane`).
                platformsChangeTick[gatewayId, default: 0] += 1
            case "pairing.changed":
                // Read by Settings -> Messaging & Pairing (`SettingsMessagingPane`).
                pairingChangeTick[gatewayId, default: 0] += 1
            case "display.status", "display.lease":
                // Bot Screen: a screen started / stopped, or its lease moved (`HermesAppModel+Screen.swift`).
                screenGatewayEvent(gatewayId: gatewayId, type: type, payloadJson: payloadJson)
            case "billing.step_up.verification":
                // Billing step-up browser verification link + device user code (`use-step-up.ts`).
                billingGatewayEvent(gatewayId: gatewayId, payloadJson: payloadJson)
            case "wake.detected":
                handleWakeDetected(gatewayId: gatewayId, payloadJson: payloadJson)
            case "pet.changed", "pet.generate.progress", "pet.hatch.progress":
                if Self.syncsPetAndLanguagePacks {
                    handlePetGatewayEvent(gatewayId: gatewayId, type: type, payloadJson: payloadJson)
                }
            case "agent.terminal.output", "terminal.close":
                // Unscoped terminal events (fallback when a gateway omits `session_id`): deliver to
                // any open Activity pane on this gateway tracking that process id.
                if let data = payloadJson.data(using: .utf8),
                   let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
                   let processId = obj["process_id"] as? String, !processId.isEmpty {
                    let event: SessionEvent = type == "agent.terminal.output"
                        ? .agentTerminalOutput(processId: processId, chunk: obj["chunk"] as? String ?? "")
                        : .terminalClose(processId: processId)
                    for ref in sessions.keys where ref.gatewayId == gatewayId {
                        let tracks = rail.activity[ref]?.processes?.value?.contains(where: { $0.processId == processId }) ?? false
                        let hasStream = rail.activity[ref]?.terminalStreams.snapshot(for: processId) != nil
                        if tracks || hasStream {
                            railDidReceive(ref, event)
                        }
                    }
                }
            default:
                break
            }
        }
    }

    /// `cron.changed` comes in bursts (the watcher looks each second, `change_watcher.py:468`):
    /// read the jobs once after a short pause, and bump the tick open runs lists re-read on.
    func scheduleCronRefresh(_ gatewayId: String) {
        guard !isShutDown else { return }
        let lifecycle = lifecycleGeneration
        cronRefresh[gatewayId]?.cancel()
        cronRefresh[gatewayId] = Task { [weak self] in
            try? await Task.sleep(for: LiveSync.changeDebounce)
            guard !Task.isCancelled, let self, self.isLifecycleActive(lifecycle) else { return }
            self.cronChangeTick[gatewayId, default: 0] += 1
            self.askForCronJobs(gatewayId: gatewayId, force: true)
        }
    }

    /// `projects.changed` arrives in bursts too.
    func scheduleProjectRefresh(_ gatewayId: String) {
        guard !isShutDown else { return }
        let lifecycle = lifecycleGeneration
        projectRefresh[gatewayId]?.cancel()
        projectRefresh[gatewayId] = Task { [weak self] in
            try? await Task.sleep(for: LiveSync.changeDebounce)
            guard !Task.isCancelled, let self, self.isLifecycleActive(lifecycle) else { return }
            await self.refreshProjects(gatewayId: gatewayId)
        }
    }

    // MARK: - Preferences

    func setInspectorVisible(_ visible: Bool) {
        preferences.inspectorVisible = visible
        preferences.save(to: defaults)
        syncPreviewActivity(reconcileNow: visible)
    }

    /// Show `pane` in the right rail (opening the rail) and remember it.
    func setRailPane(_ pane: RailPane) {
        preferences.railPane = pane
        preferences.inspectorVisible = true
        preferences.save(to: defaults)
        syncPreviewActivity(reconcileNow: pane == .preview)
    }

    /// Change and save the preferences (extensions in other files).
    func updatePreferences(_ change: (inout WorkspacePreferences) -> Void) {
        var next = preferences
        change(&next)
        guard next != preferences else { return }
        preferences = next
        preferences.save(to: defaults)
    }

    var sidebarShowsAllGateways: Bool { preferences.sidebarShowsAllGateways }

    /// The gateways the phone's lists show (Chats, Projects, Telegram, Bots, search, the palette's
    /// chats, Archived Chats): the focused one, or every one when the owner picked All Gateways
    /// (the Mac's Bots pane narrowed the same way, `botSections`).
    var listedGateways: [GatewayConfig] {
        guard !sidebarShowsAllGateways, gateways.count > 1, let active = activeGateway else { return gateways }
        return [active]
    }

    func isListed(_ gatewayId: String) -> Bool {
        listedGateways.contains { $0.id == gatewayId }
    }

    func setSidebarShowsAllGateways(_ showAll: Bool) {
        updatePreferences { $0.sidebarShowsAllGateways = showAll }
        if showAll {
            onKanbanScopeChanged()
        }
    }

    func isSidebarExpanded(_ key: String, default defaultValue: Bool = true) -> Bool {
        preferences.sidebarExpanded[key] ?? defaultValue
    }

    func setSidebarExpanded(_ key: String, _ expanded: Bool, default defaultValue: Bool = true) {
        updatePreferences { p in
            if expanded == defaultValue {
                p.sidebarExpanded.removeValue(forKey: key)
            } else {
                p.sidebarExpanded[key] = expanded
            }
        }
    }

    func setSidebarGrouping(_ grouping: SidebarGrouping) {
        guard preferences.sidebarGrouping != grouping else { return }
        preferences.sidebarGrouping = grouping
        preferences.save(to: defaults)
        if grouping == .project {
            for gateway in gateways where isConnected(gateway.id) {
                Task { await refreshProjects(gatewayId: gateway.id) }
            }
        }
    }

    static func isActivity(_ event: SessionEvent) -> Bool {
        switch event {
        case .messageComplete, .approvalRequested, .clarifyRequested, .sudoRequested, .secretRequested, .sideTaskComplete: true
        default: false
        }
    }

    // MARK: - Session management (Phase 2)

    /// A sidebar row or tab as session actions name it.
    func target(_ ref: SessionRef, profile: String, title fallback: String?) -> SessionTarget {
        SessionTarget(ref: ref, profile: profile, title: title(for: ref, fallback: fallback))
    }

    /// A sheet opened while a prompt occupies the window waits until the prompt is answered.
    var opensSheetsNow: Bool { (presentedSecureInput == nil && sshPrompts.isEmpty) || hasOpenSheet }

    func requestRename(_ target: SessionTarget) {
        guard opensSheetsNow else { return }
        renameRequest = .session(target)
    }

    func requestRenameProject(_ scope: ProfileScope, projectId: String, name: String) {
        guard opensSheetsNow else { return }
        renameRequest = .project(scope, projectId: projectId, name: name)
    }

    /// The project editor (create, add folder), per-window and behind the same guard as every sheet.
    func requestProjectEditor(_ request: ProjectEditorRequest, inWindow window: String? = nil) {
        guard !isShutDown, opensSheetsNow, gateway(request.scope.gatewayId) != nil else { return }
        enqueuePerWindowModal(.projectEditor(request), inWindow: window)
    }

    /// Hand off directly from `ProjectFoldersSheet` ("Add Folder") to `ProjectEditorSheet` in the
    /// same window: queues `projectEditor` before dismissing `projectFolders`, so a mounted folders
    /// sheet raises that window's dismissal fence and `modalDidDismiss` presents `ProjectEditorSheet`
    /// behind any higher-priority prompts without disturbing other windows.
    func switchProjectFoldersToEditor(_ request: ProjectEditorRequest, inWindow window: String? = nil) {
        guard !isShutDown, gateway(request.scope.gatewayId) != nil else { return }
        let hostWin: String? = {
            if let window, !window.isEmpty { return window }
            return windowContainingModal { if case .projectFolders = $0 { return true }; return false }
                ?? activeModalWindowId
        }()
        if let hostWin {
            guard !closedModalWindows.contains(hostWin) else { return }
            enqueuePerWindowModal(.projectEditor(request), inWindow: hostWin, promoteIfIdle: false)
            dismissProjectFolders(inWindow: hostWin)
            advanceModalQueueIfIdle(inWindow: hostWin)
        } else {
            dismissProjectFolders(inWindow: nil)
            enqueuePerWindowModal(.projectEditor(request), inWindow: nil)
        }
    }

    /// A project's folders sheet, per-window and behind the same guard.
    func requestProjectFolders(_ request: ProjectFoldersRequest, inWindow window: String? = nil) {
        guard !isShutDown, opensSheetsNow, gateway(request.scope.gatewayId) != nil else { return }
        enqueuePerWindowModal(.projectFolders(request), inWindow: window)
    }

    func requestConfirmation(_ kind: PendingConfirmation.Kind) {
        guard opensSheetsNow else { return }
        pendingConfirmation = PendingConfirmation(kind: kind)
    }

    /// The user confirmed `confirmation` (Compress may carry a focus topic).
    func confirm(_ confirmation: PendingConfirmation, focus: String? = nil) async {
        if pendingConfirmation?.id == confirmation.id { pendingConfirmation = nil }
        switch confirmation.kind {
        case .deleteSession(let t): await delete(t)
        case .compress(let t): await compress(t, focus: focus)
        case .undo(let t): await undo(t)
        case let .rewind(t, rowId, _): await rewind(t, to: rowId)
        case let .deleteProject(scope, id, name): await deleteProject(scope, projectId: id, name: name)
        case let .killProcess(t, id, _): await killProcess(t, processId: id)
        case .stopAllProcesses(let t, _): await stopAllProcesses(t)
        case let .interruptSubagent(t, id, _): await interruptSubagent(t, subagentId: id)
        case let .gitStage(t, repo, file): await runGitWrite(t, repo: repo, file: file, action: .stage)
        case let .gitUnstage(t, repo, file): await runGitWrite(t, repo: repo, file: file, action: .unstage)
        case let .gitRevert(t, repo, file): await runGitWrite(t, repo: repo, file: file, action: .revert)
        case let .writeFile(t, root, path, expectedOriginal, content):
            await saveEditedFile(t, root: root, path: path, expectedOriginal: expectedOriginal, content: content)
        case let .gitCommit(t, repo, message, push): await runGitCommit(t, repo: repo, message: message, push: push)
        case let .gitPush(t, repo, _): await runGitPush(t, repo: repo)
        case let .gitCreatePr(t, repo, _): await runGitCreatePr(t, repo: repo)
        case let .rollbackRestore(t, hash, _, file, all): await restoreCheckpoint(t, hash: hash, file: file, all: all)
        case let .deleteCronJob(scope, jobId, title): await deleteCronJob(scope, jobId: jobId, title: title)
        case let .deleteBot(scope, title): await deleteBot(scope, title: title)
        case let .deleteRoutine(scope, jobId, _): await routineAction(scope, jobId: jobId, action: .remove)
        }
    }

    /// Save a rename sheet; `false` keeps the sheet open (the error is shown).
    func commitRename(_ request: RenameRequest, to name: String) async -> Bool {
        switch request {
        case .session(let t): await rename(t, to: name)
        case let .project(scope, id, _): await renameProject(scope, projectId: id, name: name)
        case .topic(let t): await renameTopic(t, to: name)
        }
    }

    /// Ask each profile with Telegram forum topics in the sidebar for the topic names its Hermes
    /// settings keep, once per connection. A gateway without REST access has none to give.
    private func askForTopicNames(gatewayId: String) {
        guard !isShutDown, gateway(gatewayId) != nil else { return }
        let lifecycle = lifecycleGeneration
        for group in sidebar[gatewayId] ?? [] {
            let scope = ProfileScope(gatewayId: gatewayId, profile: group.profile.name)
            let hasTopics = group.messaging.contains { $0.source == "telegram" && !($0.threadId ?? "").isEmpty }
            guard hasTopics, !topicNamesAsked.contains(scope) else { continue }
            topicNamesAsked.insert(scope)
            Task { [weak self] in
                guard let self, self.isLifecycleActive(lifecycle), self.gateway(gatewayId) != nil else { return }
                guard let names = try? await self.client.topicNames(gatewayId: gatewayId, profile: scope.profile),
                      self.isLifecycleActive(lifecycle), self.gateway(gatewayId) != nil
                else { return }
                self.setTopicNames(names, for: scope)
            }
        }
    }

    private func setTopicNames(_ names: [TopicName], for scope: ProfileScope) {
        topicNames[scope.gatewayId, default: [:]][scope.profile] = names
    }

    /// Save a topic's name in Hermes's settings on the gateway (an empty name clears it).
    func renameTopic(_ t: TopicTarget, to name: String) async -> Bool {
        guard !isShutDown, gateway(t.gatewayId) != nil else { return false }
        let lifecycle = lifecycleGeneration
        do {
            let names = try await client.setTopicName(gatewayId: t.gatewayId, profile: t.profile, chatId: t.chatId, threadId: t.threadId, name: name)
            guard isLifecycleActive(lifecycle), gateway(t.gatewayId) != nil else { return false }
            setTopicNames(names, for: ProfileScope(gatewayId: t.gatewayId, profile: t.profile))
            let trimmed = name.trimmingCharacters(in: .whitespaces)
            lastNotice = trimmed.isEmpty ? "Cleared the topic’s name in Hermes." : "Saved “\(trimmed)” in Hermes."
            return true
        } catch {
            guard isLifecycleActive(lifecycle), gateway(t.gatewayId) != nil else { return false }
            lastError = error.hermesMessage
            return false
        }
    }

    /// Run one edit of `ref`, marking it busy; errors go to the banner. Drops late completions
    /// after shutdown or gateway removal so callers like `branch(_:)` never resurrect dead tabs.
    func edit<T>(_ ref: SessionRef, _ work: () async throws -> T) async -> T? {
        guard !isShutDown, gateway(ref.gatewayId) != nil else { return nil }
        let lifecycle = lifecycleGeneration
        busySessions.insert(ref)
        defer { busySessions.remove(ref) }
        do {
            let result = try await work()
            guard isLifecycleActive(lifecycle), gateway(ref.gatewayId) != nil else { return nil }
            return result
        } catch {
            guard isLifecycleActive(lifecycle), gateway(ref.gatewayId) != nil else { return nil }
            lastError = error.hermesMessage
            return nil
        }
    }

    /// The sidebar's row for `ref`: one of the profile's own sessions or a messaging conversation.
    func sidebarRow(for ref: SessionRef) -> SessionSummary? {
        for group in sidebar[ref.gatewayId] ?? [] {
            if let row = (group.sessions + group.messaging).first(where: { $0.sessionId == ref.sessionId }) { return row }
        }
        return nil
    }

    /// Clear this app's "new activity" dot of `ref` (its gateway mark is the row's `unread`).
    func clearUnreadDot(_ ref: SessionRef) {
        sessions[ref]?.unread = false
    }

    func updateSidebarRows(_ ref: SessionRef, _ change: (inout SessionSummary) -> Void) {
        guard var groups = sidebar[ref.gatewayId] else { return }
        for g in groups.indices {
            for s in groups[g].sessions.indices where groups[g].sessions[s].sessionId == ref.sessionId {
                change(&groups[g].sessions[s])
            }
            for s in groups[g].messaging.indices where groups[g].messaging[s].sessionId == ref.sessionId {
                change(&groups[g].messaging[s])
            }
        }
        sidebar[ref.gatewayId] = groups
    }

    private func removeSidebarRow(_ ref: SessionRef) {
        guard var groups = sidebar[ref.gatewayId] else { return }
        for g in groups.indices { groups[g].sessions.removeAll { $0.sessionId == ref.sessionId } }
        sidebar[ref.gatewayId] = groups
        if case .loaded(var hits) = searchResults[ref.gatewayId] {
            hits.removeAll { $0.sessionId == ref.sessionId }
            searchResults[ref.gatewayId] = .loaded(hits)
        }
    }

    @discardableResult
    func rename(_ t: SessionTarget, to name: String) async -> Bool {
        let title = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard title != t.title else { return true }
        guard let outcome = await edit(t.ref, {
            try await client.renameSession(gatewayId: t.ref.gatewayId, sessionId: t.ref.sessionId, profile: t.profile, title: title)
        }) else { return false }
        let applied = outcome.title ?? title
        sessions[t.ref]?.title = applied.isEmpty ? nil : applied
        updateSidebarRows(t.ref) { $0.title = applied.isEmpty ? nil : applied }
        lastNotice = applied.isEmpty ? "Title cleared." : "Renamed to “\(applied)”."
        return true
    }

    /// Archive (or, from search, restore) a session. The tab stays open; the row leaves the list.
    func setArchived(_ t: SessionTarget, _ archived: Bool) async {
        guard await edit(t.ref, {
            try await client.setSessionArchived(gatewayId: t.ref.gatewayId, sessionId: t.ref.sessionId, profile: t.profile, archived: archived)
        }) != nil else { return }
        if archived {
            removeSidebarRow(t.ref)
        } else {
            forgetArchivedChat(t.ref)
        }
        if case .loaded(var hits) = searchResults[t.ref.gatewayId], !archived {
            for i in hits.indices where hits[i].sessionId == t.ref.sessionId { hits[i].archived = false }
            searchResults[t.ref.gatewayId] = .loaded(hits)
        }
        lastNotice = archived ? "Archived “\(t.title)”." : "Restored “\(t.title)”."
        scheduleSidebarRefresh(t.ref.gatewayId)
    }

    /// Delete for good (after the user confirmed): its tabs close and its row goes.
    func delete(_ t: SessionTarget) async {
        guard let outcome = await edit(t.ref, {
            try await client.deleteSession(gatewayId: t.ref.gatewayId, sessionId: t.ref.sessionId, profile: t.profile)
        }) else { return }
        for tab in tabs where tab.ref == t.ref { closeTab(tab.id) }
        retryDrafts[t.ref] = nil
        dropPendingDictationClip(for: t.ref)
        localCache.removeSession(t.ref)
        removeSidebarRow(t.ref)
        forgetArchivedChat(t.ref)
        lastNotice = outcome.alreadyAbsent ? "“\(t.title)” was already deleted on the gateway." : "Deleted “\(t.title)”."
        scheduleSidebarRefresh(t.ref.gatewayId)
    }

    /// Branch into a new session (the whole transcript, or up to a durable message) and open it.
    func branch(_ t: SessionTarget, throughRowId: Int64? = nil) async {
        guard let outcome = await edit(t.ref, {
            try await client.branchSession(gatewayId: t.ref.gatewayId, sessionId: t.ref.sessionId, profile: t.profile,
                                           throughMessageId: throughRowId, title: nil)
        }) else { return }
        openSession(gatewayId: t.ref.gatewayId, sessionId: outcome.sessionId, profile: t.profile,
                    title: outcome.title ?? "Branch of \(t.title)")
        lastNotice = "Branched “\(t.title)”."
        scheduleSidebarRefresh(t.ref.gatewayId)
    }

    /// Compress the context (after the user confirmed), then reload the transcript the owner kept.
    func compress(_ t: SessionTarget, focus: String?) async {
        let focus = focus?.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let outcome = await edit(t.ref, {
            try await client.compressSession(gatewayId: t.ref.gatewayId, sessionId: t.ref.sessionId, profile: t.profile,
                                             focus: focus?.isEmpty == false ? focus : nil)
        }) else { return }
        let kept = outcome.messageCount.map { " \($0) messages retained." } ?? ""
        sessions[t.ref]?.appendNotice("Context compressed.\(kept)")
        if sessions[t.ref] != nil { await resync(t.ref) }
        contextBreakdowns[t.ref] = nil
    }

    /// `/undo` (after the user confirmed, or typed): the last `turns` user turns go, and the
    /// earliest removed message returns to the composer.
    func undo(_ t: SessionTarget, turns: UInt32 = 1) async {
        guard let outcome = await edit(t.ref, {
            try await client.undoTurns(gatewayId: t.ref.gatewayId, sessionId: t.ref.sessionId, profile: t.profile, turns: turns)
        }) else { return }
        await finishRewind(t, outcome, nothing: "Nothing to undo: the session has no user turn yet.")
    }

    /// `/retry`: remove the last user turn and send its text again (desktop's `retry`, a rewind of
    /// one turn then the rewound turn's own text).
    func retry(_ t: SessionTarget, in tabId: ChatTab.ID) async {
        // A closed messaging chat takes no resend: refuse before the undo removes the turn.
        if isEndedMessagingSession(t.ref) {
            lastError = "This \(messagingPlatform(for: t.ref) ?? "messaging") chat is closed."
            return
        }
        guard let outcome = await edit(t.ref, {
            try await client.undoTurns(gatewayId: t.ref.gatewayId, sessionId: t.ref.sessionId, profile: t.profile, turns: 1)
        }) else { return }
        let text = outcome.targetText?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        guard outcome.rewoundCount > 0, !text.isEmpty else {
            sessions[t.ref]?.appendNotice("Nothing to retry: the session has no user message yet.")
            return
        }
        if sessions[t.ref] != nil { await resync(t.ref) }
        guard !isShutDown, gateway(t.ref.gatewayId) != nil else { return }
        contextBreakdowns[t.ref] = nil
        func keepUndone() {
            retryDrafts[t.ref] = (t.profile, text)
            restoreRetryDraft(t.ref)
            lastNotice = Self.retryUndoneNotice
        }
        guard tab(tabId)?.ref == t.ref, tab(tabId)?.profile == t.profile else {
            keepUndone()
            return
        }
        if await submitOutcome(text, in: tabId, asCommand: false, includeStaged: false) == .unsent,
           !isShutDown, gateway(t.ref.gatewayId) != nil {
            keepUndone()
        }
    }

    private static let retryUndoneNotice = "Couldn't resend; the message was undone."

    private func restoreRetryDraft(_ ref: SessionRef) {
        guard openingEvents[ref] == nil,
              let saved = retryDrafts[ref], sessions[ref]?.profile == saved.profile,
              let original = tabs.first(where: { $0.ref == ref && $0.profile == saved.profile }) else { return }
        retryDrafts[ref] = nil
        let current = draft(for: original.id)
        setDraft(current.isEmpty ? saved.text : current + "\n" + saved.text, for: original.id)
        sessions[ref]?.appendNotice(Self.retryUndoneNotice)
    }

    /// Remove a durable user message and everything after it (after the user confirmed).
    func rewind(_ t: SessionTarget, to rowId: Int64) async {
        guard let outcome = await edit(t.ref, {
            try await client.rewindSession(gatewayId: t.ref.gatewayId, sessionId: t.ref.sessionId, profile: t.profile, targetMessageId: rowId)
        }) else { return }
        await finishRewind(t, outcome, nothing: "Nothing was rewound.")
    }

    private func finishRewind(_ t: SessionTarget, _ outcome: RewindOutcome, nothing: String) async {
        guard outcome.rewoundCount > 0 else {
            lastNotice = nothing
            return
        }
        if sessions[t.ref] != nil { await resync(t.ref) }
        guard !isShutDown, gateway(t.ref.gatewayId) != nil else { return }
        let turns = outcome.rewoundCount == 1 ? "1 turn" : "\(outcome.rewoundCount) turns"
        sessions[t.ref]?.appendNotice("Removed \(turns). Files changed by them were not restored.")
        if let text = outcome.targetText, !text.isEmpty,
           let tab = (focusedTab?.ref == t.ref ? focusedTab : nil) ?? tabs.first(where: { $0.ref == t.ref }) {
            insertIntoComposer(text, tabId: tab.id)
        }
        contextBreakdowns[t.ref] = nil
    }

    // MARK: Search

    /// Search the listed gateways' sessions (each profile it lists, if connected) on the gateway
    /// itself.
    func search(_ query: String) {
        guard !isShutDown else { return }
        let lifecycle = lifecycleGeneration
        searchQuery = query
        searchTask?.cancel()
        let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            searchResults = [:]
            return
        }
        let targets = listedGateways.map(\.id).filter(isConnected)
        searchResults = Dictionary(uniqueKeysWithValues: targets.map { ($0, LoadState<[SessionSearchHit]>.loading) })
        searchTask = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(250))
            guard !Task.isCancelled, let self, self.isLifecycleActive(lifecycle) else { return }
            await withTaskGroup(of: Void.self) { group in
                for id in targets {
                    group.addTask { await self.runSearch(gatewayId: id, query: trimmed) }
                }
            }
        }
    }

    var isSearching: Bool {
        !searchQuery.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    func retrySearch(gatewayId: String) {
        let trimmed = searchQuery.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        searchResults[gatewayId] = .loading
        Task { await runSearch(gatewayId: gatewayId, query: trimmed) }
    }

    private func runSearch(gatewayId: String, query: String) async {
        guard !isShutDown, gateway(gatewayId) != nil else { return }
        let lifecycle = lifecycleGeneration
        let listed = profiles(for: gatewayId).map(\.name)
        var hits: [SessionSearchHit] = []
        var failure: String?
        for profile in listed.isEmpty ? [Self.defaultProfile] : listed {
            guard isLifecycleActive(lifecycle), gateway(gatewayId) != nil else { return }
            do {
                hits += try await client.searchSessions(gatewayId: gatewayId, profile: profile, query: query, limit: 20)
            } catch {
                failure = failure ?? error.hermesMessage
            }
        }
        // A newer query, a cleared field, gateway removal, or shutdown drops stale results.
        guard isLifecycleActive(lifecycle), gateway(gatewayId) != nil,
              searchQuery.trimmingCharacters(in: .whitespacesAndNewlines) == query
        else { return }
        if hits.isEmpty, let failure {
            searchResults[gatewayId] = .failed(failure)
            return
        }
        var seen = Set<String>()
        hits = hits.filter { seen.insert($0.id).inserted }.sorted { $0.sortTime > $1.sortTime }
        searchResults[gatewayId] = .loaded(hits)
    }

    // MARK: Projects

    /// Re-read the project tree of every profile the gateway lists.
    func refreshProjects(gatewayId: String) async {
        guard !isShutDown, isConnected(gatewayId) else { return }
        let lifecycle = lifecycleGeneration
        let listed = profiles(for: gatewayId).map(\.name)
        for profile in listed.isEmpty ? [selectedProfile(for: gatewayId)] : listed {
            guard isLifecycleActive(lifecycle), gateway(gatewayId) != nil else { return }
            let scope = ProfileScope(gatewayId: gatewayId, profile: profile)
            if projectTrees[scope]?.value == nil { projectTrees[scope] = .loading }
            // Stored projects first: the scan leaves out repos a project already holds. The scan
            // comes before the tree read, so repos with no chats yet show in the tree too.
            await refreshStoredProjects(scope)
            guard isLifecycleActive(lifecycle), gateway(gatewayId) != nil else { return }
            if !scannedRepoScopes.contains(scope) { await scanRepos(scope) }
            guard isLifecycleActive(lifecycle), gateway(gatewayId) != nil else { return }
            do {
                let tree = try await client.projectTree(gatewayId: gatewayId, profile: profile)
                guard isLifecycleActive(lifecycle), gateway(gatewayId) != nil else { return }
                projectTrees[scope] = .loaded(tree)
                reconcilePreviewRoots(scope)
                await projectListsMoved(gatewayId: gatewayId, scope: scope)
            } catch {
                guard isLifecycleActive(lifecycle), gateway(gatewayId) != nil else { return }
                // Keep a tree already shown; a first load shows the error with Retry.
                if projectTrees[scope]?.value == nil { projectTrees[scope] = .failed(error.hermesMessage) }
            }
        }
        if gatewayId == activeGateway?.id {
            syncShareDestinationSnapshot()
        }
    }

    /// Re-read one profile's stored projects and project tree, without the repo scan: the
    /// workspace's Files and Changes follow them.
    func refreshProjectTree(_ scope: ProfileScope) async {
        guard !isShutDown, isConnected(scope.gatewayId) else { return }
        let lifecycle = lifecycleGeneration
        await refreshStoredProjects(scope)
        guard isLifecycleActive(lifecycle), gateway(scope.gatewayId) != nil else { return }
        if projectTrees[scope]?.value == nil { projectTrees[scope] = .loading }
        do {
            let tree = try await client.projectTree(gatewayId: scope.gatewayId, profile: scope.profile)
            guard isLifecycleActive(lifecycle), gateway(scope.gatewayId) != nil else { return }
            projectTrees[scope] = .loaded(tree)
            reconcilePreviewRoots(scope)
            await projectListsMoved(gatewayId: scope.gatewayId, scope: scope)
        } catch {
            guard isLifecycleActive(lifecycle), gateway(scope.gatewayId) != nil else { return }
            if projectTrees[scope]?.value == nil { projectTrees[scope] = .failed(error.hermesMessage) }
        }
    }

    /// Re-read the profile's stored projects (archived included).
    func refreshStoredProjects(_ scope: ProfileScope) async {
        guard !isShutDown, isConnected(scope.gatewayId) else { return }
        let lifecycle = lifecycleGeneration
        if storedProjects[scope]?.value == nil { storedProjects[scope] = .loading }
        do {
            let projects = try await client.listProjects(gatewayId: scope.gatewayId, profile: scope.profile)
            guard isLifecycleActive(lifecycle), gateway(scope.gatewayId) != nil else { return }
            storedProjects[scope] = .loaded(projects)
            reconcilePreviewRoots(scope)
        } catch {
            guard isLifecycleActive(lifecycle), gateway(scope.gatewayId) != nil else { return }
            if storedProjects[scope]?.value == nil { storedProjects[scope] = .failed(error.hermesMessage) }
        }
    }

    func storedProject(_ scope: ProfileScope, id: String) -> ProjectInfo? {
        storedProjects[scope]?.value?.first { $0.id == id }
    }

    /// Archived projects (out of the tree), for Restore.
    func archivedProjects(_ scope: ProfileScope) -> [ProjectInfo] {
        (storedProjects[scope]?.value ?? []).filter(\.archived)
    }

    /// Put the owner's answer for one project in place of the listed one.
    private func storeProject(_ project: ProjectInfo?, _ scope: ProfileScope) {
        guard let project, var rows = storedProjects[scope]?.value else { return }
        if let i = rows.firstIndex(where: { $0.id == project.id }) { rows[i] = project } else { rows.append(project) }
        storedProjects[scope] = .loaded(rows)
        reconcilePreviewRoots(scope)
    }

    /// Take a folder out of a project (nothing on disk changes). The owner promotes another folder
    /// when it was the primary one.
    func removeProjectFolder(_ scope: ProfileScope, projectId: String, path: String) async {
        guard let updated = await projectEdit({
            try await client.removeProjectFolder(gatewayId: scope.gatewayId, profile: scope.profile, projectId: projectId, path: path)
        }) else { return }
        storeProject(updated, scope)
        lastNotice = "Removed \(path) from the project."
        await refreshProjects(gatewayId: scope.gatewayId)
    }

    /// Make one of a project's folders its primary (root) folder.
    func setPrimaryProjectFolder(_ scope: ProfileScope, projectId: String, path: String) async {
        guard let updated = await projectEdit({
            try await client.setProjectPrimaryFolder(gatewayId: scope.gatewayId, profile: scope.profile, projectId: projectId, path: path)
        }) else { return }
        storeProject(updated, scope)
        await refreshProjects(gatewayId: scope.gatewayId)
    }

    /// Archive a project (it leaves the tree; its sessions stay) or restore it.
    func setProjectArchived(_ scope: ProfileScope, projectId: String, name: String, archived: Bool) async {
        guard let all = await projectEdit({
            try await client.setProjectArchived(gatewayId: scope.gatewayId, profile: scope.profile, projectId: projectId, archived: archived)
        }) else { return }
        storedProjects[scope] = .loaded(all)
        lastNotice = archived ? "Archived the project “\(name)”. Restore it from Archived Projects." : "Restored the project “\(name)”."
        await refreshProjects(gatewayId: scope.gatewayId)
    }

    /// A profile's sessions grouped by project, once its tree has loaded: a project whose own chats
    /// were read lists those, with the live state of the same chat in `rows`.
    func projectGroups(_ scope: ProfileScope, sessions rows: [SessionSummary]) -> [ProjectGroup]? {
        projectTrees[scope]?.value.map { ProjectGroup.group(rows, by: $0, pages: projectSessionPages(scope)) }
    }

    func activeProjectId(_ scope: ProfileScope) -> String? {
        projectTrees[scope]?.value?.activeId
    }

    /// Stored projects a session can move into (auto and "no project" nodes have no folder of their own).
    func moveTargets(_ scope: ProfileScope) -> [ProjectNode] {
        (projectTrees[scope]?.value?.projects ?? []).filter { !$0.isNoProject && $0.path?.isEmpty == false }
    }

    private func projectEdit<T>(_ work: () async throws -> T) async -> T? {
        do {
            return try await work()
        } catch {
            lastError = error.hermesMessage
            return nil
        }
    }

    /// Create a project; `false` keeps the sheet open.
    func createProject(_ scope: ProfileScope, name: String, folder: String, makeActive: Bool) async -> Bool {
        guard let created = await projectEdit({
            try await client.createProject(gatewayId: scope.gatewayId, profile: scope.profile, name: name,
                                           folder: folder.isEmpty ? nil : folder, makeActive: makeActive)
        }) else { return false }
        lastNotice = "Created the project “\(created?.name ?? name)”."
        await refreshProjects(gatewayId: scope.gatewayId)
        return true
    }

    func addProjectFolder(_ scope: ProfileScope, projectId: String, path: String, primary: Bool) async -> Bool {
        guard await projectEdit({
            try await client.addProjectFolder(gatewayId: scope.gatewayId, profile: scope.profile, projectId: projectId, path: path, primary: primary)
        }) != nil else { return false }
        await refreshProjects(gatewayId: scope.gatewayId)
        return true
    }

    func renameProject(_ scope: ProfileScope, projectId: String, name: String) async -> Bool {
        guard await projectEdit({
            try await client.renameProject(gatewayId: scope.gatewayId, profile: scope.profile, projectId: projectId, name: name)
        }) != nil else { return false }
        await refreshProjects(gatewayId: scope.gatewayId)
        return true
    }

    func deleteProject(_ scope: ProfileScope, projectId: String, name: String) async {
        guard await projectEdit({
            try await client.deleteProject(gatewayId: scope.gatewayId, profile: scope.profile, projectId: projectId)
        }) != nil else { return }
        lastNotice = "Deleted the project “\(name)”."
        await refreshProjects(gatewayId: scope.gatewayId)
    }

    /// Select the profile's active project (`nil` clears it).
    func setActiveProject(_ scope: ProfileScope, projectId: String?) async {
        guard await projectEdit({
            try await client.setActiveProject(gatewayId: scope.gatewayId, profile: scope.profile, projectId: projectId)
        }) != nil else { return }
        await refreshProjects(gatewayId: scope.gatewayId)
    }

    /// Move a session into a project's root folder (the owner refuses while a turn runs).
    func move(_ t: SessionTarget, to project: ProjectNode) async {
        guard let path = project.path, !path.isEmpty else { return }
        guard await edit(t.ref, {
            try await client.moveSessionToFolder(gatewayId: t.ref.gatewayId, sessionId: t.ref.sessionId, profile: t.profile, cwd: path)
        }) != nil else { return }
        lastNotice = "Moved “\(t.title)” to \(project.label)."
        await refreshProjects(gatewayId: t.ref.gatewayId)
    }

    /// A draft that will be created in the project's folder and assigned to the project.
    func newSession(in project: ProjectNode, scope: ProfileScope) {
        newSession(
            gatewayId: scope.gatewayId,
            profile: scope.profile,
            cwd: project.path,
            projectId: project.isNoProject ? nil : project.id,
            projectLabel: project.isNoProject ? nil : project.label
        )
    }

    // MARK: Context & usage

    func loadContextBreakdown(_ ref: SessionRef) async {
        guard !isShutDown, let state = sessions[ref], isConnected(ref.gatewayId) else { return }
        let lifecycle = lifecycleGeneration
        contextBreakdowns[ref] = .loading
        do {
            let breakdown = try await client.contextBreakdown(gatewayId: ref.gatewayId, sessionId: ref.sessionId, profile: state.profile)
            guard isLifecycleActive(lifecycle), gateway(ref.gatewayId) != nil, sessions[ref] != nil else { return }
            contextBreakdowns[ref] = .loaded(breakdown)
        } catch {
            guard isLifecycleActive(lifecycle), gateway(ref.gatewayId) != nil, sessions[ref] != nil else { return }
            contextBreakdowns[ref] = .failed(error.hermesMessage)
        }
    }

    func loadUsage(_ scope: ProfileScope) async {
        guard !isShutDown, isConnected(scope.gatewayId) else { return }
        let lifecycle = lifecycleGeneration
        usage[scope] = .loading
        do {
            let bars = try await client.usageBars(gatewayId: scope.gatewayId, profile: scope.profile)
            guard isLifecycleActive(lifecycle), gateway(scope.gatewayId) != nil else { return }
            usage[scope] = .loaded(bars)
        } catch {
            guard isLifecycleActive(lifecycle), gateway(scope.gatewayId) != nil else { return }
            usage[scope] = .failed(error.hermesMessage)
        }
    }
}

extension HermesAppModel.ConnectionState {
    var displayInput: ConnectionDisplay.InputStatus {
        switch self {
        case .disconnected: .disconnected
        case .connecting: .connecting
        case .connected: .connected
        case let .reconnecting(attempt, message): .reconnecting(attempt: attempt, message: message)
        case let .failed(message): .failed(message: message)
        }
    }
}

extension GatewayConfig {
    var displayTransportHint: ConnectionDisplay.TransportHint {
        if isSSH { return .ssh }
        if isP2P { return .p2p }
        return .none
    }
}
