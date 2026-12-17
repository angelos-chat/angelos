import Foundation
import HermesCore

/// The Capabilities page's tabs, in desktop's order (`app/capabilities/index.tsx:34`). MCP servers
/// live in the Connectors tab, as desktop's do (`connectors/connectors-tab.tsx`).
enum CapabilityTab: String, CaseIterable, Identifiable, Sendable {
    case skills, plugins, connectors, toolsets

    var id: String { rawValue }

    var title: String {
        switch self {
        case .skills: "Skills"
        case .plugins: "Plugins"
        case .connectors: "Connectors"
        case .toolsets: "Tools"
        }
    }

    /// Tabs read over REST (`/api/skills*`, `/api/tools/*`): a ticket gateway gives REST nothing.
    var needsRest: Bool { self == .skills || self == .toolsets }
}

/// One row of the scope selector (`scope-selector.tsx`): a profile on one gateway.
struct CapabilityScopeOption: Identifiable, Hashable, Sendable {
    let scope: ProfileScope
    let label: String
    var id: String { "\(scope.gatewayId)::\(scope.profile)" }
}

/// A Hub install / uninstall the gateway runs in the background (`store/hub-actions.ts`).
struct HubActionState: Equatable, Sendable {
    enum Kind: String, Sendable { case install, uninstall }
    let kind: Kind
    var running: Bool
    var lines: [String]
    /// Why it failed (the log's last lines, or the scan gate's explanation).
    var failure: String?
    /// The exit code once it ended; `nil` while it runs, or when the gateway reports none.
    var exitCode: Int64? = nil

    /// Ended cleanly: the only outcome that counts as done (`store/hub-actions.ts:119-123`).
    var succeeded: Bool { !running && failure == nil && exitCode == 0 }
}

/// What a write in the Capabilities sheet asks first (desktop confirms the uninstall and the
/// disconnect; removals here are confirmed too, owner rule).
enum CapabilityConfirmation: Identifiable, Equatable, Sendable {
    case uninstallSkill(String)
    case removeMcpServer(String)
    case removeBackendPlugin(String)
    case disconnectAccount(connectionId: String, connector: String, label: String)

    var id: String {
        switch self {
        case .uninstallSkill(let n): "skill:\(n)"
        case .removeMcpServer(let n): "mcp:\(n)"
        case .removeBackendPlugin(let n): "plugin:\(n)"
        case .disconnectAccount(let id, _, _): "account:\(id)"
        }
    }

    var question: String {
        switch self {
        case .uninstallSkill(let n): "Uninstall the skill “\(n)”?"
        case .removeMcpServer(let n): "Remove the MCP server “\(n)”?"
        case .removeBackendPlugin(let n): "Remove the plugin “\(n)”?"
        case .disconnectAccount(_, let connector, let label): "Disconnect \(label.isEmpty ? connector : label)?"
        }
    }

    var actionTitle: String {
        switch self {
        case .uninstallSkill: "Uninstall"
        case .removeMcpServer, .removeBackendPlugin: "Remove"
        case .disconnectAccount: "Disconnect"
        }
    }
}

/// The MCP add / edit form (`McpServerDraft`).
struct McpServerForm: Equatable, Sendable {
    enum Transport: String, CaseIterable, Sendable { case http, stdio }
    struct ArgumentRow: Identifiable, Equatable, Sendable {
        let id: UUID
        var value: String

        init(id: UUID = UUID(), value: String) {
            self.id = id
            self.value = value
        }
    }

    var name = ""
    var transport: Transport = .http
    var url = ""
    var command = ""
    /// Identifiable argument rows so SwiftUI `ForEach` tracks row focus/deletion by stable ID.
    var argumentRows: [ArgumentRow] = []
    /// Editing an existing server (its name is fixed).
    var editing = false

    var arguments: [String] {
        get { argumentRows.map(\.value) }
        set {
            var next: [ArgumentRow] = []
            next.reserveCapacity(newValue.count)
            for (index, value) in newValue.enumerated() {
                if index < argumentRows.count {
                    next.append(ArgumentRow(id: argumentRows[index].id, value: value))
                } else {
                    next.append(ArgumentRow(value: value))
                }
            }
            argumentRows = next
        }
    }

    static func == (lhs: McpServerForm, rhs: McpServerForm) -> Bool {
        lhs.name == rhs.name
            && lhs.transport == rhs.transport
            && lhs.url == rhs.url
            && lhs.command == rhs.command
            && lhs.arguments == rhs.arguments
            && lhs.editing == rhs.editing
    }

    init() {}

    init(editing server: McpServer) {
        name = server.name
        transport = server.url != nil ? .http : .stdio
        url = server.url ?? ""
        command = server.command ?? ""
        argumentRows = server.args.map { ArgumentRow(value: $0) }
        editing = true
    }

    var draft: McpServerDraft {
        let trimmed = name.trimmingCharacters(in: .whitespaces)
        switch transport {
        case .http: return McpServerDraft(name: trimmed, url: url.trimmingCharacters(in: .whitespaces), command: nil, args: [], preset: nil)
        case .stdio:
            return McpServerDraft(name: trimmed, url: nil, command: command.trimmingCharacters(in: .whitespaces),
                                  args: arguments, preset: nil)
        }
    }

    var isComplete: Bool {
        !name.trimmingCharacters(in: .whitespaces).isEmpty
            && !(transport == .http ? url : command).trimmingCharacters(in: .whitespaces).isEmpty
    }
}

/// State of the two-step Gateway Plugin Install sheet (`plugin-install-modal.tsx`,
/// `use-plugin-probe.ts`, `plugin-install-run.ts`): Step 1 takes a Git URL / `owner/repo` or a
/// curated catalog entry name (`plugins.catalog.lookup`); Step 2 runs `plugins.manage inspect`
/// and `plugins.manage install` for the gateway (agent) half only.
struct PluginInstallSheetState: Identifiable, Equatable, Sendable {
    enum SourceKind: String, CaseIterable, Sendable {
        case git
        case catalog
    }

    enum Step: Equatable, Sendable {
        case enterSource
        case review(Review)
    }

    /// An install is running: the sheet can't be closed until it answers
    /// (desktop `plugin-install-modal.tsx:167-168,178-182,305`).
    var isInstalling: Bool {
        if case .review(let review) = step { return review.installing }
        return false
    }

    struct Review: Equatable, Sendable {
        enum TrustTone: Equatable, Sendable {
            case warning
            case muted
            case success
        }

        struct TrustBadge: Equatable, Sendable {
            var label: String
            var tone: TrustTone
        }

        var repo: String
        var catalogName: String? = nil
        var catalogTier: String? = nil
        var catalogSha: String? = nil
        var catalogSubdir: String? = nil
        var profile: String

        var probing = false
        var probeRequest: UUID?
        var probe: PluginInspection? = nil
        var probeError: String? = nil
        var probeRetryable = true
        var pinInspectionUnavailable = false

        var installing = false
        /// Desktop has no Enable switch in the modal; `enable` stays `true` so agent plugins and
        /// Python dependencies install cleanly (`plugin-install-modal.tsx:446`, `plugins_cmd_install.py:921-922`).
        var enable: Bool { true }
        var force = false
        var refSha = "" {
            didSet {
                guard Self.normalizedPin(oldValue) != pin else { return }
                probe = nil
                probeRequest = nil
                probing = false
                probeError = nil
                probeRetryable = true
                pinInspectionUnavailable = false
                needsLegacyConfirm = false
                if !uncertain { installError = nil }
                sourceMoved = false
            }
        }
        var advancedExpanded: Bool

        var sourceMoved = false
        var installError: String? = nil
        var canForce = false
        var needsLegacyConfirm = false
        var uncertain = false

        init(
            repo: String,
            catalogName: String? = nil,
            catalogTier: String? = nil,
            catalogSha: String? = nil,
            catalogSubdir: String? = nil,
            profile: String,
            advancedExpanded: Bool? = nil
        ) {
            self.repo = repo
            self.catalogName = catalogName
            self.catalogTier = catalogTier
            self.catalogSha = catalogSha
            self.catalogSubdir = catalogSubdir
            self.profile = profile
            // Desktop opens Advanced by default for unverified sources (`plugin-install-modal.tsx:457`).
            self.advancedExpanded = advancedExpanded ?? (catalogName?.isEmpty ?? true)
        }

        var isVerified: Bool {
            guard let catalogName else { return false }
            return !catalogName.isEmpty
        }

        /// Trust badge mirroring `plugin-install-modal.tsx:209-240`: "Unverified" (warning) for Git
        /// URLs, tier label (`Official`/`Verified`/`Community`, fallback `Verified`) for catalog entries.
        var trustBadge: TrustBadge {
            guard isVerified else { return TrustBadge(label: "Unverified", tone: .warning) }
            let tier = catalogTier?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() ?? ""
            switch tier {
            case "official": return TrustBadge(label: "Official", tone: .success)
            case "community": return TrustBadge(label: "Community", tone: .muted)
            case "verified", "": return TrustBadge(label: "Verified", tone: .success)
            default: return TrustBadge(label: "Verified", tone: .success)
            }
        }

        /// Force reinstall is offered only for Git URLs or after an `alreadyExists` refusal
        /// (`plugin-install-details.tsx:183`).
        var showForceOption: Bool { !isVerified || canForce }

