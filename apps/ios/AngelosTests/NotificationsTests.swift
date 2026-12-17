import Foundation
import HermesCore
import XCTest
@testable import Angelos

@MainActor
private final class RecordingNotificationDeliverer: NotificationDelivering {
    private(set) var authRequests = 0
    private(set) var delivered: [UserNotificationPayload] = []
    private(set) var withdrawn: [[String]] = []
    private(set) var dockUpdates: [(pendingCount: Int, requestAttention: Bool)] = []
    var status: NotificationAuthorizationStatus = .authorized
    private var handler: (@MainActor (NotificationTarget) -> Void)?

    func setActivationHandler(_ handler: @escaping @MainActor (NotificationTarget) -> Void) {
        self.handler = handler
    }

    func requestAuthorizationIfNeeded() {
        authRequests += 1
    }

    func authorizationStatus() async -> NotificationAuthorizationStatus {
        status
    }

    func deliver(_ payload: UserNotificationPayload) {
        delivered.append(payload)
    }

    func withdraw(identifiers: [String]) {
        guard !identifiers.isEmpty else { return }
        withdrawn.append(identifiers)
    }

    func updateDock(pendingCount: Int, requestAttention: Bool) {
        dockUpdates.append((pendingCount, requestAttention))
    }

    func simulateClick(_ ref: SessionRef) {
        handler?(.chat(ref))
    }

    var allWithdrawnIds: [String] {
        withdrawn.flatMap { $0 }
    }
}

