import Foundation
import HermesCore
import Observation
import XCTest
#if canImport(UIKit)
import UIKit
#endif
@testable import Angelos

/// Drives `HermesAppModel` with the callbacks the Rust core emits, against a real
/// `MultiGatewayManager` in a temporary directory (no gateway connection needed).
@MainActor
final class HermesAppModelTests: XCTestCase {
    private var configDir: URL!
    private var model: HermesAppModel!

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        model = HermesAppModel(manager: try MultiGatewayManager(configDir: configDir.path))
    }

    override func tearDown() async throws {
        model.shutdown()
        try? FileManager.default.removeItem(at: configDir)
    }

    private func gateway(_ id: String, endpoint: String = "ws://127.0.0.1:1/api/ws") -> GatewayConfig {
        GatewayConfig(
            id: id, name: id.uppercased(), endpoint: endpoint, authToken: nil, operatorName: "ops", isActive: false,
            mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil,
            credentialKind: "session_token"
        )
    }

    private func sshGateway(_ id: String, host: String?) -> GatewayConfig {
        var config = gateway(id, endpoint: "")
        config.connectionMode = .ssh
        config.sshHost = host
        return config
    }

    private func prompt(_ id: String, choices: [String] = ["once", "deny"]) -> ApprovalPrompt {
        ApprovalPrompt(promptId: id, executionGeneration: 2, command: "rm -rf build", description: "Clean", choices: choices, replayed: false)
    }

    func testGatewayRegistryRoundTripsThroughCore() async throws {
        try model.addGateway(gateway("a"))
        try model.addGateway(gateway("b"))
        XCTAssertEqual(model.activeGateway?.id, "a", "first gateway is focused")

        model.selectGateway(id: "b")
        XCTAssertEqual(model.activeGateway?.id, "b")

        XCTAssertThrowsError(try model.addGateway(gateway("b"))) { error in
            XCTAssertTrue(error.hermesMessage.contains("already exists"), error.hermesMessage)
        }
        XCTAssertThrowsError(try model.addGateway(gateway("c", endpoint: "ftp://nope"))) { error in
            XCTAssertTrue(error.hermesMessage.hasPrefix("Invalid configuration"), error.hermesMessage)
        }

        try model.removeGateway(id: "b")
        XCTAssertEqual(model.activeGateway?.id, "a", "removing the focused gateway focuses the next")

        let reopened = try MultiGatewayManager(configDir: configDir.path)
        XCTAssertEqual(reopened.listGateways().map(\.id), ["a"])
    }

    /// The Chats list shows the focused gateway; All Gateways shows every one, until the owner
    /// picks one again.
    func testChatsListShowsTheFocusedGatewayOrAll() async throws {
        try model.addGateway(gateway("a"))
        XCTAssertEqual(model.listedGateways.map(\.id), ["a"])
        try model.addGateway(gateway("b"))
        XCTAssertEqual(model.listedGateways.map(\.id), ["a"])

        model.selectGateway(id: "b")
        XCTAssertEqual(model.listedGateways.map(\.id), ["b"])

        model.setSidebarShowsAllGateways(true)
        XCTAssertEqual(model.listedGateways.map(\.id), ["a", "b"])

        model.selectGateway(id: "b")
        XCTAssertFalse(model.sidebarShowsAllGateways, "picking the focused gateway leaves All Gateways")
        XCTAssertEqual(model.listedGateways.map(\.id), ["b"])
    }

    func testEventsOfSeveralGatewaysAndSessionsStayApart() async {
        let a = SessionRef(gatewayId: "g1", sessionId: "s")
        let b = SessionRef(gatewayId: "g2", sessionId: "s")
        model.openSession(gatewayId: "g1", sessionId: "s", profile: "default", title: nil)
        model.openSession(gatewayId: "g2", sessionId: "s", profile: "default", title: nil)
        model.apply(.session(a, .messageStart(turnId: nil)))
        model.apply(.session(b, .messageStart(turnId: nil)))
        model.apply(.session(a, .messageDelta(text: "one")))
        model.apply(.session(b, .messageDelta(text: "two")))
        XCTAssertEqual(model.sessions[a]?.streamingText, "one")
        XCTAssertEqual(model.sessions[b]?.streamingText, "two")
        XCTAssertEqual(Set(model.runningRefs), [a, b], "both stream at once")

        model.apply(.session(a, .messageComplete(text: "one", status: "complete", reasoning: nil, error: nil)))
        XCTAssertEqual(model.runningRefs, [b])
        XCTAssertEqual(model.sessions[a]?.unread, true, "finished off screen")
    }

    /// The window title, toolbar, tabs and sidebar rows read `sessionMarks`: a streamed chunk
    /// changes only the session's own box (its streaming text), not the marks, so those views
    /// don't redraw for it.
    func testStreamedChunksLeaveTheSessionMarksAlone() async {
        let ref = SessionRef(gatewayId: "g1", sessionId: "s")
        model.openSession(gatewayId: "g1", sessionId: "s", profile: "default", title: "Plan")
        model.apply(.session(ref, .messageStart(turnId: nil)))
        XCTAssertEqual(model.sessionMarks[ref]?.isRunning, true)
        XCTAssertEqual(model.title(for: ref, fallback: nil), "Plan")

        final class Flag: @unchecked Sendable { var raised = false }
        let marksChanged = Flag(), streamChanged = Flag()
        withObservationTracking { _ = model.sessionMarks } onChange: { marksChanged.raised = true }
        withObservationTracking { _ = model.sessionBox(for: ref)?.streamingText } onChange: { streamChanged.raised = true }
        model.apply(.session(ref, .messageDelta(text: "one ")))
        model.apply(.session(ref, .messageDelta(text: "two")))
        XCTAssertTrue(streamChanged.raised, "the chunk reaches the session's box")
        XCTAssertFalse(marksChanged.raised, "a chunk changes no title or status")

        model.apply(.session(ref, .messageComplete(text: "one two", status: "complete", reasoning: nil, error: nil)))
        XCTAssertTrue(marksChanged.raised, "the turn's end does")
        XCTAssertEqual(model.sessionMarks[ref]?.isRunning, false)
    }

    func testOpeningASessionTabsItAndFocusesExistingTabs() async throws {
        try model.addGateway(gateway("g1"))
        model.openSession(gatewayId: "g1", sessionId: "s1", profile: "work", title: "Fix CI")
        model.openSession(gatewayId: "g1", sessionId: "s2", profile: "default", title: nil)
        XCTAssertEqual(model.tabs.count, 2)
        model.openSession(gatewayId: "g1", sessionId: "s1", profile: "work", title: "Fix CI")
        XCTAssertEqual(model.tabs.count, 2, "an open session is focused, not opened twice")
        XCTAssertEqual(model.selectedTab?.sessionId, "s1")
        XCTAssertEqual(model.selectedTab?.profile, "work")

        model.newSession()
        XCTAssertNil(model.selectedTab?.sessionId, "a draft until its first prompt")
        model.setDraftProfile("work", tabId: model.selectedTabId!)
        XCTAssertEqual(model.selectedTab?.profile, "work")
        XCTAssertEqual(model.selectedProfile(for: "g1"), "work", "and the default for the next draft")
        model.closeTab(model.selectedTabId!)
        XCTAssertEqual(model.tabs.count, 2)
        model.selectTab(offset: 1)
        XCTAssertNotNil(model.selectedTab)
    }

    func testModelConfirmationFromTheGatewayAsksTheUser() async {
        let ref = SessionRef(gatewayId: "g1", sessionId: "s1")
        model.apply(.session(ref, .modelConfirmationRequired(model: "big", provider: "acme", message: "Costly")))
        XCTAssertEqual(model.modelConfirmation?.model, "big")
        XCTAssertEqual(model.modelConfirmation?.message, "Costly")
    }

    func testConnectionStatesMapPerGateway() async {
        model.apply(.connection(gatewayId: "g1", status: .connecting))
        model.apply(.connection(gatewayId: "g2", status: .reconnecting(attempt: 2, delayMs: 300, message: "dropped")))
        XCTAssertEqual(model.state(for: "g1"), .connecting)
        XCTAssertEqual(model.state(for: "g2"), .reconnecting(attempt: 2, message: "dropped"))
        model.apply(.connection(gatewayId: "g2", status: .failed(message: "refused")))
        XCTAssertEqual(model.state(for: "g2"), .failed(message: "refused"))
        XCTAssertEqual(model.state(for: "unknown"), .disconnected)
    }

    func testOfflineSubmitReportsNotConnected() async throws {
        try model.addGateway(gateway("g1"))
        model.newSession(gatewayId: "g1")
        await model.submit("hello", in: model.selectedTabId!)
        XCTAssertEqual(model.lastError, HermesError.NotConnected.message)
    }

    func testPaletteOffersSessionsGatewaysAndActions() async throws {
        try model.addGateway(gateway("g1"))
        try model.addGateway(gateway("g2"))
        let items = model.paletteItems()
        XCTAssertTrue(items.contains { $0.action == .newSession(gatewayId: nil) })
        XCTAssertTrue(items.contains { $0.action == .switchGateway })
        XCTAssertTrue(items.contains { $0.action == .focusGateway("g2") }, "the unfocused gateway can be focused")
        XCTAssertFalse(items.contains { $0.action == .focusGateway("g1") })
        XCTAssertEqual(PaletteItem.filter(items, query: "focus g2").map(\.id), ["focus-g2"])
        model.perform(.switchGateway)
        XCTAssertTrue(model.isGatewaySwitcherPresented)
    }

    func testProbeOfUnreachableGatewayFails() async {
        do {
            _ = try await model.testGateway(gateway("probe"))
            XCTFail("probe should fail")
        } catch {
            XCTAssertTrue(error.hermesMessage.hasPrefix("Connection failed") || error.hermesMessage.contains("did not answer"), error.hermesMessage)
        }
    }

    func testSSHGatewayIsValidatedAndPersistedWithDefaults() async throws {
        XCTAssertThrowsError(try model.addGateway(sshGateway("nohost", host: nil))) { error in
            XCTAssertTrue(error.hermesMessage.hasPrefix("Invalid configuration"), error.hermesMessage)
        }
        XCTAssertThrowsError(try model.addGateway(sshGateway("inject", host: "-oProxyCommand=touch /tmp/x")))

        let manager = try MultiGatewayManager(configDir: configDir.appendingPathComponent("ssh").path)
        var box = sshGateway("box", host: "gpu-box")
        box.sshPort = 2222
        box.sshRemotePort = 9000
        try manager.addGateway(config: box)
        let stored = try XCTUnwrap(manager.getActiveGateway())
        XCTAssertTrue(stored.isSSH)
        XCTAssertEqual(stored.endpoint, "ws://127.0.0.1:9000/api/ws", "the core fills in the SSH endpoint")
        XCTAssertEqual(stored.addressSummary, "ssh gpu-box:2222")
        XCTAssertEqual(sshTunnelEndpoint(config: stored, localPort: 5000), "ws://127.0.0.1:5000/api/ws")
    }

    func testProbeOfSSHGatewayAsksToSaveIt() async {
        do {
            _ = try await model.testGateway(sshGateway("probe", host: "gpu-box"))
            XCTFail("an SSH gateway is tested by saving it")
        } catch {
            XCTAssertTrue(error.hermesMessage.hasPrefix("Save an SSH gateway to test it"), error.hermesMessage)
        }
    }

    func testApprovalCardsComeFromPromptEventsAndSettle() async {
        let ref = SessionRef(gatewayId: "g1", sessionId: "s1")
        model.openSession(gatewayId: "g1", sessionId: "s1", profile: "default", title: nil)
        model.apply(.session(ref, .approvalRequested(prompt: prompt("p1"))))
        model.apply(.session(ref, .approvalRequested(prompt: prompt("p1"))))
        XCTAssertEqual(model.sessions[ref]?.pendingRequestCount, 1, "a re-delivered prompt is one card")
        model.apply(.session(ref, .promptSettled(promptId: "p1")))
        XCTAssertEqual(model.sessions[ref]?.pendingRequestCount, 0)
    }

    func testClosingASessionsLastTabForgetsItAndIgnoresLateEvents() async throws {
        try model.addGateway(gateway("g1"))
        let ref = SessionRef(gatewayId: "g1", sessionId: "s1")
        model.openSession(gatewayId: "g1", sessionId: "s1", profile: "default", title: nil)
        model.apply(.session(ref, .messageDelta(text: "hi")))
        XCTAssertEqual(model.sessions[ref]?.streamingText, "hi")
        model.closeTab(model.selectedTabId!)
        XCTAssertNil(model.sessions[ref])
        model.apply(.session(ref, .messageDelta(text: "late")))
        XCTAssertNil(model.sessions[ref], "a closed session's frames do not recreate it")
        XCTAssertNil(model.sessions[SessionRef(gatewayId: "g1", sessionId: "never-opened")])
    }

    func testCredentialKindDefaultsToSessionToken() async throws {
        var config = gateway("g1")
        XCTAssertEqual(config.credential, .sessionToken)
        config.credential = .ticket
        XCTAssertEqual(config.credentialKind, "ticket")
        config.credentialKind = "something-else"
        XCTAssertEqual(config.credential, .sessionToken)
    }

    func testPDFPagesAreEmptyWithoutPDFKit() async {
        // Data that is no PDF (and, on Linux, any PDF) renders nothing, so the attach fails with a
        // clear message.
        XCTAssertEqual(PDFPages.render(Data("not a pdf".utf8)), [])
    }

    func testGatewayFormIdentityPrefillValidationAndUserEditProtection() async throws {
        // D7/D8/D9: fresh form starts blank server name + prefilled operator (from focused or most recent).
        XCTAssertEqual(model.defaultOperatorNameForNewGateway(), "")
        try model.addGateway(gateway("g1"))
        XCTAssertEqual(model.defaultOperatorNameForNewGateway(), "ops")

        var form = GatewayFormIdentityState(existing: nil, defaultOperatorName: model.defaultOperatorNameForNewGateway())
        XCTAssertEqual(form.serverName, "")
        XCTAssertEqual(form.operatorName, "ops")
        XCTAssertFalse(form.isValid)
        XCTAssertEqual(form.validationHint, "Enter a server name.")

        // P2P invite hint prefills while untouched; missing hint leaves blank (no fingerprint default).
        form.applyPrefill("Home Mac")
        XCTAssertEqual(form.serverName, "Home Mac")
        XCTAssertTrue(form.isValid)
        form.applyPrefill(nil)
        XCTAssertEqual(form.serverName, "")
        XCTAssertFalse(form.isValid)

        // Direct and SSH host prefills work while untouched.
        form.applyPrefill(GatewayAddress.suggestedHost("https://lab.example.com:8443/api/ws"))
        XCTAssertEqual(form.serverName, "lab.example.com")
        form.applyPrefill("prod-box")
        XCTAssertEqual(form.serverName, "prod-box")

        // User typing or clearing server name prevents any later invite hint from overwriting it.
        form.userEditedServerName("Custom Name")
        form.applyPrefill("Server Hint")
        XCTAssertEqual(form.serverName, "Custom Name")
        form.userEditedServerName("")
        form.applyPrefill("Another Hint")
        XCTAssertEqual(form.serverName, "", "deliberate clear must not be overwritten by invite")
        XCTAssertFalse(form.isValid)

        // Whitespace-only operator fails validation.
        form.userEditedServerName("My Server")
        form.operatorName = "   "
        XCTAssertFalse(form.isValid)
        XCTAssertEqual(form.validationHint, "Enter an operator name.")

        // Mode switch on a fresh form re-syncs untouched server name to the active mode's source.
        var modeForm = GatewayFormIdentityState(existing: nil, defaultOperatorName: "ops")
        modeForm.syncForModeSwitch(mode: .remote, directAddress: "https://lab.example.com", sshHost: "ssh-box", p2pNameHint: "Lab P2P")
        XCTAssertEqual(modeForm.serverName, "lab.example.com")
        modeForm.syncForModeSwitch(mode: .ssh, directAddress: "https://lab.example.com", sshHost: "ssh-box", p2pNameHint: "Lab P2P")
        XCTAssertEqual(modeForm.serverName, "ssh-box")
        modeForm.syncForModeSwitch(mode: .p2p, directAddress: "https://lab.example.com", sshHost: "ssh-box", p2pNameHint: "Lab P2P")
        XCTAssertEqual(modeForm.serverName, "Lab P2P")
        modeForm.userEditedServerName("Pinned Custom")
        modeForm.syncForModeSwitch(mode: .remote, directAddress: "https://other.example.com", sshHost: "ssh-box", p2pNameHint: "Other")
        XCTAssertEqual(modeForm.serverName, "Pinned Custom")
    }

    func testPauseSkipsDialPreservesCacheAndIgnoresPausedInBackgroundWork() async throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let manager = try MultiGatewayManager(configDir: dir.path)
        let fake = FakeGatewayClient()
        fake.pauseManager = manager
        let suite = "pause-test-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suite)!
        let m = HermesAppModel(manager: manager, client: fake, defaults: defaults)
        defer {
            m.shutdown()
            defaults.removePersistentDomain(forName: suite)
            try? FileManager.default.removeItem(at: dir)
        }

        try m.addGateway(gateway("g1"))
        try m.addGateway(gateway("g2"))
        // Wait for initial connects triggered by addGateway.
        for _ in 0..<50 where !fake.calls("connect ").contains("connect g1") || !fake.calls("connect ").contains("connect g2") {
            try? await Task.sleep(for: .milliseconds(10))
        }
        m.apply(.connection(gatewayId: "g1", status: .connected))
        m.apply(.connection(gatewayId: "g2", status: .connected))

        // Populate a cached session + running turn on g1.
        let ref = SessionRef(gatewayId: "g1", sessionId: "s1")
        let snap = FakeGatewayClient.snapshot(
            "s1",
            profile: "default",
            messages: [TranscriptMessage(role: "assistant", text: "cached hello", reasoning: nil, toolName: nil, toolCallId: nil, toolArgs: nil, timestamp: nil, rowId: 1, displayKind: nil)]
        )
        m.localCache.saveSession(snap, for: ref)
        m.openSession(gatewayId: "g1", sessionId: "s1", profile: "default", title: "Cached Chat")
        m.apply(.session(ref, .messageStart(turnId: "t1")))
        XCTAssertTrue(m.hasBackgroundWork)

        // Pause g1: moves focus to g2 (D5), preserves cache, clears background work.
        let paused = try m.setGatewayPaused(id: "g1", paused: true)
        XCTAssertTrue(paused.paused)
        XCTAssertEqual(m.activeGateway?.id, "g2")
        XCTAssertFalse(m.hasBackgroundWork, "paused gateway must not hold background work")
        XCTAssertEqual(m.connectionBanner(for: "g1").level, .paused)

        // sameConnection ignores paused so toggling pause doesn't wipe cache.
        var g1Unpaused = try XCTUnwrap(m.gateway("g1"))
        g1Unpaused.paused = false
        XCTAssertTrue(HermesAppModel.sameConnection(try XCTUnwrap(m.gateway("g1")), g1Unpaused))

        let connectsBefore = fake.calls("connect g1").count
        let resumesBefore = fake.calls("resumeSession").count

        // Selecting paused g1 focuses it without dialing.
        m.selectGateway(id: "g1")
        XCTAssertEqual(m.activeGateway?.id, "g1")
        // Idle connects, foreground, network change, and opening a notification must not dial g1.
        m.connectIdleGateways()
        _ = await m.enqueueAppForeground().value
        _ = await m.enqueueNetworkChange(status: .satisfied).value
        m.openSessionFromNotification(ref)
        try? await Task.sleep(for: .milliseconds(30))
        XCTAssertEqual(fake.calls("connect g1").count, connectsBefore, "paused gateway must never dial")
        XCTAssertEqual(fake.calls("resumeSession").count, resumesBefore, "notification tap on paused gateway reads cache without resuming")
        let cachedTexts = m.sessions[ref]?.entries.compactMap { entry -> String? in
            if case .message(let msg) = entry { return msg.text }
            return nil
        } ?? []
        XCTAssertEqual(cachedTexts, ["cached hello"])

        // Resume g1 -> starts one normal connect.
        let resumed = try m.setGatewayPaused(id: "g1", paused: false)
        XCTAssertFalse(resumed.paused)
        for _ in 0..<50 where fake.calls("connect g1").count == connectsBefore {
            try? await Task.sleep(for: .milliseconds(10))
        }
        XCTAssertEqual(fake.calls("connect g1").count, connectsBefore + 1)
    }

    func testDoubleResumeConnectsOnceLateInboundEventsBlockedAndPausedEditorSavePreservesD5() async throws {
        final class SpyDeliverer: NotificationDelivering {
            var delivered: [UserNotificationPayload] = []
            var withdrawn: [String] = []
            var dockCounts: [Int] = []
            func setActivationHandler(_ handler: @escaping @MainActor (NotificationTarget) -> Void) {}
            func requestAuthorizationIfNeeded() {}
            func authorizationStatus() async -> NotificationAuthorizationStatus { .authorized }
            func deliver(_ payload: UserNotificationPayload) { delivered.append(payload) }
            func withdraw(identifiers: [String]) { withdrawn.append(contentsOf: identifiers) }
            func updateDock(pendingCount: Int, requestAttention: Bool) { dockCounts.append(pendingCount) }
        }

        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let manager = try MultiGatewayManager(configDir: dir.path)
        let fake = FakeGatewayClient()
        fake.pauseManager = manager
        let deliverer = SpyDeliverer()
        let suite = "pause-gu1-test-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suite)!
        let m = HermesAppModel(manager: manager, client: fake, defaults: defaults, notifications: deliverer)
        defer {
            m.shutdown()
            defaults.removePersistentDomain(forName: suite)
            try? FileManager.default.removeItem(at: dir)
        }

        try m.addGateway(gateway("g1"))
        try m.addGateway(gateway("g2"))
        for _ in 0..<50 where !fake.calls("connect ").contains("connect g1") || !fake.calls("connect ").contains("connect g2") {
            try? await Task.sleep(for: .milliseconds(10))
        }
        m.apply(.connection(gatewayId: "g1", status: .connected))
        m.apply(.connection(gatewayId: "g2", status: .connected))

        // Open a session on g1 with a pending prompt, then pause g1.
        let ref = SessionRef(gatewayId: "g1", sessionId: "s1")
        m.openSession(gatewayId: "g1", sessionId: "s1", profile: "default", title: "Live Chat")
        m.botTasks.appActive = false
        m.apply(.session(ref, .approvalRequested(prompt: ApprovalPrompt(
            promptId: "a1", executionGeneration: 1, command: "ls", description: "List",
            choices: ["once", "deny"], replayed: false
        ))))
        XCTAssertEqual(m.totalPendingNotificationCount, 1)

        // Pause g1: D5 hands active focus to g2, withdraws notifications and clears badge.
        _ = try m.setGatewayPaused(id: "g1", paused: true)
        XCTAssertEqual(m.activeGateway?.id, "g2")
        XCTAssertEqual(m.totalPendingNotificationCount, 0)
        XCTAssertEqual(deliverer.dockCounts.last, 0)

        // Late inbound connection / session / gateway events for paused g1 must be ignored.
        let deliveredBefore = deliverer.delivered.count
        m.apply(.connection(gatewayId: "g1", status: .connected))
        m.apply(.session(ref, .approvalRequested(prompt: ApprovalPrompt(
            promptId: "a2", executionGeneration: 2, command: "rm", description: "Late",
            choices: ["once", "deny"], replayed: false
        ))))
        m.apply(.gateway(gatewayId: "g1", type: "sessions.changed", payloadJson: "{}"))
        try? await Task.sleep(for: .milliseconds(30))
        XCTAssertEqual(m.state(for: "g1"), .disconnected, "late Connected must not overwrite paused Disconnected")
        XCTAssertEqual(deliverer.delivered.count, deliveredBefore, "late prompt must not notify while paused")
        XCTAssertNil(m.promptBanner)

        // Saving a stale editor draft (isActive=true) for paused g1 must preserve D5 focus on g2.
        var staleDraft = try XCTUnwrap(m.gateway("g1"))
        staleDraft.name = "Renamed G1"
        staleDraft.isActive = true
        try m.updateGateway(staleDraft)
        XCTAssertEqual(m.activeGateway?.id, "g2")
        XCTAssertTrue(m.isGatewayPaused("g1"))

        // Double-tapped Resume must start exactly ONE connect, not two.
        let connectsBefore = fake.calls("connect g1").count
        _ = try m.setGatewayPaused(id: "g1", paused: false)
        _ = try m.setGatewayPaused(id: "g1", paused: false)
        for _ in 0..<50 where fake.calls("connect g1").count == connectsBefore {
            try? await Task.sleep(for: .milliseconds(10))
        }
        try? await Task.sleep(for: .milliseconds(40))
        XCTAssertEqual(fake.calls("connect g1").count, connectsBefore + 1, "double Resume must connect only once")
    }

    #if canImport(UIKit)
    func testAPDFBecomesOnePNGPerPageUpToTheLimit() throws {
        let letter = CGRect(x: 0, y: 0, width: 612, height: 792)
        let pdf = UIGraphicsPDFRenderer(bounds: letter).pdfData { context in
            for page in 1...3 {
                context.beginPage()
                ("Page \(page)" as NSString).draw(at: CGPoint(x: 72, y: 72), withAttributes: [.font: UIFont.systemFont(ofSize: 24)])
            }
        }
        XCTAssertEqual(PDFPages.pageCount(pdf), 3)
        let pages = PDFPages.render(pdf, maxPages: 2)
        XCTAssertEqual(pages.count, 2, "pages past the limit are left out")
        let first = try XCTUnwrap(UIImage(data: pages[0]))
        XCTAssertEqual(pages[0].prefix(4), Data([0x89, 0x50, 0x4E, 0x47]), "PNG")
        XCTAssertEqual(first.size.width * first.scale, 612 * PDFPages.scale, accuracy: 2)
    }
    #endif
}