        var reviewedCommit: String? { probe?.sha ?? catalogSha }
        var pin: String? { Self.normalizedPin(refSha) }
        var desktopOnly: Bool { probe?.ok == true && probe?.agent == false && probe?.desktop == true }
        var hasMixedDesktopHalf: Bool { probe?.ok == true && probe?.agent == true && probe?.desktop == true }

        var refValidationError: String? {
            guard let pin else { return nil }
            if isVerified { return "Catalog plugins use the catalog’s commit pin." }
            guard !isValidPluginCommitSha(raw: pin) else { return nil }
            return "Must be a full 40-character commit SHA (branches and tags are not accepted)."
        }

        var canInstall: Bool {
            probe?.ok == true && probe?.agent == true && !probing && !installing && !uncertain
                && refValidationError == nil && (pin == nil || pin == probe?.sha)
        }

        var canInstallUnreviewedPin: Bool {
            pin != nil && refValidationError == nil && pinInspectionUnavailable && !probing && !installing && !uncertain
        }

        private static func normalizedPin(_ input: String) -> String? {
            let trimmed = input.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
            return trimmed.isEmpty ? nil : trimmed
        }
    }

    let id: UUID
    var sourceKind: SourceKind = .git
    var sourceInput = ""
    var lookingUpCatalog = false
    var sourceError: String? = nil
    var step: Step = .enterSource

    init(id: UUID = UUID(), sourceKind: SourceKind = .git, sourceInput: String = "", step: Step = .enterSource) {
        self.id = id
        self.sourceKind = sourceKind
        self.sourceInput = sourceInput
        self.step = step
    }

    var review: Review? {
        get { if case .review(let review) = step { review } else { nil } }
        set { if let newValue { step = .review(newValue) } }
    }
}

/// Everything the Capabilities sheet shows, for one scope at a time; a scope change starts over,
/// as desktop remounts its tabs on the scope key (`index.tsx:136-165`).
struct CapabilitiesState {
    var shown = false
    var scope: ProfileScope?
    var tab: CapabilityTab = .skills
    var query = ""

    var skills: LoadState<[SkillRow]>?
    var selectedSkill: String?
    var skillContents: [String: LoadState<SkillContent>] = [:]
    var official: LoadState<[HubSkill]>?
    var hubQuery = ""
    var hubResults: LoadState<HubSearch>?
    var hubPreview: LoadState<HubPreview>?
    /// Identifier (install) or name (uninstall) → its background action.
    var hubActions: [String: HubActionState] = [:]

    var toolsets: LoadState<[ToolsetRow]>?
    var selectedToolset: String?
    var terminal: LoadState<TerminalBackends>?

    var mcp: LoadState<[McpServer]>?
    var mcpCatalog: [McpCatalogEntry] = []
    var mcpTests: [String: LoadState<McpTestOutcome>] = [:]
    var mcpForm: McpServerForm?
    var originalMcpForm: McpServerForm?
    var mcpFormError: String?
    var mcpFormIsDirty: Bool { mcpForm != nil && mcpForm != originalMcpForm }

    var plugins: LoadState<[BackendPlugin]>?
    var pluginInstall: PluginInstallSheetState?

    var connectors: LoadState<ConnectorList>?
    var accounts: [ConnectorAccount] = []
    /// Connector slug → its open sign-in.
    var operations: [String: ConnectorOperation] = [:]
    var connectorTools: [String: LoadState<[ConnectorTool]>] = [:]

    /// Rows with a write in flight ("skills", "toolset:web", "mcp:docs", …).
    var busy: Set<String> = []
    var confirmationRequest: CapabilityConfirmationRequest?
    var confirmation: CapabilityConfirmation? { confirmationRequest?.action }
    /// A failure or a short note shown inside the sheet (the window's banners sit behind it).
    /// Setting one clears the other and bumps `bannerNonce` so VoiceOver announces each new banner once.
    var error: String? {
        didSet {
            if error != nil {
                notice = nil
                bannerNonce &+= 1
            }
        }
    }
    var notice: String? {
        didSet {
            if notice != nil {
                error = nil
                bannerNonce &+= 1
            }
        }
    }
    var bannerNonce = 0

    /// Forget everything read for the previous scope.
    mutating func reset(to scope: ProfileScope?) {
        let keep = (shown, tab)
        self = CapabilitiesState()
        (shown, tab) = keep
        self.scope = scope
    }
}

struct CapabilityActionContext: Hashable, Sendable {
    let scope: ProfileScope
    let generation: Int
}

struct CapabilityConfirmationRequest: Equatable, Sendable {
    let action: CapabilityConfirmation
    let context: CapabilityActionContext
}

fileprivate enum CapabilityResource: Hashable {
    case skills, officialSkills, skillContent(String), hubSearch, hubPreview
    case toolsets, terminal, plugins
    case mcpServers, mcpCatalog, mcpTest(String)
    case connectors, accounts, connectorTools(String)
}

/// Bookkeeping the views never read.
final class CapabilityTasks {
    /// Bumped on every scope change or close: an answer for an older scope is dropped.
    var generation = 0
    var operationPolls: [String: Task<Void, Never>] = [:]
    /// Desktop's hub action poll (`store/hub-actions.ts:21` `POLL_MS`).
    var hubPoll: Duration = .milliseconds(1200)
    /// How often an open connector sign-in is re-read (desktop follows `connection.update`
    /// broadcasts and re-syncs, `account-operations.ts:185-196`; this app polls).
    var operationPoll: Duration = .seconds(2)
    /// The phone's Capabilities screens on screen, the page and a detail pushed over it, and the
    /// leave waiting for none to come back (`HermesAppModel+CapabilitiesPhone.swift`).
    var screensShown = 0
    var leaving: Task<Void, Never>?
    fileprivate var reads: [CapabilityResource: UUID] = [:]
    var pollDelays: [UUID: Task<Void, Never>] = [:]
    var pendingPollRefresh: Set<CapabilityTab> = []
    var hubActionRequests: [String: UUID] = [:]
    var hubWaitLimit: Duration = .seconds(120)
}

extension HermesAppModel {
    /// The toolset whose permission grant this app does not offer.
    static let computerUseToolset = "computer_use"

    // MARK: - Opening and scope

    /// Every (gateway, profile) the selector offers: each connected gateway's listed profiles
    /// (`scope-selector.tsx` multi-connection rows), the focused gateway first.
    var capabilityScopeOptions: [CapabilityScopeOption] {
        let ordered = gateways.filter { isConnected($0.id) }.sorted { a, b in a.isActive && !b.isActive }
        let several = ordered.count > 1
        return ordered.flatMap { gateway -> [CapabilityScopeOption] in
            var names = (sidebar[gateway.id] ?? []).map(\.profile.name)
            if names.isEmpty { names = ["default"] }
            return names.map { name in
                CapabilityScopeOption(scope: ProfileScope(gatewayId: gateway.id, profile: name),
                                      label: several ? "\(gateway.name) · \(name)" : name)
            }
        }
    }

    /// No other sheet up either: SwiftUI cannot stack this one over it, and a `shown` it never presents
    /// would keep the window's prompt presenter off (`hasOpenSheet`, review P3-11).
    var canShowCapabilities: Bool { presentedSecureInput == nil && !hasOpenSheet && gateways.contains { isConnected($0.id) } }

    /// Open the page (desktop's sidebar nav row, `sidebar/index.tsx:224-248`). The scope defaults to
    /// the focused session's profile, as desktop's defaults to the active profile.
    func showCapabilities(scope requested: ProfileScope? = nil, tab: CapabilityTab? = nil) {
        guard opensSheetsNow, canShowCapabilities else { return }
        let options = capabilityScopeOptions.map(\.scope)
        let focused = focusedTab.map { ProfileScope(gatewayId: $0.gatewayId, profile: $0.profile) }
        let scope = [requested, focused].compactMap { $0 }.first(where: { options.contains($0) }) ?? options.first
        if let tab { capabilities.tab = tab }
        capabilities.shown = true
        if scope != capabilities.scope || (capabilities.skills == nil && capabilities.toolsets == nil) {
            setCapabilityScope(scope)
        } else {
            refreshSelectedCapabilities()
        }
    }

    func closeCapabilities() {
        capabilities.shown = false
        capabilities.pluginInstall = nil
        capabilities.busy = []
        capabilityTasks.leaving?.cancel()
        capabilityTasks.leaving = nil
        capabilityTasks.generation += 1
        capabilityTasks.reads.removeAll()
        capabilityTasks.pendingPollRefresh.removeAll()
        capabilityTasks.hubActionRequests.removeAll()
        wakeCapabilityPolls()
        capabilityTasks.operationPolls.values.forEach { $0.cancel() }
        capabilityTasks.operationPolls = [:]
    }

    func setCapabilityScope(_ scope: ProfileScope?) {
        guard capabilities.pluginInstall?.isInstalling != true else { return }
        capabilityTasks.generation += 1
        capabilityTasks.reads.removeAll()
        capabilityTasks.pendingPollRefresh.removeAll()
        capabilityTasks.hubActionRequests.removeAll()
        wakeCapabilityPolls()
        capabilityTasks.operationPolls.values.forEach { $0.cancel() }
        capabilityTasks.operationPolls = [:]
        capabilities.reset(to: scope)
        refreshSelectedCapabilities()
    }