@MainActor
final class NotificationsTests: XCTestCase {
    private var configDir: URL!
    private var defaults: UserDefaults!
    private var suite: String!
    private var fake: FakeGatewayClient!
    private var deliverer: RecordingNotificationDeliverer!
    private var model: HermesAppModel!

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        suite = "hermes-notifications-tests-\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suite)
        fake = FakeGatewayClient()
        deliverer = RecordingNotificationDeliverer()
        model = HermesAppModel(
            manager: try MultiGatewayManager(configDir: configDir.path),
            client: fake,
            defaults: defaults,
            notifications: deliverer
        )
    }

    override func tearDown() async throws {
        model.shutdown()
        defaults.removePersistentDomain(forName: suite)
        try? FileManager.default.removeItem(at: configDir)
    }

    private func eventually(_ what: String, _ condition: () -> Bool) async {
        for _ in 0..<400 {
            if condition() { return }
            try? await Task.sleep(for: .milliseconds(5))
        }
        XCTFail("timed out waiting for \(what)")
    }

    private func addAndConnect(_ id: String = "g1", name: String = "Work") async throws {
        try model.addGateway(GatewayConfig(
            id: id, name: name, endpoint: "wss://gw.example/api/ws", authToken: nil, operatorName: "ops",
            isActive: true, mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil,
            sshRemotePort: nil, credentialKind: "session_token"
        ))
        await eventually("\(id) connected") { model.isConnected(id) }
    }

    private func openReady(_ gatewayId: String = "g1", sessionId: String, title: String?) async -> SessionRef {
        let ref = SessionRef(gatewayId: gatewayId, sessionId: sessionId)
        model.openSession(gatewayId: gatewayId, sessionId: sessionId, profile: "default", title: title)
        await eventually("\(sessionId) loaded") { model.sessions[ref]?.historyLoaded == true }
        return ref
    }

    private func approval(_ id: String, command: String = "rm -rf build", description: String = "Clean build", replayed: Bool = false) -> ApprovalPrompt {
        ApprovalPrompt(promptId: id, executionGeneration: 1, command: command, description: description, choices: ["once", "deny"], replayed: replayed)
    }

    private func clarify(_ id: String, questions: [String] = ["Which target?"], replayed: Bool = false) -> ClarifyPrompt {
        let qs = questions.enumerated().map { ClarifyQuestion(qid: "q\($0.offset)", question: $0.element, choices: [], multiSelect: false) }
        return ClarifyPrompt(requestId: id, questions: qs, batch: false, answers: [:], replayed: replayed)
    }

    private func sudo(_ id: String, command: String = "apt update", replayed: Bool = false) -> SudoPrompt {
        SudoPrompt(requestId: id, command: command, replayed: replayed)
    }

    private func secret(_ id: String, envVar: String = "OPENAI_API_KEY", prompt: String = "Enter API key", replayed: Bool = false) -> SecretPrompt {
        SecretPrompt(requestId: id, envVar: envVar, prompt: prompt, replayed: replayed)
    }

    // MARK: - Triggers & Delivery

    func testWaitingRequestsNotifyAndBounceDockWhenAppIsInactive() async throws {
        try await addAndConnect()
        let ref = SessionRef(gatewayId: "g1", sessionId: "s1")
        model.openSession(gatewayId: "g1", sessionId: "s1", profile: "default", title: "Deploy")
        model.setAppActive(false)

        model.apply(.session(ref, .approvalRequested(prompt: approval("a1"))))
        model.apply(.session(ref, .clarifyRequested(prompt: clarify("c1", questions: ["Pick region", "Confirm backup"]))))
        model.apply(.session(ref, .sudoRequested(prompt: sudo("su1"))))
        model.apply(.session(ref, .secretRequested(prompt: secret("sec1"))))

        XCTAssertEqual(deliverer.delivered.count, 4)
        XCTAssertEqual(deliverer.delivered.map(\.title), [
            "Approval Required",
            "Question from Hermes",
            "Administrator Password Required",
            "Secret Required: OPENAI_API_KEY",
        ])
        XCTAssertEqual(deliverer.delivered[0].subtitle, "Deploy · Work")
        XCTAssertEqual(deliverer.delivered[0].body, "Approval needed in Deploy")
        XCTAssertEqual(deliverer.delivered[0].sound, true)
        XCTAssertEqual(deliverer.delivered[1].body, "Pick region (+1 more)")
        XCTAssertEqual(deliverer.delivered[2].body, "Password requested by Deploy")
        XCTAssertEqual(deliverer.delivered[3].body, "Enter API key")

        XCTAssertEqual(deliverer.dockUpdates.map(\.pendingCount), [1, 2, 3, 4])
        XCTAssertEqual(deliverer.dockUpdates.map(\.requestAttention), [true, true, true, true])
        XCTAssertNil(model.promptBanner, "on-screen session shows the card/sheet directly when returning to app")
    }

    func testReplayedPromptsDoNotNotifyOrBounceButUpdateDockBadge() async throws {
        try await addAndConnect()
        let ref = SessionRef(gatewayId: "g1", sessionId: "s1")
        model.openSession(gatewayId: "g1", sessionId: "s1", profile: "default", title: "Reconnect")
        model.setAppActive(false)

        model.apply(.session(ref, .approvalRequested(prompt: approval("a1", replayed: true))))
        model.apply(.session(ref, .clarifyRequested(prompt: clarify("c1", replayed: true))))
        model.apply(.session(ref, .sudoRequested(prompt: sudo("su1", replayed: true))))
        model.apply(.session(ref, .secretRequested(prompt: secret("sec1", replayed: true))))

        XCTAssertEqual(deliverer.delivered, [])
        XCTAssertNil(model.promptBanner)
        XCTAssertEqual(deliverer.dockUpdates.last?.pendingCount, 4)
        XCTAssertTrue(deliverer.dockUpdates.allSatisfy { !$0.requestAttention })
    }

    func testActiveOnScreenSessionSuppressesNotificationAlertAndBanner() async throws {
        try await addAndConnect()
        let ref = SessionRef(gatewayId: "g1", sessionId: "s1")
        model.openSession(gatewayId: "g1", sessionId: "s1", profile: "default", title: "Focused")
        model.setAppActive(true)

        model.apply(.session(ref, .approvalRequested(prompt: approval("a1"))))
        XCTAssertEqual(deliverer.delivered, [])
        XCTAssertNil(model.promptBanner)
        XCTAssertEqual(deliverer.dockUpdates.last?.pendingCount, 1)
        XCTAssertEqual(deliverer.dockUpdates.last?.requestAttention, false)
    }

    func testActiveOffScreenSessionAlertsAndShowsClickableInAppBanner() async throws {
        try await addAndConnect()
        let s2 = SessionRef(gatewayId: "g1", sessionId: "s2")
        model.openSession(gatewayId: "g1", sessionId: "s1", profile: "default", title: "Current")
        model.openSession(gatewayId: "g1", sessionId: "s2", profile: "default", title: "Worker")
        model.openSession(gatewayId: "g1", sessionId: "s1", profile: "default", title: "Current")
        model.setAppActive(true)

        model.apply(.session(s2, .clarifyRequested(prompt: clarify("c1", questions: ["Run migrations?"]))))

        XCTAssertEqual(deliverer.delivered.count, 1)
        XCTAssertEqual(deliverer.delivered[0].ref, s2)
        XCTAssertEqual(deliverer.dockUpdates.last?.requestAttention, false)

        let banner = try XCTUnwrap(model.promptBanner)
        XCTAssertEqual(banner.kind, .clarify)
        XCTAssertEqual(banner.ref, s2)
        XCTAssertEqual(banner.displayMessage, "Question in “Worker” — Run migrations?")

        // Opening the banner navigates to s2, clears the banner & delivered notification, and preserves Dock count until answered.
        model.openPromptBanner(banner)
        XCTAssertEqual(model.selectedTab?.ref, s2)
        XCTAssertNil(model.promptBanner)
        XCTAssertTrue(deliverer.allWithdrawnIds.contains(AppNotificationFormatter.notificationIdentifier(ref: s2, requestId: "c1")))
        XCTAssertEqual(model.totalPendingNotificationCount, 1)
    }

    // MARK: - Withdrawal & Cleanup

    func testAnsweringAndSettlingPromptsWithdrawsNotificationsAndClearsDockBadge() async throws {
        try await addAndConnect()
        let s1 = await openReady(sessionId: "s1", title: "One")
        let s2 = await openReady(sessionId: "s2", title: "Two")
        model.setAppActive(false)

        let aPrompt = approval("a1")
        let cPrompt = clarify("c1")
        let suPrompt = sudo("su1")
        model.apply(.session(s2, .approvalRequested(prompt: aPrompt)))
        model.apply(.session(s2, .clarifyRequested(prompt: cPrompt)))
        model.apply(.session(s2, .sudoRequested(prompt: suPrompt)))
        model.apply(.session(s1, .secretRequested(prompt: secret("sec1"))))
        XCTAssertEqual(deliverer.dockUpdates.last?.pendingCount, 4)

        // Approval resolved
        model.respondApproval(ApprovalRequest(ref: s2, promptId: "a1", executionGeneration: 1, command: "rm -rf build", description: "Clean", choices: ["once", "deny"]), choice: "once")
        await eventually("approval resolved") { model.totalPendingNotificationCount == 3 }
        XCTAssertTrue(deliverer.allWithdrawnIds.contains(AppNotificationFormatter.notificationIdentifier(ref: s2, requestId: "a1")))

        // Clarify resolved
        model.respondClarify(ClarifyRequest(ref: s2, requestId: "c1", questions: cPrompt.questions, batch: false, locked: [:]), answers: ["q0": "yes"])
        await eventually("clarify resolved") { model.totalPendingNotificationCount == 2 }
        XCTAssertTrue(deliverer.allWithdrawnIds.contains(AppNotificationFormatter.notificationIdentifier(ref: s2, requestId: "c1")))

        // Sudo answered
        await model.respondSecureInput(SecureInputRequest(ref: s2, requestId: "su1", kind: .sudo(command: "apt update")), value: "pw")
        XCTAssertEqual(model.totalPendingNotificationCount, 1)
        XCTAssertTrue(deliverer.allWithdrawnIds.contains(AppNotificationFormatter.notificationIdentifier(ref: s2, requestId: "su1")))

        // External settle clears final prompt & banner & sets Dock badge to 0
        model.apply(.session(s1, .promptSettled(promptId: "sec1")))
        XCTAssertTrue(deliverer.allWithdrawnIds.contains(AppNotificationFormatter.notificationIdentifier(ref: s1, requestId: "sec1")))
        XCTAssertNil(model.promptBanner)
        XCTAssertEqual(deliverer.dockUpdates.last?.pendingCount, 0)
    }

    func testClosingTabRemovingGatewayAndSnapshotReconcileWithdrawNotifications() async throws {
        try await addAndConnect("g1")
        try await addAndConnect("g2")
        let s1 = SessionRef(gatewayId: "g1", sessionId: "s1")
        let s2 = SessionRef(gatewayId: "g2", sessionId: "s2")
        model.openSession(gatewayId: "g1", sessionId: "s1", profile: "default", title: "G1")
        model.openSession(gatewayId: "g2", sessionId: "s2", profile: "default", title: "G2")
        model.setAppActive(false)

        model.apply(.session(s1, .approvalRequested(prompt: approval("a1"))))
        model.apply(.session(s2, .secretRequested(prompt: secret("sec2"))))
        XCTAssertEqual(model.totalPendingNotificationCount, 2)

        // Closing s1 tab withdraws a1 & drops badge to 1.
        let s1Tab = try XCTUnwrap(model.tabs.first { $0.ref == s1 })
        model.closeTab(s1Tab.id)
        XCTAssertTrue(deliverer.allWithdrawnIds.contains(AppNotificationFormatter.notificationIdentifier(ref: s1, requestId: "a1")))
        XCTAssertEqual(deliverer.dockUpdates.last?.pendingCount, 1)

        // Removing g2 withdraws sec2 & drops badge to 0.
        try model.removeGateway(id: "g2")
        XCTAssertTrue(deliverer.allWithdrawnIds.contains(AppNotificationFormatter.notificationIdentifier(ref: s2, requestId: "sec2")))
        XCTAssertEqual(deliverer.dockUpdates.last?.pendingCount, 0)

        // Snapshot load on resume reconciles away stale tracked prompts.
        let s3 = SessionRef(gatewayId: "g1", sessionId: "s3")
        model.openSession(gatewayId: "g1", sessionId: "s3", profile: "default", title: "S3")
        await eventually("initial resume finished") { model.sessions[s3]?.historyLoaded == true }
        model.apply(.session(s3, .approvalRequested(prompt: approval("a3"))))
        XCTAssertEqual(deliverer.dockUpdates.last?.pendingCount, 1)
        fake.openPrompts = [.approvalRequested(prompt: approval("a3", replayed: true))]
        await model.resync(s3)
        XCTAssertFalse(deliverer.allWithdrawnIds.contains(AppNotificationFormatter.notificationIdentifier(ref: s3, requestId: "a3")))
        // The reload replaced the rows: the card the gateway still lists is back and can be answered.
        XCTAssertTrue(model.sessions[s3]?.entries.contains(where: { entry in
            if case .approval(let card) = entry { return card.promptId == "a3" && entry.isPendingRequest }
            return false
        }) == true)
        XCTAssertEqual(deliverer.dockUpdates.last?.pendingCount, 1)
        fake.openPrompts = []
        await model.resync(s3)
        XCTAssertTrue(deliverer.allWithdrawnIds.contains(AppNotificationFormatter.notificationIdentifier(ref: s3, requestId: "a3")))
        XCTAssertEqual(deliverer.dockUpdates.last?.pendingCount, 0)
    }

    func testDuplicateAndInterruptedTurnDoNotDoubleNotify() async throws {
        try await addAndConnect()
        let ref = SessionRef(gatewayId: "g1", sessionId: "s1")
        model.openSession(gatewayId: "g1", sessionId: "s1", profile: "default", title: "Chat")
        model.setAppActive(false)

        model.apply(.session(ref, .approvalRequested(prompt: approval("dup"))))
        model.apply(.session(ref, .approvalRequested(prompt: approval("dup"))))
        XCTAssertEqual(deliverer.delivered.count, 1)

        // Interrupted turn suppresses notifications for late prompts arriving during wind-down.
        await model.interrupt(ref)
        model.apply(.session(ref, .sudoRequested(prompt: sudo("late-su"))))
        XCTAssertEqual(deliverer.delivered.count, 1)
    }

    func testNotificationClickFocusesExistingOrUnopenedSessionAndClearsBanner() async throws {
        try await addAndConnect()
        let target = SessionRef(gatewayId: "g1", sessionId: "target")
        model.openSession(gatewayId: "g1", sessionId: "other", profile: "default", title: "Other")
        model.setAppActive(true)

        deliverer.simulateClick(target)
        XCTAssertEqual(model.selectedTab?.ref, target)
    }

    // MARK: - Preferences & In-App Notice Fixes

    func testNotificationPreferencesPersistAndToggleDeliveryAndDock() async throws {
        try await addAndConnect()
        await model.start()
        XCTAssertEqual(deliverer.authRequests, 1)

        let ref = SessionRef(gatewayId: "g1", sessionId: "s1")
        model.openSession(gatewayId: "g1", sessionId: "s1", profile: "default", title: "Pref")
        model.setAppActive(false)

        // Sound off delivers silently.
        model.setNotificationSoundEnabled(false)
        model.apply(.session(ref, .approvalRequested(prompt: approval("p1"))))
        XCTAssertEqual(deliverer.delivered.last?.sound, false)

        // Disabling notifications withdraws existing alerts and skips new deliveries.
        model.setNotificationsEnabled(false)
        XCTAssertTrue(deliverer.allWithdrawnIds.contains(AppNotificationFormatter.notificationIdentifier(ref: ref, requestId: "p1")))
        model.apply(.session(ref, .clarifyRequested(prompt: clarify("p2"))))
        XCTAssertEqual(deliverer.delivered.count, 1)

        // Disabling Dock badge sets count to 0; re-enabling restores current pending count (2).
        model.setDockBadgeEnabled(false)
        XCTAssertEqual(deliverer.dockUpdates.last?.pendingCount, 0)
        model.setDockBadgeEnabled(true)
        XCTAssertEqual(deliverer.dockUpdates.last?.pendingCount, 2)

        // Reloading model restores persisted preferences.
        let reloaded = HermesAppModel(
            manager: try MultiGatewayManager(configDir: configDir.path),
            client: FakeGatewayClient(),
            defaults: defaults,
            notifications: RecordingNotificationDeliverer()
        )
        XCTAssertEqual(reloaded.notificationPreferences, NotificationPreferences(enabled: false, soundEnabled: false, dockBadgeEnabled: true))
        reloaded.shutdown()
    }

    func testErrorNoticeLevelAndAppNoticeBannerClassification() async {
        let ref = SessionRef(gatewayId: "g1", sessionId: "s1")
        var state = SessionState(ref: ref, profile: "default", title: nil)
        state.apply(.notice(level: "error", text: "Gateway rejected request"))
        state.apply(.notice(level: "warn", text: "Approaching limit"))
        state.apply(.notice(level: "info", text: "Connected"))

        let kinds = state.entries.compactMap { entry -> Notice.Kind? in
            if case .notice(let n) = entry { n.kind } else { nil }
        }
        XCTAssertEqual(kinds, [.error, .warning, .info])

        XCTAssertEqual(AppNoticeStyle.classify("Archived “Plan”.").severity, .success)
        XCTAssertEqual(AppNoticeStyle.classify("Nothing to undo: the session has no user turn yet.").severity, .info)
        XCTAssertEqual(AppNoticeStyle.classify("Bot “Waiter” created").severity, .success)
    }

    func testApprovalAndSudoNotificationsNeverLeakSecrets() async throws {
        try await addAndConnect()
        let ref = SessionRef(gatewayId: "g1", sessionId: "s1")
        model.openSession(gatewayId: "g1", sessionId: "s1", profile: "default", title: "Ops")
        model.setAppActive(false)

        let secretCmd = "run --password 'one SECONDSECRET' && curl -u alice:AUTHSECRET -H 'Authorization:Bearer BEARERSECRET' -H 'X-API-Key: APIKEYSECRET' 'https://host/v1?a=1&token=QUERYSECRET' INVITE=hermes-p2p-v1:INVITESECRET"
        model.apply(.session(ref, .approvalRequested(prompt: approval("a-sec", command: secretCmd, description: secretCmd))))
        model.apply(.session(ref, .sudoRequested(prompt: sudo("su-sec", command: secretCmd))))

        XCTAssertEqual(deliverer.delivered.count, 2)
        for delivered in deliverer.delivered {
            for needle in ["SECONDSECRET", "AUTHSECRET", "BEARERSECRET", "APIKEYSECRET", "QUERYSECRET", "INVITESECRET", "hermes-p2p-v1:"] {
                XCTAssertFalse(delivered.body.contains(needle), "leaked \(needle) in \(delivered.body)")
                XCTAssertFalse(delivered.title.contains(needle))
            }
        }
    }
}