    func selectCapabilityTab(_ tab: CapabilityTab) {
        capabilities.tab = tab
        refreshSelectedCapabilities()
    }

    func refreshSelectedCapabilities() {
        guard let scope = capabilities.scope else { return }
        let tab = capabilities.tab
        let generation = capabilityTasks.generation
        Task {
            guard stillScoped(scope, generation), capabilities.tab == tab else { return }
            await loadCapabilityTab(tab)
        }
    }

    /// This scope's gateway can answer the tab (REST tabs need a REST credential).
    func capabilityTabUnavailable(_ tab: CapabilityTab) -> String? {
        guard let scope = capabilities.scope else { return "Connect a gateway to manage its capabilities." }
        guard isConnected(scope.gatewayId) else { return HermesError.NotConnected.message }
        if tab.needsRest && !hasRestAccess(scope.gatewayId) {
            return "This gateway’s credential gives no REST access, which \(tab.title) needs. Connect with a session token or over SSH."
        }
        return nil
    }

    /// Read a tab's lists (first open, Refresh, after writes). The Refresh hotkey re-reads them all
    /// (`refreshCapabilities`, `index.tsx:85-97`).
    func loadCapabilityTab(_ tab: CapabilityTab) async {
        guard capabilityTabUnavailable(tab) == nil, let scope = capabilities.scope else { return }
        switch tab {
        case .skills: await loadSkills(scope)
        case .toolsets: await loadToolsets(scope)
        case .plugins: await loadBackendPlugins(scope)
        case .connectors: await loadConnectors(scope)
        }
    }

    /// Store the answer only while this is the current request for the resource and profile.
    private func capabilityRead<T>(_ resource: CapabilityResource, _ scope: ProfileScope,
                                   _ read: () async throws -> T, store: (Result<T, Error>) -> Void) async {
        guard capabilities.scope == scope else { return }
        let generation = capabilityTasks.generation
        let request = UUID()
        capabilityTasks.reads[resource] = request
        let result: Result<T, Error>
        do { result = .success(try await read()) } catch { result = .failure(error) }
        guard stillScoped(scope, generation), capabilityTasks.reads[resource] == request else { return }
        store(result)
    }

    private func invalidateCapabilityReads(_ resources: CapabilityResource...) {
        for resource in resources { capabilityTasks.reads[resource] = nil }
    }

    var capabilityActionContext: CapabilityActionContext? {
        capabilities.scope.map { CapabilityActionContext(scope: $0, generation: capabilityTasks.generation) }
    }

    func isCurrentCapabilityAction(_ context: CapabilityActionContext?) -> Bool {
        guard let context else { return false }
        return stillScoped(context.scope, context.generation) && isConnected(context.scope.gatewayId)
    }

    func performCapabilityAction(_ context: CapabilityActionContext?, _ action: @MainActor () async -> Void) async {
        guard isCurrentCapabilityAction(context) else { return }
        await action()
    }

    func dispatchCapabilityAction(_ context: CapabilityActionContext?, _ action: @escaping @MainActor () async -> Void) {
        Task { await performCapabilityAction(context, action) }
    }

    func stillScoped(_ scope: ProfileScope, _ generation: Int) -> Bool {
        !isShutDown && capabilityTasks.generation == generation && capabilities.scope == scope
    }

    func endCapabilityWrite(_ key: String, scope: ProfileScope, generation: Int) {
        if stillScoped(scope, generation) { capabilities.busy.remove(key) }
    }

    func wakeCapabilityPolls() {
        for delay in capabilityTasks.pollDelays.values { delay.cancel() }
    }

    func capabilityActivityChanged() {
        wakeCapabilityPolls()
        drainPendingCapabilityRefreshes()
    }

    /// Runs any poll-triggered capability refreshes that were held back while the app was inactive
    /// or while the capability scope's gateway was disconnected.
    func drainPendingCapabilityRefreshes(for gatewayId: String? = nil) {
        guard !isShutDown, isAppActive, let scope = capabilities.scope, isConnected(scope.gatewayId) else { return }
        if let gatewayId, scope.gatewayId != gatewayId { return }
        let tabs = capabilityTasks.pendingPollRefresh
        guard !tabs.isEmpty else { return }
        capabilityTasks.pendingPollRefresh.removeAll()
        let context = capabilityActionContext
        for tab in tabs { dispatchCapabilityAction(context) { await self.loadCapabilityTab(tab) } }
    }

    private func delayCapabilityPoll(until deadline: ContinuousClock.Instant) async {
        let id = UUID()
        let delay = Task<Void, Never> { _ = try? await ContinuousClock().sleep(until: deadline) }
        capabilityTasks.pollDelays[id] = delay
        defer { capabilityTasks.pollDelays[id] = nil }
        await withTaskCancellationHandler {
            await delay.value
        } onCancel: {
            delay.cancel()
        }
    }

    private func waitForCapabilityPoll(scope: ProfileScope, generation: Int, deadline: ContinuousClock.Instant,
                                       interval: Duration) async -> Bool {
        let clock = ContinuousClock()
        if isAppActive, interval > .zero {
            await delayCapabilityPoll(until: min(deadline, clock.now.advanced(by: interval)))
        }
        while !Task.isCancelled, stillScoped(scope, generation), clock.now < deadline {
            if isAppActive { return true }
            await delayCapabilityPoll(until: deadline)
        }
        return false
    }

    // MARK: - Skills (`skills-tab.tsx`, `api/skills.ts`)

    func loadSkills(_ scope: ProfileScope) async {
        let generation = capabilityTasks.generation
        if capabilities.scope == scope, capabilities.skills?.value == nil { capabilities.skills = .loading }
        await capabilityRead(.skills, scope, { try await client.capabilitySkills(gatewayId: scope.gatewayId, profile: scope.profile) }) { result in
            switch result {
            case .success(let rows): capabilities.skills = .loaded(rows)
            case .failure(let error): if capabilities.skills?.value == nil { capabilities.skills = .failed(error.hermesMessage) }
            }
        }
        guard stillScoped(scope, generation) else { return }
        if capabilities.scope == scope, capabilities.official?.value == nil { capabilities.official = .loading }
        await capabilityRead(.officialSkills, scope, { try await client.hubOfficialSkills(gatewayId: scope.gatewayId, profile: scope.profile) }) { result in
            if case .success(let rows) = result { capabilities.official = .loaded(rows) }
            else if case .failure(let error) = result, capabilities.official?.value == nil { capabilities.official = .failed(error.hermesMessage) }
        }
    }

    /// Installed skills matching the search (name, description or category), as listed.
    var filteredSkills: [SkillRow] {
        let rows = capabilities.skills?.value ?? []
        let q = capabilities.query.trimmingCharacters(in: .whitespaces).lowercased()
        guard !q.isEmpty else { return rows }
        return rows.filter { [$0.name, $0.description, $0.category ?? ""].contains { $0.lowercased().contains(q) } }
    }

    /// The official catalog's skills not installed here ("available to install").
    var availableOfficialSkills: [HubSkill] {
        let installed = Set((capabilities.skills?.value ?? []).map(\.name))
        return (capabilities.official?.value ?? []).filter { !$0.installed && !installed.contains($0.name) }
    }

    /// Turn skills on or off one by one, painted at once and put back when a write fails
    /// (`applyEnabled`, `skills-tab.tsx:80-134`); the list is re-read afterwards. One change at a
    /// time: the gateway saves one disabled list.
    func setSkillsEnabled(_ names: [String], _ enabled: Bool) async {
        guard let scope = capabilities.scope, !capabilities.busy.contains("skills"), !names.isEmpty else { return }
        let generation = capabilityTasks.generation
        invalidateCapabilityReads(.skills)
        capabilities.busy.insert("skills")
        defer { endCapabilityWrite("skills", scope: scope, generation: generation) }
        for name in names {
            if stillScoped(scope, generation) { paintSkill(name) { $0.enabled = enabled } }
            do {
                try await client.setSkillEnabled(gatewayId: scope.gatewayId, profile: scope.profile, name: name, enabled: enabled)
            } catch {
                guard stillScoped(scope, generation) else { return }
                paintSkill(name) { $0.enabled = !enabled }
                capabilities.error = "Could not update \(names.count > 1 ? "the skills" : name): \(error.hermesMessage)"
                break
            }
        }
        guard stillScoped(scope, generation) else { return }
        await loadSkills(scope)
    }

    func setSkillLocked(_ name: String, _ locked: Bool) async {
        let key = "skill-lock:\(name)"
        guard let scope = capabilities.scope, !capabilities.busy.contains(key) else { return }
        let generation = capabilityTasks.generation
        invalidateCapabilityReads(.skills)
        capabilities.busy.insert(key)
        defer { endCapabilityWrite(key, scope: scope, generation: generation) }
        paintSkill(name) { $0.locked = locked }
        do {
            try await client.setSkillLocked(gatewayId: scope.gatewayId, profile: scope.profile, name: name, locked: locked)
        } catch {
            // An answer for a scope no longer shown paints nothing (review P3-7).
            guard stillScoped(scope, generation) else { return }
            paintSkill(name) { $0.locked = !locked }
            capabilities.error = "Could not update \(name): \(error.hermesMessage)"
        }
        if stillScoped(scope, generation) { await loadSkills(scope) }
    }

    private func paintSkill(_ name: String, _ change: (inout SkillRow) -> Void) {
        guard var rows = capabilities.skills?.value, let i = rows.firstIndex(where: { $0.name == name }) else { return }
        change(&rows[i])
        capabilities.skills = .loaded(rows)
    }

    /// Show a skill's detail with its whole `SKILL.md` (`skill-detail.tsx:37-41`).
    func selectSkill(_ name: String?) async {
        capabilities.selectedSkill = name
        guard let name, let scope = capabilities.scope,
              capabilities.skillContents[name]?.value == nil, capabilities.skillContents[name]?.isLoading != true else { return }
        capabilities.skillContents[name] = .loading
        await capabilityRead(.skillContent(name), scope, { try await client.skillContent(gatewayId: scope.gatewayId, profile: scope.profile, name: name) }) { result in
            switch result {
            case .success(let content): capabilities.skillContents[name] = .loaded(content)
            case .failure(let error): capabilities.skillContents[name] = .failed(error.hermesMessage)
            }
        }
    }

    /// Search the Hub (`searchSkillsHub`); a blank query clears the results.
    func searchHub() async {
        guard let scope = capabilities.scope else { return }
        let query = capabilities.hubQuery.trimmingCharacters(in: .whitespaces)
        guard !query.isEmpty else {
            invalidateCapabilityReads(.hubSearch)
            capabilities.hubResults = nil
            return
        }
        capabilities.hubResults = .loading
        await capabilityRead(.hubSearch, scope, { try await client.hubSearch(gatewayId: scope.gatewayId, profile: scope.profile, query: query) }) { result in
            switch result {
            case .success(let found): capabilities.hubResults = .loaded(found)
            case .failure(let error): capabilities.hubResults = .failed(error.hermesMessage)
            }
        }
    }

    /// A Hub skill's details without installing it (`previewSkillHub`).
    func previewHubSkill(_ identifier: String?) async {
        guard let identifier, let scope = capabilities.scope else { closeHubPreview(); return }
        capabilities.hubPreview = .loading
        await capabilityRead(.hubPreview, scope, { try await client.hubPreview(gatewayId: scope.gatewayId, profile: scope.profile, identifier: identifier) }) { result in
            switch result {
            case .success(let preview): capabilities.hubPreview = .loaded(preview)
            case .failure(let error): capabilities.hubPreview = .failed(error.hermesMessage)
            }
        }
    }

    func closeHubPreview() {
        invalidateCapabilityReads(.hubPreview)
        capabilities.hubPreview = nil
    }

    /// Install from the Hub: the gateway spawns the install and the app tails it until it ends
    /// (`runHubAction`, `store/hub-actions.ts:82-170`). Only a clean exit counts; the lists are
    /// read again either way.
    func installHubSkill(_ identifier: String) async {
        await runHubAction(key: identifier, kind: .install) { scope in
            try await self.client.hubInstall(gatewayId: scope.gatewayId, profile: scope.profile, identifier: identifier)
        }
    }

    func requestUninstallSkill(_ name: String) {
        requestCapabilityConfirmation(.uninstallSkill(name))
    }

    private func runHubAction(key: String, kind: HubActionState.Kind, start: (ProfileScope) async throws -> String) async {
        guard let scope = capabilities.scope, capabilities.hubActions[key]?.running != true else { return }
        let generation = capabilityTasks.generation
        invalidateCapabilityReads(.skills, .officialSkills)
        var state = HubActionState(kind: kind, running: true, lines: [], failure: nil)
        capabilities.hubActions[key] = state
        let request = UUID()
        capabilityTasks.hubActionRequests[key] = request
        let deadline = ContinuousClock().now.advanced(by: capabilityTasks.hubWaitLimit)
        let timeoutMessage = "Stopped waiting for the result. The gateway may still be working."
        let timeout = Task { [weak self] in
            try? await ContinuousClock().sleep(until: deadline)
            guard let self, !Task.isCancelled, self.stillScoped(scope, generation),
                  self.capabilityTasks.hubActionRequests[key] == request,
                  var pending = self.capabilities.hubActions[key] else { return }
            pending.failure = timeoutMessage
            await self.finishHubAction(pending, key: key, scope: scope, generation: generation)
        }
        defer { timeout.cancel() }
        do {
            let action = try await start(scope)
            var interval: Duration = .zero
            while await waitForCapabilityPoll(scope: scope, generation: generation, deadline: deadline, interval: interval) {
                guard capabilityTasks.hubActionRequests[key] == request else { return }
                let status: ActionStatus
                do {
                    status = try await client.actionStatus(gatewayId: scope.gatewayId, profile: scope.profile, name: action)
                } catch HermesError.NotConnected, HermesError.Connection(_), HermesError.P2p(_, _) {
                    // A dropped socket (back from the background, a network change) is not the
                    // action failing: keep asking until the deadline, as `followConnectorOperation`
                    // does. Never spin: wait at least a moment between tries.
                    interval = max(capabilityTasks.hubPoll, .milliseconds(100))
                    continue
                }
                guard stillScoped(scope, generation), capabilityTasks.hubActionRequests[key] == request else { return }
                state.lines = status.lines
                state.running = status.running
                state.exitCode = status.exitCode
                capabilities.hubActions[key] = state
                if !status.running {
                    if let code = status.exitCode, code != 0 { state.failure = Self.hubFailure(status.lines, code: code) }
                    break
                }
                interval = capabilityTasks.hubPoll
            }
        } catch {
            state.failure = error.hermesMessage
        }
        guard stillScoped(scope, generation), capabilityTasks.hubActionRequests[key] == request else { return }
        if state.running, state.failure == nil { state.failure = timeoutMessage }
        await finishHubAction(state, key: key, scope: scope, generation: generation)
    }

    private func finishHubAction(_ result: HubActionState, key: String, scope: ProfileScope, generation: Int) async {
        capabilityTasks.hubActionRequests[key] = nil
        var state = result
        state.running = false
        capabilities.hubActions[key] = state
        let kind = state.kind
        if let failure = state.failure {
            capabilities.error = "\(kind == .install ? "Install" : "Uninstall") failed: \(failure)"
        } else if state.succeeded {
            capabilities.notice = kind == .install ? "Installed. It applies to new sessions." : "Uninstalled."
        } else {
            // No exit code (the gateway lost the run): neither done nor failed, as desktop flips a row
            // only on `exitCode === 0` (`store/hub-actions.ts:119-123`; review P3-8).
            capabilities.notice = "The gateway did not say how the \(kind.rawValue) ended. The lists were read again."
        }
        if isAppActive {
            await loadSkills(scope)
            if stillScoped(scope, generation), isAppActive, capabilities.hubResults?.value != nil { await searchHub() }
        } else {
            capabilityTasks.pendingPollRefresh.insert(.skills)
        }
    }

    /// `parseInstallBlocked` (`store/hub-actions.ts:196-227`): the scan gate's refusal reads as such;
    /// anything else is the log's last three lines.
    static func hubFailure(_ lines: [String], code: Int64) -> String {
        let text = lines.joined(separator: "\n")
        if text.range(of: #"Not installed:\s+the security scan found\s+(?:\d+\s+)?high-risk\s+pattern"#, options: [.regularExpression, .caseInsensitive]) != nil
            || text.range(of: #"Installation blocked:.*\(\S+ source \+ \S+ verdict, \d+ findings?\)"#, options: [.regularExpression, .caseInsensitive]) != nil {
            return "The security scan found high-risk patterns, so Hermes did not install it."
        }
        let tail = lines.suffix(3).joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines)
        return tail.isEmpty ? "Action exited with code \(code)" : tail
    }

    // MARK: - Toolsets (`toolsets-tab.tsx`, `toolset-detail.tsx`)

    func loadToolsets(_ scope: ProfileScope) async {
        let generation = capabilityTasks.generation
        if capabilities.scope == scope, capabilities.toolsets?.value == nil { capabilities.toolsets = .loading }
        await capabilityRead(.toolsets, scope, { try await client.capabilityToolsets(gatewayId: scope.gatewayId, profile: scope.profile) }) { result in
            switch result {
            case .success(let rows): capabilities.toolsets = .loaded(rows)
            case .failure(let error): if capabilities.toolsets?.value == nil { capabilities.toolsets = .failed(error.hermesMessage) }
            }
        }
        if stillScoped(scope, generation), capabilities.toolsets?.value?.contains(where: { $0.name == Self.terminalToolset }) == true {
            await loadTerminalBackends(scope)
        }
    }

    var filteredToolsets: [ToolsetRow] {
        let rows = capabilities.toolsets?.value ?? []
        let q = capabilities.query.trimmingCharacters(in: .whitespaces).lowercased()
        guard !q.isEmpty else { return rows }
        // Search understands tool names, not just titles (`index.tsx:104-109`).
        return rows.filter { ([$0.name, $0.label, $0.description] + $0.tools).contains { $0.lowercased().contains(q) } }
    }

    /// Toggle a toolset, painted at once, put back on failure (`toolsets-tab.tsx:86-104`).
    /// Owner decision (binding, matches desktop `toolsets-data.ts:40`): `computer_use` may be turned
    /// both on and off here (`tools.py:274-336`); TCC permission grants stay out of scope.
    func setToolsetEnabled(_ name: String, _ enabled: Bool) async {
        guard let scope = capabilities.scope, !capabilities.busy.contains("toolset:\(name)") else { return }
        let generation = capabilityTasks.generation
        invalidateCapabilityReads(.toolsets)
        capabilities.busy.insert("toolset:\(name)")
        defer { endCapabilityWrite("toolset:\(name)", scope: scope, generation: generation) }
        paintToolset(name) { $0.enabled = enabled }
        do {
            let outcome = try await client.setToolsetEnabled(gatewayId: scope.gatewayId, profile: scope.profile, name: name, enabled: enabled)
            guard stillScoped(scope, generation) else { return }
            if let setup = outcome.postSetupStarted { capabilities.notice = "The gateway is installing what \(name) needs (\(setup))." }
        } catch {
            guard stillScoped(scope, generation) else { return }
            paintToolset(name) { $0.enabled = !enabled }
            capabilities.error = "Could not update \(name): \(error.hermesMessage)"
        }
        if stillScoped(scope, generation) { await loadToolsets(scope) }
    }

    private func paintToolset(_ name: String, _ change: (inout ToolsetRow) -> Void) {
        guard var rows = capabilities.toolsets?.value, let i = rows.firstIndex(where: { $0.name == name }) else { return }
        change(&rows[i])
        capabilities.toolsets = .loaded(rows)
    }

    func loadTerminalBackends(_ scope: ProfileScope) async {
        if capabilities.scope == scope, capabilities.terminal?.value == nil { capabilities.terminal = .loading }
        await capabilityRead(.terminal, scope, { try await client.terminalBackends(gatewayId: scope.gatewayId, profile: scope.profile) }) { result in
            switch result {
            case .success(let backends): capabilities.terminal = .loaded(backends)
            case .failure(let error): capabilities.terminal = .failed(error.hermesMessage)
            }
        }
    }

    /// Pick the terminal backend (`selectTerminalBackend`); one that needs setup is allowed, the
    /// row says what is missing.
    func selectTerminalBackend(_ backend: String) async {
        let key = "terminal-backend"
        guard let scope = capabilities.scope, !capabilities.busy.contains(key) else { return }
        let generation = capabilityTasks.generation
        invalidateCapabilityReads(.terminal)
        capabilities.busy.insert(key)
        defer { endCapabilityWrite(key, scope: scope, generation: generation) }
        do {
            try await client.selectTerminalBackend(gatewayId: scope.gatewayId, profile: scope.profile, backend: backend)
        } catch {
            guard stillScoped(scope, generation) else { return }
            capabilities.error = "Could not switch the terminal backend: \(error.hermesMessage)"
        }
        guard stillScoped(scope, generation) else { return }
        await loadTerminalBackends(scope)
    }

    // MARK: - Backend plugins (`plugins-tab.tsx`, Agent column)

    func loadBackendPlugins(_ scope: ProfileScope) async {
        if capabilities.scope == scope, capabilities.plugins?.value == nil { capabilities.plugins = .loading }
        await capabilityRead(.plugins, scope, { try await client.backendPlugins(gatewayId: scope.gatewayId, profile: scope.profile) }) { result in
            switch result {
            case .success(let rows): capabilities.plugins = .loaded(rows)
            case .failure(let error): if capabilities.plugins?.value == nil { capabilities.plugins = .failed(error.hermesMessage) }
            }
        }
    }

    func setBackendPluginEnabled(_ plugin: BackendPlugin, _ enabled: Bool) async {
        let key = "plugin:\(plugin.key)"
        guard let scope = capabilities.scope, !capabilities.busy.contains(key) else { return }
        let generation = capabilityTasks.generation
        invalidateCapabilityReads(.plugins)
        capabilities.busy.insert(key)
        defer { endCapabilityWrite(key, scope: scope, generation: generation) }
        do {
            let outcome = try await client.setBackendPluginEnabled(gatewayId: scope.gatewayId, profile: scope.profile, key: plugin.key, enable: enabled)
            if outcome.restartRequired, stillScoped(scope, generation) { capabilities.notice = "\(plugin.name) takes effect after the gateway restarts." }
        } catch {
            if stillScoped(scope, generation) { capabilities.error = "Could not update \(plugin.name): \(error.hermesMessage)" }
        }
        if stillScoped(scope, generation) { await loadBackendPlugins(scope) }
    }

    /// Only user installs can be removed (`plugins_cmd_remove.py:144-155`).
    func canRemove(_ plugin: BackendPlugin) -> Bool { plugin.source != "bundled" }

    func requestRemoveBackendPlugin(_ plugin: BackendPlugin) {
        guard canRemove(plugin) else { return }
        requestCapabilityConfirmation(.removeBackendPlugin(plugin.name))
    }

    // MARK: - Gateway plugin install (`plugins.manage inspect` & `install`, agent half only)

    /// Child sheet over `CapabilitiesSheet`: blocked while a sudo/secret prompt shows anywhere
    /// so opening it never disrupts an active `SecureInputSheet` (`opensSheetsNow` + presenter).
    var canOpenPluginInstall: Bool {
        opensSheetsNow && presentedSecureInput == nil && capabilities.scope != nil
    }

    var pluginInstallProfileOptions: [String] {
        guard let scope = capabilities.scope else { return [] }
        let names = (sidebar[scope.gatewayId] ?? []).map(\.profile.name)
        var seen: [String] = []
        for name in names where !seen.contains(name) { seen.append(name) }
        if !seen.contains(scope.profile) { seen.insert(scope.profile, at: 0) }
        return seen
    }

    /// Open the plugin install sheet (`plugin-install-modal.tsx`). Passing `catalogName` jumps
    /// straight into resolving the catalog entry and probing it (`plugin-catalog-install.ts`).
    func requestPluginInstall(sourceKind: PluginInstallSheetState.SourceKind = .git, catalogName: String? = nil) async {
        guard canOpenPluginInstall, capabilities.pluginInstall?.isInstalling != true else { return }
        let trimmedCatalog = catalogName?.trimmingCharacters(in: .whitespacesAndNewlines)
        if let name = trimmedCatalog, !name.isEmpty {
            capabilities.pluginInstall = PluginInstallSheetState(sourceKind: .catalog, sourceInput: name)
            await submitPluginInstallSource()
            return
        }
        capabilities.pluginInstall = PluginInstallSheetState(sourceKind: sourceKind)
    }

    func closePluginInstall() {
        // Never mid-install: the answer would be dropped (desktop `plugin-install-modal.tsx:178-182`).
        guard capabilities.pluginInstall?.isInstalling != true else { return }
        capabilities.pluginInstall = nil
    }

    func submitPluginInstallSource() async {
        guard var state = capabilities.pluginInstall, state.review == nil, !state.lookingUpCatalog,
              let scope = capabilities.scope else { return }
        let trimmed = state.sourceInput.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            state.sourceError = state.sourceKind == .catalog
                ? "Enter a curated plugin catalog name."
                : "Enter a Git repository URL or owner/repo."
            capabilities.pluginInstall = state
            return
        }
        state.sourceError = nil
        let generation = capabilityTasks.generation
        switch state.sourceKind {
        case .git:
            state.step = .review(PluginInstallSheetState.Review(repo: trimmed, profile: scope.profile))
            capabilities.pluginInstall = state
            await probePluginInstall(sheetId: state.id)
        case .catalog:
            state.lookingUpCatalog = true
            capabilities.pluginInstall = state
            let lookup: PluginCatalogLookup
            do {
                lookup = try await client.lookupPluginCatalog(gatewayId: scope.gatewayId, profile: scope.profile, name: trimmed)
            } catch {
                guard capabilities.pluginInstall?.id == state.id, capabilityTasks.generation == generation else { return }
                capabilities.pluginInstall?.lookingUpCatalog = false
                capabilities.pluginInstall?.sourceError = error.hermesMessage
                return
            }
            guard capabilities.pluginInstall?.id == state.id, capabilityTasks.generation == generation else { return }
            capabilities.pluginInstall?.lookingUpCatalog = false
            switch lookup.status {
            case "found":
                guard let entry = lookup.entry else {
                    capabilities.pluginInstall?.sourceError = "Catalog entry “\(trimmed)” was empty."
                    return
                }
                let review = PluginInstallSheetState.Review(
                    repo: entry.repo,
                    catalogName: entry.name,
                    catalogTier: entry.tier,
                    catalogSha: entry.sha.isEmpty ? nil : entry.sha,
                    catalogSubdir: entry.subdir.isEmpty ? nil : entry.subdir,
                    profile: scope.profile
                )
                capabilities.pluginInstall?.step = .review(review)
                await probePluginInstall(sheetId: state.id)
            case "invalid_name":
                capabilities.pluginInstall?.sourceError = "Catalog names use letters, numbers, '-' or '_'."
            case "unknown":
                capabilities.pluginInstall?.sourceError = "“\(trimmed)” is not in the Hermes plugin catalog."
            default:
                capabilities.pluginInstall?.sourceError = "The plugin catalog is unavailable right now."
            }
        }
    }

    /// Run `plugins.manage inspect` (`use-plugin-probe.ts`, `methods_tools.py:1789-1797`).
    func probePluginInstall(sheetId: UUID? = nil) async {
        guard var state = capabilities.pluginInstall,
              case .review(var review) = state.step,
              !review.probing, !review.installing,
              review.refValidationError == nil,
              sheetId == nil || state.id == sheetId,
              let scope = capabilities.scope else { return }
        let generation = capabilityTasks.generation
        let request = UUID()
        review.probing = true
        review.probeRequest = request
        // Clear any previous inspection when starting a probe so failed re-probes can't keep the
        // old commit installable (`use-plugin-probe.ts:44`).
        review.probe = nil
        review.probeError = nil
        review.pinInspectionUnavailable = false
        review.needsLegacyConfirm = false
        state.step = .review(review)
        capabilities.pluginInstall = state

        let inspection: PluginInspection
        do {
            if let pin = review.pin {
                inspection = try await inspectPluginPin(pin, review: review, gatewayId: scope.gatewayId)
            } else {
                inspection = try await client.inspectPlugin(gatewayId: scope.gatewayId, profile: review.profile,
                                                            identifier: review.repo, catalogName: review.catalogName)
            }
        } catch {
            guard capabilities.pluginInstall?.id == state.id,
                  case .review(var latest) = capabilities.pluginInstall?.step,
                  latest.probeRequest == request, stillScoped(scope, generation), !Task.isCancelled else { return }
            latest.probing = false
            latest.probeRetryable = true
            latest.pinInspectionUnavailable = review.pin != nil
            latest.probeError = review.pin == nil ? error.hermesMessage : "The gateway couldn’t inspect the pinned commit."
            capabilities.pluginInstall?.step = .review(latest)
            return
        }

        guard capabilities.pluginInstall?.id == state.id,
              case .review(var latest) = capabilities.pluginInstall?.step,
              latest.probeRequest == request, stillScoped(scope, generation), !Task.isCancelled else { return }
        latest.probing = false
        if let pin = review.pin, !inspection.ok || inspection.sha != pin {
            latest.pinInspectionUnavailable = true
            latest.probeRetryable = true
            latest.probeError = "The gateway didn’t return an inspection for the pinned commit."
            capabilities.pluginInstall?.step = .review(latest)
            return
        }
        latest.probe = inspection
        if inspection.unavailable {
            latest.probeRetryable = false
            latest.probeError = "Plugin inspection is unavailable in this environment."
        } else if !inspection.ok {
            latest.probeRetryable = true
            latest.probeError = inspection.error ?? "Could not inspect repository."
        } else if !inspection.agent && inspection.desktop {
            latest.probeRetryable = false
            latest.probeError = "This repository only includes a Desktop UI plugin. Desktop UI plugins cannot be installed from this app."
        } else if !inspection.agent {
            latest.probeRetryable = false
            latest.probeError = "This repository does not include an agent plugin."
        } else {
            latest.probeRetryable = true
            latest.probeError = nil
        }
        capabilities.pluginInstall?.step = .review(latest)
    }

    /// The typed inspection RPC has no ref parameter. Accept a raw inspection only when the
    /// gateway confirms the exact commit, since older gateways may reject or ignore the ref.
    private func inspectPluginPin(_ pin: String, review: PluginInstallSheetState.Review, gatewayId: String) async throws -> PluginInspection {
        let params = ["action": "inspect", "identifier": review.repo, "profile": review.profile, "ref": pin]
        let data = try JSONEncoder().encode(params)
        let json = try await client.callRaw(gatewayId: gatewayId, method: "plugins.manage",
                                            paramsJson: String(decoding: data, as: UTF8.self))
        struct Inspection: Decodable {
            var ok: Bool?
            var agent: Bool?
            var desktop: Bool?
            var agentName: String?
            var desktopName: String?
            var sha: String?
            var warnings: [String]?
            var insecure: Bool?
            var error: String?
        }
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let result = try decoder.decode(Inspection.self, from: Data(json.utf8))
        return PluginInspection(ok: result.ok == true, agent: result.agent == true, desktop: result.desktop == true,
                                agentName: result.agentName, desktopName: result.desktopName, sha: result.sha?.lowercased(),
                                warnings: result.warnings ?? [], insecure: result.insecure == true, error: result.error,
                                unavailable: false, timedOut: false)
    }

    /// Run `plugins.manage install` for the gateway (agent) half (`plugin-install-run.ts`,
    /// `methods_tools.py:1772-1786`). Never invokes `install_desktop`.
    func runPluginInstall(withoutReviewedCommit: Bool = false) async {
        guard var state = capabilities.pluginInstall,
              case .review(var review) = state.step, let scope = capabilities.scope else { return }
        if withoutReviewedCommit {
            guard review.canInstallUnreviewedPin || (review.canInstall && review.needsLegacyConfirm) else { return }
        } else {
            guard review.canInstall, !review.needsLegacyConfirm else { return }
        }
        let generation = capabilityTasks.generation
        let inspectedSha = withoutReviewedCommit ? nil : review.reviewedCommit
        if review.profile == scope.profile { invalidateCapabilityReads(.plugins) }

        review.installing = true
        review.installError = nil
        review.needsLegacyConfirm = false
        review.sourceMoved = false
        state.step = .review(review)
        capabilities.pluginInstall = state

        let req = PluginInstallRequest(
            identifier: review.repo,
            catalogName: review.catalogName,
            force: review.force,
            enable: review.enable,
            refSha: review.pin,
            inspectedSha: inspectedSha
        )

        let outcome: PluginInstallOutcome
        do {
            outcome = try await client.installAgentPlugin(gatewayId: scope.gatewayId, profile: review.profile, request: req)
        } catch {
            outcome = PluginInstallOutcome(
                status: .failed, pluginName: nil, enabled: false, sha: nil, afterInstallPath: nil,
                warnings: [], missingEnv: [], pythonDependencies: [], knownIssues: [],
                liveMcpServers: [], liveSkills: [], nextChat: false, restartRequired: false, error: error.hermesMessage
            )
        }

        await handlePluginInstallOutcome(outcome, sheetId: state.id, gatewayId: scope.gatewayId, profile: review.profile, generation: generation)
    }

    private func handlePluginInstallOutcome(
        _ outcome: PluginInstallOutcome,
        sheetId: UUID,
        gatewayId: String,
        profile: String,
        generation: Int
    ) async {
        guard capabilities.pluginInstall?.id == sheetId,
              case .review(var review) = capabilities.pluginInstall?.step,
              capabilityTasks.generation == generation else { return }
        review.installing = false
        switch outcome.status {
        case .installed:
            let pluginName = outcome.pluginName ?? review.probe?.agentName ?? review.repo
            capabilities.pluginInstall = nil
            capabilities.notice = Self.formatPluginInstallNotice(outcome, name: pluginName)
        case .sourceMoved:
            review.sourceMoved = true
            review.installError = outcome.error
            capabilities.pluginInstall?.step = .review(review)
            await probePluginInstall(sheetId: sheetId)
        case .alreadyExists:
            review.canForce = true
            review.advancedExpanded = true
            review.installError = outcome.error ?? "Plugin is already installed. Turn on Force reinstall to replace it."
            capabilities.pluginInstall?.step = .review(review)
        case .inspectedShaUnsupported:
            review.needsLegacyConfirm = true
            review.installError = nil
            capabilities.pluginInstall?.step = .review(review)
        case .timedOut:
            review.uncertain = true
            review.installError = "Hermes stopped waiting for the install result, but the plugin may still be installing. Close this sheet and tap Refresh in Plugins before trying Install again."
            capabilities.pluginInstall?.step = .review(review)
        case .failed:
            review.installError = outcome.error ?? "Agent plugin install failed."
            capabilities.pluginInstall?.step = .review(review)
        }
        let targetScope = ProfileScope(gatewayId: gatewayId, profile: profile)
        if stillScoped(targetScope, generation) { await loadBackendPlugins(targetScope) }
        if !capabilities.shown, capabilities.pluginInstall == nil {
            leaveCapabilities()
        }
    }

    private static func formatPluginInstallNotice(_ outcome: PluginInstallOutcome, name: String) -> String {
        var parts = ["Agent plugin \(name) installed"]
        let connectedTools = outcome.liveMcpServers.filter(\.connected).reduce(0) { $0 + $1.tools.count }
        if connectedTools > 0 {
            parts.append(connectedTools == 1 ? "1 tool connected" : "\(connectedTools) tools connected")
        }
        if !outcome.liveSkills.isEmpty {
            parts.append(outcome.liveSkills.count == 1 ? "skill \(outcome.liveSkills[0]) ready" : "\(outcome.liveSkills.count) skills ready")
        }
        if outcome.nextChat { parts.append("more tools available in your next chat") }
        if outcome.restartRequired { parts.append("restart gateway to finish loading") }
        var text = parts.joined(separator: " · ") + "."
        if !outcome.missingEnv.isEmpty {
            text += " Needs key(s) in gateway .env: \(outcome.missingEnv.joined(separator: ", "))."
        }
        if !outcome.warnings.isEmpty {
            text += " " + outcome.warnings.joined(separator: " ")
        }
        return text
    }

    // MARK: - MCP servers (Connectors tab)

    func loadMcpServers(_ scope: ProfileScope) async {
        let generation = capabilityTasks.generation
        if capabilities.scope == scope, capabilities.mcp?.value == nil { capabilities.mcp = .loading }
        await capabilityRead(.mcpServers, scope, { try await client.mcpServers(gatewayId: scope.gatewayId, profile: scope.profile) }) { result in
            switch result {
            case .success(let rows): capabilities.mcp = .loaded(rows)
            case .failure(let error): if capabilities.mcp?.value == nil { capabilities.mcp = .failed(error.hermesMessage) }
            }
        }
        guard stillScoped(scope, generation) else { return }
        await capabilityRead(.mcpCatalog, scope, { try await client.mcpCatalog(gatewayId: scope.gatewayId, profile: scope.profile) }) { result in
            if case .success(let entries) = result { capabilities.mcpCatalog = entries }
        }
    }

    /// Why the scope's MCP servers cannot be turned on or off or edited here: those two writes are
    /// REST only (`api/mcp.ts:36-49,77-84`), while the rest of the tab rides the socket (review P3-10).
    var mcpRestUnavailable: String? {
        guard let scope = capabilities.scope, !hasRestAccess(scope.gatewayId) else { return nil }
        return "Turning servers on or off and editing them need REST access, which this gateway’s credential does not give."
    }

    func beginMcpForm(_ server: McpServer? = nil) {
        guard server?.plugin == nil, server == nil || mcpRestUnavailable == nil else { return }
        capabilities.mcpFormError = nil
        let form = server.map(McpServerForm.init(editing:)) ?? McpServerForm()
        capabilities.originalMcpForm = form
        capabilities.mcpForm = form
    }

    func closeMcpForm() {
        capabilities.mcpForm = nil
        capabilities.originalMcpForm = nil
        capabilities.mcpFormError = nil
    }

    private func invalidateMcpServer(_ name: String) {
        invalidateCapabilityReads(.mcpServers, .mcpCatalog, .mcpTest(name))
        capabilities.mcpTests[name] = nil
    }

    /// Add (`mcp.servers.add`) or edit (the editor's whole-map save) the form's server.
    func saveMcpForm() async {
        guard let scope = capabilities.scope, let form = capabilities.mcpForm, form.isComplete,
              !capabilities.busy.contains("mcp-form") else { return }
        if form.editing, let reason = mcpRestUnavailable {
            capabilities.mcpFormError = reason
            return
        }
        let generation = capabilityTasks.generation
        invalidateMcpServer(form.draft.name)
        capabilities.busy.insert("mcp-form")
        defer { endCapabilityWrite("mcp-form", scope: scope, generation: generation) }
        do {
            if form.editing {
                try await client.mcpEditServer(gatewayId: scope.gatewayId, profile: scope.profile, draft: form.draft)
            } else {
                _ = try await client.mcpAddServer(gatewayId: scope.gatewayId, profile: scope.profile, draft: form.draft)
            }
            guard stillScoped(scope, generation) else { return }
            closeMcpForm()
            capabilities.notice = "Saved “\(form.draft.name)”. It applies to new sessions."
        } catch {
            guard stillScoped(scope, generation) else { return }
            capabilities.mcpFormError = Self.redactedMcpText(error.hermesMessage)
        }
        invalidateMcpServer(form.draft.name)
        await loadMcpServers(scope)
    }

    /// Add a catalog entry by its preset and store each key it requires under that key's own name
    /// (`GITHUB_TOKEN`, not the default `MCP_<NAME>_API_KEY`), then test it: the same steps as Bots'
    /// setup (`mcp-setup.tsx:157-230`; review P3-9). Keys go straight to the gateway.
    func addMcpFromCatalog(_ entry: McpCatalogEntry, keys: [String: String] = [:]) async {
        guard let scope = capabilities.scope else { return }
        let generation = capabilityTasks.generation
        invalidateMcpServer(entry.name)
        let result = await setUpMcpCatalogEntry(gatewayId: scope.gatewayId, profile: scope.profile, entry: entry, keys: keys)
        guard stillScoped(scope, generation) else { return }
        invalidateMcpServer(entry.name)
        if result.ok { capabilities.notice = "Added \(entry.name). \(result.message)." } else { capabilities.error = "\(entry.name): \(result.message)" }
        await loadMcpServers(scope)
    }

    func setMcpEnabled(_ server: McpServer, _ enabled: Bool) async {
        guard let scope = capabilities.scope, server.plugin == nil else { return }
        if let reason = mcpRestUnavailable {
            capabilities.error = reason
            return
        }
        let generation = capabilityTasks.generation
        invalidateMcpServer(server.name)
        do {
            try await client.mcpSetEnabled(gatewayId: scope.gatewayId, profile: scope.profile, name: server.name, enabled: enabled)
        } catch {
            guard stillScoped(scope, generation) else { return }
            capabilities.error = "Could not update \(server.name): \(Self.redactedMcpText(error.hermesMessage))"
        }
        guard stillScoped(scope, generation) else { return }
        invalidateMcpServer(server.name)
        await loadMcpServers(scope)
    }

    /// Store a server's API key on the gateway. The value comes straight from the secure field and
    /// is neither kept nor logged here; the gateway writes it to the profile's `.env`.
    func setMcpApiKey(_ server: McpServer, envVar: String?, value: String) async -> Bool {
        guard let scope = capabilities.scope, !value.isEmpty else { return false }
        let generation = capabilityTasks.generation
        invalidateMcpServer(server.name)
        do {
            let stored = try await client.mcpSetApiKey(gatewayId: scope.gatewayId, profile: scope.profile, name: server.name, envVar: envVar, value: value)
            guard stillScoped(scope, generation) else { return false }
            invalidateMcpServer(server.name)
            capabilities.notice = "Saved the key for \(server.name) as \(stored) on the gateway."
            await loadMcpServers(scope)
            return true
        } catch {
            guard stillScoped(scope, generation) else { return false }
            capabilities.error = "Could not save the key for \(server.name): \(Self.redactedMcpText(error.hermesMessage))"
            invalidateMcpServer(server.name)
            await loadMcpServers(scope)
            return false
        }
    }

    /// Connect, list tools, disconnect (`testMcpServer`).
    func testMcpServer(_ name: String) async {
        guard let scope = capabilities.scope, capabilities.mcpTests[name]?.isLoading != true else { return }
        capabilities.mcpTests[name] = .loading
        await capabilityRead(.mcpTest(name), scope, { try await client.mcpTestServer(gatewayId: scope.gatewayId, profile: scope.profile, name: name) }) { result in
            switch result {
            case .success(let outcome): capabilities.mcpTests[name] = .loaded(outcome)
            case .failure(let error): capabilities.mcpTests[name] = .failed(Self.redactedMcpText(error.hermesMessage))
            }
        }
    }

    func requestRemoveMcpServer(_ server: McpServer) {
        guard server.plugin == nil else { return }
        requestCapabilityConfirmation(.removeMcpServer(server.name))
    }

    // MARK: - Connectors (`connectors-tab.tsx`, `connectors/data/rpc.ts`)

    func loadConnectors(_ scope: ProfileScope) async {
        let generation = capabilityTasks.generation
        if capabilities.scope == scope, capabilities.connectors?.value == nil { capabilities.connectors = .loading }
        await capabilityRead(.connectors, scope, { try await client.connectors(gatewayId: scope.gatewayId, profile: scope.profile) }) { result in
            switch result {
            case .success(let list): capabilities.connectors = .loaded(list)
            case .failure(let error): if capabilities.connectors?.value == nil { capabilities.connectors = .failed(error.hermesMessage) }
            }
        }
        guard stillScoped(scope, generation) else { return }
        if capabilities.connectors?.value?.available == true {
            await capabilityRead(.accounts, scope, { try await client.connectorAccounts(gatewayId: scope.gatewayId, profile: scope.profile, connector: nil) }) { result in
                if case .success(let accounts) = result { capabilities.accounts = accounts }
            }
        }
        if stillScoped(scope, generation) { await loadMcpServers(scope) }
    }

    /// Start a sign-in and open its page in the browser (`hosted-actions.ts:65-77`), then follow
    /// the operation until it settles. A reconnect names the account it repairs.
    func connectConnector(_ slug: String, reconnect: Bool = false, account: ConnectorAccount? = nil) async {
        let key = "connector:\(slug)"
        guard let scope = capabilities.scope, !capabilities.busy.contains(key), capabilities.operations[slug] == nil else { return }
        let generation = capabilityTasks.generation
        // Read the current accounts before a connector-level reconnect, even if the list has not loaded yet.
        capabilities.busy.insert(key)
        defer { endCapabilityWrite(key, scope: scope, generation: generation) }
        var target = account
        if reconnect {
            do {
                let accounts = try await client.connectorAccounts(gatewayId: scope.gatewayId, profile: scope.profile, connector: slug)
                    .filter { $0.connector == slug }
                guard stillScoped(scope, generation) else { return }
                invalidateCapabilityReads(.accounts)
                capabilities.accounts.removeAll { $0.connector == slug }
                capabilities.accounts.append(contentsOf: accounts)
                if let account {
                    guard accounts.contains(where: { $0.connectionId == account.connectionId && account.connector == slug }) else {
                        capabilities.error = "That account is no longer available. Refresh and choose an account again."
                        return
                    }
                } else {
                    guard accounts.count <= 1 else {
                        capabilities.error = "Choose which \(slug) account to reconnect."
                        return
                    }
                    target = accounts.first
                }
            } catch {
                guard stillScoped(scope, generation) else { return }
                capabilities.error = "Could not read the accounts for \(slug): \(error.hermesMessage)"
                return
            }
        }
        do {
            let operation = try await client.connectConnector(gatewayId: scope.gatewayId, profile: scope.profile, connector: slug, reconnect: reconnect,
                                                              alias: nil, connectionId: target?.connectionId)
            // A sign-in started for a scope no longer shown is not stored there (review P3-7).
            guard stillScoped(scope, generation) else { return }
            capabilities.operations[slug] = operation
            if let link = Self.signInLink(operation) { openInBrowser?(link) }
            followConnectorOperation(slug, scope: scope)
        } catch {
            guard stillScoped(scope, generation) else { return }
            capabilities.error = "Could not connect \(slug): \(error.hermesMessage)"
        }
    }

    /// The operation's first sign-in link (`connect-element.tsx:21`), validated `http(s)` only.
    static func signInLink(_ operation: ConnectorOperation) -> URL? {
        operation.targets.lazy
            .compactMap(\.connectUrl)
            .compactMap { safeExternalBrowserUrl(raw: $0) }
            .compactMap(URL.init(string:))
            .first
    }

    func openSignInAgain(_ slug: String, operationID: String? = nil) {
        guard let operation = capabilities.operations[slug], operationID == nil || operationID == operation.opId,
              let link = Self.signInLink(operation) else { return }
        openInBrowser?(link)
    }

    /// Stop waiting, as desktop's `giveUp` (`mutations.ts:303-319`, `hosted-actions.ts:105-121`):
    /// the gateway is told to settle the sign-in (`connection.respond {settled_by: continue}`) and
    /// the pending account of each target that never connected is removed (review P3-4).
    func stopWaitingForSignIn(_ slug: String, operationID: String? = nil) async {
        guard let scope = capabilities.scope, let operation = capabilities.operations[slug],
              operationID == nil || operationID == operation.opId else { return }
        let generation = capabilityTasks.generation
        let key = "connector:\(slug)"
        invalidateCapabilityReads(.connectors, .accounts)
        capabilities.busy.insert(key)
        defer { endCapabilityWrite(key, scope: scope, generation: generation) }
        capabilities.operations[slug] = nil
        capabilityTasks.operationPolls[slug]?.cancel()
        capabilityTasks.operationPolls[slug] = nil
        do {
            try await client.giveUpConnectorSignIn(gatewayId: scope.gatewayId, profile: scope.profile, operation: operation)
        } catch {
            if stillScoped(scope, generation) { capabilities.error = "Could not stop the sign-in for \(slug): \(error.hermesMessage)" }
        }
        guard stillScoped(scope, generation) else { return }
        await loadConnectors(scope)
    }

    /// Re-read the sign-in until it settles. The deadline is checked before every read, and an
    /// operation the gateway no longer knows (4004 `unknown_operation`, `methods_connectors.py:326-327`,
    /// e.g. after a restart) ends the wait, so a dead link never stays on screen (review P3-6).
    private func followConnectorOperation(_ slug: String, scope: ProfileScope) {
        capabilityTasks.operationPolls[slug]?.cancel()
        let generation = capabilityTasks.generation
        capabilityTasks.operationPolls[slug] = Task { [weak self] in
            while !Task.isCancelled {
                guard let self, self.stillScoped(scope, generation),
                      let current = self.capabilities.operations[slug] else { return }
                let secondsLeft = max(0, current.deadlineAt - Date().timeIntervalSince1970)
                let deadline = ContinuousClock().now.advanced(by: .seconds(secondsLeft))
                let ready = await self.waitForCapabilityPoll(scope: scope, generation: generation, deadline: deadline,
                                                             interval: self.capabilityTasks.operationPoll)
                guard !Task.isCancelled, self.stillScoped(scope, generation) else { return }
                if !ready || current.deadlineAt <= Date().timeIntervalSince1970 {
                    await self.endConnectorWait(slug, scope: scope, notice: "The sign-in for \(slug) expired. Connect again to get a new link.")
                    return
                }
                let operation: ConnectorOperation
                do {
                    operation = try await self.client.connectorOperation(gatewayId: scope.gatewayId, profile: scope.profile, opId: current.opId)
                } catch HermesError.Refused(let reason, _) where reason == "unknown_operation" {
                    guard !Task.isCancelled, self.stillScoped(scope, generation) else { return }
                    await self.endConnectorWait(slug, scope: scope, notice: "The gateway no longer has the sign-in for \(slug). Connect again.")
                    return
                } catch {
                    continue
                }
                guard !Task.isCancelled, self.stillScoped(scope, generation),
                      self.capabilities.operations[slug]?.opId == current.opId else { return }
                self.capabilities.operations[slug] = operation
                if operation.settled {
                    let connected = operation.targets.contains { $0.state == "connected" }
                    await self.endConnectorWait(slug, scope: scope, notice: connected ? "Connected \(slug)." : "The sign-in for \(slug) ended.")
                    return
                }
            }
        }
    }

    private func endConnectorWait(_ slug: String, scope: ProfileScope, notice: String) async {
        capabilityTasks.operationPolls[slug] = nil
        capabilities.operations[slug] = nil
        capabilities.notice = notice
        if isAppActive { await loadConnectors(scope) }
        else { capabilityTasks.pendingPollRefresh.insert(.connectors) }
    }

    func requestDisconnect(_ account: ConnectorAccount) {
        requestCapabilityConfirmation(.disconnectAccount(connectionId: account.connectionId, connector: account.connector, label: account.label))
    }

    func loadConnectorTools(_ slug: String) async {
        guard let scope = capabilities.scope,
              capabilities.connectorTools[slug]?.value == nil, capabilities.connectorTools[slug]?.isLoading != true else { return }
        capabilities.connectorTools[slug] = .loading
        await capabilityRead(.connectorTools(slug), scope, { try await client.connectorTools(gatewayId: scope.gatewayId, profile: scope.profile, connector: slug) }) { result in
            switch result {
            case .success(let tools): capabilities.connectorTools[slug] = .loaded(tools)
            case .failure(let error): capabilities.connectorTools[slug] = .failed(error.hermesMessage)
            }
        }
    }

    // MARK: - Confirmations

    private func requestCapabilityConfirmation(_ confirmation: CapabilityConfirmation) {
        guard let context = capabilityActionContext else { return }
        capabilities.confirmationRequest = CapabilityConfirmationRequest(action: confirmation, context: context)
    }

    func clearCapabilityConfirmation() {
        capabilities.confirmationRequest = nil
    }

    func confirmCapability(_ confirmation: CapabilityConfirmation) async {
        guard let request = capabilities.confirmationRequest, request.action == confirmation else { return }
        await confirmCapability(request)
    }

    func confirmCapability(_ request: CapabilityConfirmationRequest) async {
        guard isCurrentCapabilityAction(request.context),
              capabilities.confirmationRequest == nil || capabilities.confirmationRequest == request else { return }
        clearCapabilityConfirmation()
        let scope = request.context.scope
        let generation = capabilityTasks.generation
        switch request.action {
        case .uninstallSkill(let name):
            await runHubAction(key: name, kind: .uninstall) { scope in
                try await self.client.hubUninstall(gatewayId: scope.gatewayId, profile: scope.profile, name: name)
            }
        case .removeMcpServer(let name):
            let busyKey = "mcp:\(name)"
            guard !capabilities.busy.contains(busyKey) else { return }
            capabilities.busy.insert(busyKey)
            defer { endCapabilityWrite(busyKey, scope: scope, generation: generation) }
            invalidateMcpServer(name)
            do {
                let wasThere = try await client.mcpRemoveServer(gatewayId: scope.gatewayId, profile: scope.profile, name: name)
                guard stillScoped(scope, generation) else { return }
                capabilities.notice = wasThere ? "Removed “\(name)”." : "“\(name)” was already removed."
            } catch {
                guard stillScoped(scope, generation) else { return }
                capabilities.error = "Could not remove \(name): \(Self.redactedMcpText(error.hermesMessage))"
            }
            invalidateMcpServer(name)
            await loadMcpServers(scope)
        case .removeBackendPlugin(let name):
            let busyKey = "plugin:\(name)"
            guard !capabilities.busy.contains(busyKey) else { return }
            capabilities.busy.insert(busyKey)
            defer { endCapabilityWrite(busyKey, scope: scope, generation: generation) }
            invalidateCapabilityReads(.plugins)
            do {
                try await client.removeBackendPlugin(gatewayId: scope.gatewayId, profile: scope.profile, name: name)
                guard stillScoped(scope, generation) else { return }
                capabilities.notice = "Removed “\(name)”."
            } catch {
                guard stillScoped(scope, generation) else { return }
                capabilities.error = "Could not remove \(name): \(Self.redactedMcpText(error.hermesMessage))"
            }
            await loadBackendPlugins(scope)
        case let .disconnectAccount(connectionId, connector, _):
            let busyKey = "connector:\(connector)"
            guard !capabilities.busy.contains(busyKey) else { return }
            capabilities.busy.insert(busyKey)
            defer { endCapabilityWrite(busyKey, scope: scope, generation: generation) }
            invalidateCapabilityReads(.connectors, .accounts)
            do {
                let wasThere = try await client.disconnectConnectorAccount(gatewayId: scope.gatewayId, profile: scope.profile, connectionId: connectionId)
                guard stillScoped(scope, generation) else { return }
                capabilities.notice = wasThere ? "Disconnected \(connector)." : "\(connector) was already disconnected."
            } catch {
                guard stillScoped(scope, generation) else { return }
                capabilities.error = "Could not disconnect \(connector): \(error.hermesMessage)"
            }
            await loadConnectors(scope)
        }
    }
}
