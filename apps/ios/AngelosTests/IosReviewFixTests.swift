import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// Regressions from the iOS shard review (82a5c85..d12d9f6): sends that fail keep the owner's words,
/// a removed gateway's late answers stay away, admin panes survive a pushed detail, and Settings'
/// sign-in and MoA state survive failures and refreshes.
@MainActor
final class IosReviewFixTests: XCTestCase {
    private var configDir: URL!
    private var suite: String!
    private var defaults: UserDefaults!
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        suite = "hermes-ios-review-fix-\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suite)!
        fake = FakeGatewayClient()
        model = HermesAppModel(manager: try MultiGatewayManager(configDir: configDir.path), client: fake, defaults: defaults)
    }

    override func tearDown() async throws {
        model.shutdown()
        defaults.removePersistentDomain(forName: suite)
        try? FileManager.default.removeItem(at: configDir)
    }

    private func connect() async throws {
        try model.addGateway(GatewayConfig(
            id: "g1", name: "G1", endpoint: "wss://gw.example/api/ws", authToken: nil, operatorName: "ops", isActive: true,
            mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil, credentialKind: "session_token"
        ))
        await eventually("connected") { self.model.isConnected("g1") && self.model.sidebar["g1"] != nil }
    }

    private func ref(_ sessionId: String) -> SessionRef { SessionRef(gatewayId: "g1", sessionId: sessionId) }

    private func userMessages(_ sessionId: String) -> [String] {
        (model.sessions[ref(sessionId)]?.entries ?? []).compactMap { entry in
            if case .message(let message) = entry, message.role == .user { message.text } else { nil }
        }
    }

    private func eventually(_ what: String, _ condition: () -> Bool) async {
        for _ in 0..<400 {
            if condition() { return }
            try? await Task.sleep(for: .milliseconds(5))
        }
        XCTFail("timed out waiting for \(what); calls: \(fake.calls)")
    }

    // MARK: - Chat

    func testARefusedSendTakesItsMessageBackAndKeepsTheDraft() async throws {
        try await connect()
        let tab = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("s1")))
        await eventually("history") { self.model.sessions[self.ref("s1")]?.historyLoaded == true }
        let before = userMessages("s1")

        model.setDraft("ship it", for: tab)
        fake.fail["submitPrompt"] = .Refused(reason: "session_busy", message: "gateway busy")
        let refused = await model.submit("ship it", in: tab)
        XCTAssertFalse(refused)
        XCTAssertEqual(model.draft(for: tab), "ship it", "the words stay in the composer for a retry")
        XCTAssertEqual(userMessages("s1"), before, "the transcript keeps no copy of a message that was never sent")
        XCTAssertNotNil(model.lastError)

        fake.fail["submitPrompt"] = nil
        let sent = await model.submit("ship it", in: tab)
        XCTAssertTrue(sent)
        XCTAssertEqual(userMessages("s1"), before + ["ship it"])
        XCTAssertEqual(model.draft(for: tab), "", "an accepted send clears the draft")
    }

    func testAFailedOpenOfAnUncachedChatLeavesTheFailureToTheRetryScreen() async throws {
        try await connect()
        fake.fail["resumeSession"] = .Connection(message: "timed out")
        _ = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("broken")))
        await eventually("load error") { self.model.sessions[self.ref("broken")]?.historyLoadError != nil }
        XCTAssertEqual(model.sessions[ref("broken")]?.entries.isEmpty, true,
                       "nothing cached: the chat shows Retry (emptyChat) rather than a lone notice")
    }

    // MARK: - Removing a gateway

    func testRemovingAGatewayKeepsALateResumeOutOfTheCacheAndReleasesSettings() async throws {
        try await connect()
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        fake.resumeDelay = .milliseconds(150)
        _ = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("late")))
        await eventually("resume asked") { self.fake.calls.contains { $0.hasPrefix("resumeSession g1 late") } }

        try model.removeGateway(id: "g1")
        XCTAssertNil(model.settings.scope, "Settings lets go of the removed gateway")
        try await Task.sleep(for: .milliseconds(300))
        XCTAssertNil(model.sessions[ref("late")])
        XCTAssertNil(model.localCache.loadSession(ref("late")), "the late snapshot must not reach the cache")
        XCTAssertNil(model.sidebar["g1"])
    }

    func testLiveEventsThatArriveWhileTheHistoryLoadsSurviveItsSnapshot() async throws {
        try await connect()
        let resumeGate = Gate()
        fake.resumeSessionGate = { @Sendable in await resumeGate.wait() }
        _ = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("s1")))
        await eventually("history read in flight") { self.fake.calls("resumeSession g1 s1").count == 1 }
        // The core attached the session and counted these before the app got the snapshot.
        model.apply(.session(ref("s1"), .messageStart(turnId: nil)))
        model.apply(.session(ref("s1"), .messageComplete(text: "live reply", status: "complete", reasoning: nil, error: nil)))
        await resumeGate.release()
        fake.resumeSessionGate = nil

        func assistantMessages() -> [String] {
            (model.sessions[ref("s1")]?.entries ?? []).compactMap { entry in
                if case .message(let message) = entry, message.role == .assistant { message.text } else { nil }
            }
        }
        await eventually("the live reply on top of the history") { assistantMessages() == ["live reply"] }
        XCTAssertEqual(userMessages("s1"), ["hello"], "the snapshot's history")
        XCTAssertEqual(model.sessions[ref("s1")]?.isRunning, false)
    }

    func testAReadAskedWhileAnotherIsInFlightGoesAfterItSoNoOlderSnapshotLandsLast() async throws {
        try await connect()
        let resumeGate = Gate()
        fake.resumeSessionGate = { @Sendable in await resumeGate.wait() }
        _ = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("s1")))
        await eventually("the open's read in flight") { self.fake.calls("resumeSession g1 s1").count == 1 }
        let resync = Task { await self.model.resync(self.ref("s1")) }
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(fake.calls("resumeSession g1 s1").count, 1, "no second read overlaps the first")
        fake.resumeText = "fresh"
        await resumeGate.release()
        fake.resumeSessionGate = nil
        await resync.value
        await eventually("the asked read went after it") { self.fake.calls("resumeSession g1 s1").count == 2 }
        await eventually("its snapshot is the one shown") {
            self.userMessages("s1") == ["fresh"] && self.model.sessions[self.ref("s1")]?.historyLoaded == true
        }
    }

    func testQueuedReadKeepsBothHalvesOfAStreamedReply() async throws {
        try await checkStreamAcrossReads(gap: false)
    }

    func testGapDuringReadKeepsBothHalvesOfAStreamedReply() async throws {
        try await checkStreamAcrossReads(gap: true)
    }

    private func checkStreamAcrossReads(gap: Bool) async throws {
        try await connect()
        let first = Gate()
        let second = Gate()
        let ref = self.ref("s1")
        let entered = expectation(description: "first read")
        fake.resumeSessionGate = { @Sendable in
            entered.fulfill()
            await first.wait()
        }
        _ = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("s1")))
        await fulfillment(of: [entered], timeout: 2)
        model.apply(.session(ref, .messageStart(turnId: nil)))
        model.apply(.session(ref, .messageDelta(text: "first ")))
        if gap {
            model.apply(.session(ref, .replayGap))
        } else {
            await model.resync(ref)
        }
        fake.resumeSessionGate = { @Sendable in await second.wait() }
        await first.release()
        await eventually("follow-up read") { self.fake.calls("resumeSession g1 s1").count == 2 }
        model.apply(.session(ref, .messageDelta(text: "second")))
        model.apply(.session(ref, .messageComplete(text: "first second", status: "complete", reasoning: nil, error: nil)))
        await second.release()
        await eventually("completed reply") { self.model.sessions[ref]?.entries.contains {
            if case .message(let message) = $0 { return message.role == .assistant }
            return false
        } == true }
        let replies = model.sessions[ref]?.entries.compactMap { entry -> String? in
            if case .message(let message) = entry, message.role == .assistant { return message.text }
            return nil
        }
        XCTAssertEqual(replies, ["first second"])
    }

    // MARK: - Admin panes

    func testAnAdminPaneKeepsItsStateWhileADetailCoversItsList() async {
        model.adminPaneShown(.webhooks)          // the list
        model.settings.webhooks.showCreateSheet = true
        model.adminPaneShown(.webhooks)          // a detail pushed over it (appears first)
        model.adminPaneLeft(.webhooks)           // the list goes under it
        XCTAssertTrue(model.settings.webhooks.showCreateSheet, "the pane is still on screen")
        model.adminPaneLeft(.webhooks)           // back out of the pane
        XCTAssertFalse(model.settings.webhooks.showCreateSheet, "the last screen leaving cleans up")
    }

    func testADroppedGatewayCleansUpWithoutForgettingWhichPanesAreMounted() async {
        model.adminPaneShown(.webhooks)
        model.adminPaneShown(.webhooks)
        model.settings.webhooks.showCreateSheet = true
        model.adminPaneLeft()                    // the gateway dropped: clean now
        XCTAssertFalse(model.settings.webhooks.showCreateSheet)
        model.settings.webhooks.showCreateSheet = true
        model.adminPaneLeft(.webhooks)           // one of the two mounted screens leaves
        XCTAssertTrue(model.settings.webhooks.showCreateSheet, "the other is still mounted")
    }

    // MARK: - Settings: sign-ins and models

    func testAFailedOAuthPollEndsTheSignInInsteadOfWedgingIt() async throws {
        try await connect()
        model.openInBrowser = { _ in }
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadSettingsProviders(force: true)
        let nous = try XCTUnwrap(model.settings.providers.oauthProviders?.value?.first { $0.id == "nous" })
        fake.fail["oauthPoll"] = .Connection(message: "socket closed")
        await model.startOAuthSignIn(provider: nous, pollIntervalOverride: .milliseconds(10))
        await eventually("sign-in ended") { self.model.settings.providers.activeOAuth == nil }
        XCTAssertEqual(model.settings.providers.error, HermesError.Connection(message: "socket closed").hermesMessage)
    }

    func testARefreshKeepsUnsavedMoaEdits() async throws {
        try await connect()
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadSettingsModels(force: true)
        let loaded = try XCTUnwrap(model.settings.models.moaDraft?.presets.first?.referenceModels.count)
        model.removeMoaReference(at: 0)
        XCTAssertEqual(model.settings.models.moaDraft?.presets.first?.referenceModels.count, loaded - 1)

        await model.loadSettingsModels(force: true, refresh: true)
        XCTAssertEqual(model.settings.models.moaDraft?.presets.first?.referenceModels.count, loaded - 1,
                       "pull-to-refresh must not drop the unsaved edit")
    }

    func testConfigWithNoEditsHasNoUnsavedChanges() async {
        var config = model.settings.config
        config.baselineJson = #"{"a":1,"b":2}"#
        config.draftJson = #"{"a":1,"b":2}"#
        XCTAssertFalse(config.hasUnsavedChanges)
        // Reordered semantically identical JSON still diffs to empty patch.
        config.draftJson = #"{"b":2,"a":1}"#
        XCTAssertFalse(config.hasUnsavedChanges)
        // A real edit reports unsaved changes.
        config.draftJson = #"{"a":1,"b":3}"#
        XCTAssertTrue(config.hasUnsavedChanges)
    }

    // MARK: - Review Round 2 Regressions

    private actor Gate {
        private var released = false
        private var waiters: [CheckedContinuation<Void, Never>] = []
        func wait() async {
            if released { return }
            await withCheckedContinuation { waiters.append($0) }
        }
        func release() {
            released = true
            let all = waiters
            waiters.removeAll()
            for w in all { w.resume() }
        }
    }

    func testBillingChargeAndUpgradeRoundTripDoNotReuseSpentKeysAndPreserveNewerTransactions() async throws {
        fake.sidebarRows["g1"] = ["default", "work"].map {
            ProfileSessions(profile: FakeGatewayClient.profile($0), sessions: [], error: nil)
        }
        try await connect()
        let a = ProfileScope(gatewayId: "g1", profile: "default")
        let b = ProfileScope(gatewayId: "g1", profile: "work")
        model.selectSettingsScope(a)

        // 1. Charge A -> B -> A while charge #1 is in flight clears A's restored spent key.
        let chargeGate = Gate()
        fake.billingChargeGate = { @Sendable in await chargeGate.wait() }
        let first = Task { await model.executeConfirmedCharge("10") }
        await eventually("first charge sent") { !self.fake.calls("billingCharge ").isEmpty }
        let oldKey = try XCTUnwrap(model.settings.billing.lastIdempotencyKey)
        model.selectSettingsScope(b)
        model.selectSettingsScope(a)
        XCTAssertEqual(model.settings.billing.lastIdempotencyKey, oldKey, "returning restored the in-flight key")
        await chargeGate.release()
        await first.value
        XCTAssertNil(model.settings.billing.pendingCharges[a.id])
        XCTAssertNil(model.settings.billing.lastIdempotencyKey, "accepted charge must clear A's active spent key after round trip")

        fake.billingChargeGate = nil
        model.settings.billing.pollIntervalOverride = .milliseconds(5)
        await model.executeConfirmedCharge("10")
        let chargeKeys = fake.slice7ChargeIdempotencyKeys()
        XCTAssertEqual(chargeKeys.count, 2)
        XCTAssertNotEqual(chargeKeys.last, oldKey, "second intended charge must mint a fresh idempotency key")
        await eventually("second charge settled") { !self.model.settings.billing.chargeInFlight }

        // 2. Starting a newer charge after round-trip is preserved when the older charge completes.
        actor CallCounter {
            private var n = 0
            func next() -> Int { n += 1; return n }
        }
        let slowGate = Gate()
        let secondGate = Gate()
        let counter = CallCounter()
        fake.billingChargeGate = { @Sendable in
            if await counter.next() == 1 { await slowGate.wait() } else { await secondGate.wait() }
        }
        let olderTask = Task { await model.executeConfirmedCharge("15") }
        await eventually("older charge sent") { self.fake.calls("billingCharge g1 15").count == 1 }
        let olderKey = try XCTUnwrap(model.settings.billing.lastIdempotencyKey)
        model.selectSettingsScope(b)
        model.selectSettingsScope(a)
        let newerTask = Task { await model.executeConfirmedCharge("25") }
        await eventually("newer charge sent") { self.fake.calls("billingCharge g1 25").count == 1 }
        let newerKey = try XCTUnwrap(model.settings.billing.lastIdempotencyKey)
        XCTAssertNotEqual(newerKey, olderKey)
        await slowGate.release()
        await olderTask.value
        XCTAssertEqual(model.settings.billing.lastIdempotencyKey, newerKey, "older completion must not wipe newer active key")
        XCTAssertEqual(model.settings.billing.pendingCharges[a.id]?.idempotencyKey, newerKey)
        await secondGate.release()
        await newerTask.value
        fake.billingChargeGate = nil

        // 3. Subscription upgrade A -> B -> A clears spent upgrade idempotency key too.
        await model.loadBillingPane()
        let preview = SubscriptionPreview(
            ok: true, effect: "charge_now", reason: nil, currentTierId: "free", currentTierName: "Free",
            targetTierId: "pro", targetTierName: "Pro", monthlyCreditsDelta: "1000", amountDueNowCents: 2000,
            effectiveAt: nil, error: nil, message: nil, portalUrl: nil, retryAfter: nil
        )
        model.settings.billing.pendingPreview = preview
        let upgradeGate = Gate()
        fake.subscriptionUpgradeGate = { @Sendable in await upgradeGate.wait() }
        let upg1 = Task { await model.executeConfirmedPlanChange() }
        await eventually("upgrade sent") { self.fake.calls("subscriptionUpgrade").count == 1 }
        let oldUpgradeKey = try XCTUnwrap(model.settings.billing.lastUpgradeIdempotencyKey)
        model.selectSettingsScope(b)
        model.selectSettingsScope(a)
        XCTAssertEqual(model.settings.billing.lastUpgradeIdempotencyKey, oldUpgradeKey)
        await upgradeGate.release()
        await upg1.value
        XCTAssertNil(model.settings.billing.pendingUpgrades[a.id])
        XCTAssertNil(model.settings.billing.lastUpgradeIdempotencyKey, "completed upgrade must clear A's active spent key")

        fake.subscriptionUpgradeGate = nil
        model.settings.billing.pendingPreview = preview
        await model.executeConfirmedPlanChange()
        XCTAssertEqual(fake.upgradeCallKeys.count, 2)
        XCTAssertNotEqual(fake.upgradeCallKeys.last, oldUpgradeKey)
    }

    func testLateGroupSendCannotResurrectRemovedGatewayRoomAndAttachDropsHandedBackJournal() async throws {
        try await connect()
        let room = GroupRoomRef(gatewayId: "g1", roomId: "r1")
        fake.groupReads["r1"] = [GroupRoomRead(
            state: FakeGatewayClient.groupState(FakeGatewayClient.groupRoom("r1"), changeEvents: true),
            events: [], replaced: true
        )]
        model.groupTasks.backstopInterval = 60

        // 1. Adding an attachment invalidates a handed-back send journal using event-id matching.
        fake.groupPending["r1"] = GroupPendingSend(eventId: "old", text: "original", threadId: nil, attachments: [], attempts: 1, handedBack: true)
        await model.openGroupRoom(room)
        await model.attachToGroup([(name: "new.txt", data: Data("new".utf8))])
        XCTAssertEqual(model.groupScreen(room).attachments.count, 1)
        XCTAssertNil(fake.groupPending["r1"])
        XCTAssertEqual(fake.calls("groupDropSendIfMatching"), ["groupDropSendIfMatching r1 old"])

        // 2. Replying in a group also invalidates a handed-back send journal with its event id.
        fake.groupPending["r1"] = GroupPendingSend(eventId: "old2", text: "orig2", threadId: nil, attachments: [], attempts: 1, handedBack: true)
        model.closeGroupRoom()
        model.groups.screens[room] = nil
        await model.openGroupRoom(room)
        model.replyInGroup(to: FakeGatewayClient.groupEvent(seq: 1, text: "hello"))
        XCTAssertNil(fake.groupPending["r1"])
        XCTAssertEqual(fake.calls("groupDropSendIfMatching"), [
            "groupDropSendIfMatching r1 old",
            "groupDropSendIfMatching r1 old2",
        ])

        // 3. Late groupSend completion after removeGateway never recreates groups.screens[room] or reads again.
        model.setGroupDraft("go")
        let gate = Gate()
        fake.groupSendGate = { @Sendable in await gate.wait() }
        let readsBefore = fake.calls("groupRead r1").count
        let send = Task { await model.sendToGroup() }
        await eventually("groupSend started") { !self.fake.calls("groupSend").isEmpty }
        try model.removeGateway(id: "g1")
        XCTAssertNil(model.groups.screens[room])
        await gate.release()
        await send.value
        fake.groupSendGate = nil
        XCTAssertNil(model.groups.screens[room], "late groupSend completion must not recreate room screen")
        XCTAssertEqual(fake.calls("groupRead r1").count, readsBefore, "removed room must not issue follow-up reads")
    }

    func testClosedWorkingGroupRoomReleasesBackgroundWorkAndShutdownCancelsFeatureTasks() async throws {
        try await connect()
        let room = GroupRoomRef(gatewayId: "g1", roomId: "r1")
        fake.groupReads["r1"] = [GroupRoomRead(
            state: FakeGatewayClient.groupState(FakeGatewayClient.groupRoom("r1"), working: true, changeEvents: true),
            events: [], replaced: true
        )]
        model.groupTasks.backstopInterval = 60

        await model.openGroupRoom(room)
        XCTAssertTrue(model.hasBackgroundWork, "open working group room holds background work")
        let openPoll = try XCTUnwrap(model.groupTasks.poll)

        // Closing the room must immediately stop holding background time even though its screen keeps its last snapshot.
        model.closeGroupRoom()
        XCTAssertFalse(model.hasBackgroundWork, "closed group room must not hold background time forever")
        XCTAssertTrue(openPoll.isCancelled)

        // Reopen and start extra feature tasks, then verify shutdown() cancels every one.
        await model.openGroupRoom(room)
        let poll = try XCTUnwrap(model.groupTasks.poll)
        model.scheduleGroupListRefresh("g1", after: 60)
        let listRefresh = try XCTUnwrap(model.groupTasks.listRefresh["g1"])
        model.botsPaneShown(true)
        let botPoller = try XCTUnwrap(model.botTasks.poller)

        model.shutdown()
        XCTAssertTrue(poll.isCancelled, "shutdown must cancel group poll")
        XCTAssertTrue(listRefresh.isCancelled, "shutdown must cancel group list refresh")
        XCTAssertTrue(botPoller.isCancelled, "shutdown must cancel bot roster poller")
        XCTAssertNil(model.groups.open)
    }

    func testLateCompletionsAfterShutdownCannotRestartWorkOrLeaveSocketsOpen() async throws {
        try await connect()
        let room = GroupRoomRef(gatewayId: "g1", roomId: "r1")
        fake.groupReads["r1"] = [GroupRoomRead(
            state: FakeGatewayClient.groupState(FakeGatewayClient.groupRoom("r1"), changeEvents: true),
            events: [], replaced: true
        )]
        model.groupTasks.backstopInterval = 60
        await model.openGroupRoom(room)

        // 1. Hold a disband RPC AND an in-flight connect on a second gateway across shutdown().
        let disbandGate = Gate()
        fake.groupDisbandGate = { @Sendable in await disbandGate.wait() }
        let pendingDisband = Task { await model.disbandGroup(room) }
        await eventually("disband in flight") { self.fake.calls("groupDisband r1").count == 1 }

        let connectGate = Gate()
        fake.connectGate = { @Sendable in await connectGate.wait() }
        try model.addGateway(GatewayConfig(
            id: "g2", name: "G2", endpoint: "wss://g2.example/api/ws", authToken: nil, operatorName: "ops",
            isActive: false, mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil,
            sshRemotePort: nil, credentialKind: "session_token"
        ))
        await eventually("g2 connect in flight") { self.fake.calls("connect g2").count == 1 }

        let capsBeforeShutdown = fake.calls("groupCapabilities").count
        let sidebarG2Before = fake.calls("sidebar g2").count
        let disconnectG2Before = fake.calls("disconnect g2").count

        model.shutdown()
        XCTAssertTrue(model.isShutDown)
        XCTAssertNil(model.groupTasks.listRefresh["g1"])

        // Release both in-flight awaits AFTER shutdown().
        await disbandGate.release()
        await connectGate.release()
        _ = await pendingDisband.value
        await eventually("late g2 socket disconnected") { self.fake.calls("disconnect g2").count > disconnectG2Before }

        // Neither late completion may schedule refreshes, issue RPCs, or mark g2 connected.
        XCTAssertNil(model.groupTasks.listRefresh["g1"], "late disband must not schedule listRefresh after shutdown")
        XCTAssertEqual(fake.calls("groupCapabilities").count, capsBeforeShutdown, "late disband must not issue RPCs after shutdown")
        XCTAssertFalse(model.isConnected("g2"), "late connect after shutdown must not mark gateway connected")
        XCTAssertEqual(fake.calls("sidebar g2").count, sidebarG2Before, "late connect after shutdown must not run didConnect")

        // Post-shutdown schedulers and events must also be inert.
        let connectsBefore = fake.calls("connect").count
        model.scheduleGroupListRefresh("g1", after: 0)
        model.scheduleBotRosterRefresh("g1", after: 0)
        model.connectIdleGateways()
        model.apply(.connection(gatewayId: "g1", status: .connected))
        XCTAssertNil(model.groupTasks.listRefresh["g1"])
        XCTAssertNil(model.botTasks.rosterRefresh["g1"])
        XCTAssertEqual(fake.calls("connect").count, connectsBefore)
    }

    func testStopDuringGroupRenewSingleFlightDisbandAndSaveAndCoalescedPushes() async throws {
        try await connect()
        let room = GroupRoomRef(gatewayId: "g1", roomId: "r1")
        let peer = GroupPeerStatus(memberId: "p1", status: "active")
        fake.groupReads["r1"] = [GroupRoomRead(
            state: FakeGatewayClient.groupState(FakeGatewayClient.groupRoom("r1"), changeEvents: true, peers: [peer]),
            events: [], replaced: true
        )]
        model.groupTasks.backstopInterval = 60
        // Wait deterministically for openGroupRoom's initial background peer renewal to complete
        // before arming the send-under-test renewal gates.
        let openRenewDone = Gate()
        fake.groupRenewGate = { @Sendable in await openRenewDone.release() }
        await model.openGroupRoom(room)
        await openRenewDone.wait()

        // 1. Stop during sendToGroup's own groupRenewPeers aborts before groupSend and keeps draft.
        let sendRenewEntered = Gate()
        let sendRenewRelease = Gate()
        fake.groupRenewGate = { @Sendable in
            await sendRenewEntered.release()
            await sendRenewRelease.wait()
        }
        model.setGroupDraft("keep me")
        let sendTask = Task { await model.sendToGroup() }
        await sendRenewEntered.wait()
        await model.stopGroup()
        await sendRenewRelease.release()
        await sendTask.value
        fake.groupRenewGate = nil
        XCTAssertTrue(fake.calls("groupSend").isEmpty, "Stop during peer renewal must abort before groupSend")
        XCTAssertEqual(model.groupScreen(room).draft, "keep me")

        // 2. Single-flight saveGroupAttachment drops overlapping taps for the same attachment.
        let dlGate = Gate()
        fake.groupDownloadGate = { @Sendable in await dlGate.wait() }
        let att = GroupAttachment(attachmentId: "att1", kind: "file", name: "doc.txt", mime: "text/plain", size: 4)
        let ev = FakeGatewayClient.groupEvent(seq: 1)
        let save1 = Task { await model.saveGroupAttachment(att, of: ev) }
        await eventually("download started") { self.fake.calls("groupDownload").count == 1 }
        await model.saveGroupAttachment(att, of: ev)
        XCTAssertEqual(fake.calls("groupDownload").count, 1, "overlapping save must be dropped while in flight")
        await dlGate.release()
        await save1.value
        fake.groupDownloadGate = nil

        // 3. Coalesced groupsChanged bursts queue at most one follow-up read behind an in-flight read.
        fake.groupReadDelay = .milliseconds(80)
        let readsBefore = fake.calls("groupRead r1").count
        let inFlight = Task { await model.readGroupRoom(room) }
        await eventually("read started") { self.fake.calls("groupRead r1").count == readsBefore + 1 }
        model.groupsChanged(gatewayId: "g1", payloadJson: #"{"broadcast_id":"b1","room_ids":["r1"]}"#)
        model.groupsChanged(gatewayId: "g1", payloadJson: #"{"broadcast_id":"b2","room_ids":["r1"]}"#)
        model.groupsChanged(gatewayId: "g1", payloadJson: #"{"broadcast_id":"b3","room_ids":["r1"]}"#)
        await inFlight.value
        await eventually("one coalesced push read") { self.fake.calls("groupRead r1").count == readsBefore + 2 }
        try? await Task.sleep(for: .milliseconds(120))
        XCTAssertEqual(fake.calls("groupRead r1").count, readsBefore + 2, "burst of pushes must coalesce to one re-read")
        fake.groupReadDelay = nil

        // 4. Single-flight disbandGroup ignores a second concurrent tap.
        let disbandGate = Gate()
        fake.groupDisbandGate = { @Sendable in await disbandGate.wait() }
        let d1 = Task { await model.disbandGroup(room) }
        await eventually("disband started") { self.fake.calls("groupDisband r1").count == 1 }
        let d2 = await model.disbandGroup(room)
        XCTAssertNil(d2)
        XCTAssertEqual(fake.calls("groupDisband r1").count, 1)
        await disbandGate.release()
        _ = await d1.value
        fake.groupDisbandGate = nil
        XCTAssertNil(model.groups.screens[room])
    }

    func testRemoveGatewayDuringInFlightConnectDropsStaleConnectState() async throws {
        let gate = Gate()
        fake.connectGate = { @Sendable in await gate.wait() }
        try model.addGateway(GatewayConfig(
            id: "g-flight", name: "Flight", endpoint: "wss://flight.example/api/ws", authToken: nil, operatorName: "ops",
            isActive: true, mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil,
            credentialKind: "session_token"
        ))
        await eventually("connect started") { self.fake.calls("connect g-flight").count == 1 }
        try model.removeGateway(id: "g-flight")
        await gate.release()
        try? await Task.sleep(for: .milliseconds(40))
        fake.connectGate = nil
        XCTAssertNil(model.connections["g-flight"], "in-flight connect must not recreate connection state for removed gateway")
        XCTAssertNil(model.sidebar["g-flight"])
        XCTAssertTrue(fake.calls("disconnect g-flight").count >= 2, "late connect should disconnect orphaned socket")
    }

    func testTimeoutOnSubmitKeepsOptimisticMessageAndWarnsAboutAmbiguousDelivery() async throws {
        try await connect()
        let tab = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("s1")))
        await eventually("history") { self.model.sessions[self.ref("s1")]?.historyLoaded == true }
        let before = userMessages("s1")

        model.setDraft("ambiguous send", for: tab)
        fake.fail["submitPrompt"] = .Timeout(method: "session.prompt")
        let ok = await model.submit("ambiguous send", in: tab)
        XCTAssertFalse(ok)
        XCTAssertEqual(userMessages("s1"), before + ["ambiguous send"], "timeout keeps user row visible so it isn't silently hidden")
        XCTAssertTrue(model.lastError?.localizedCaseInsensitiveContains("may have already been sent") == true)

        // Connection loss after submitPrompt went on the wire — including a clean WebSocket close
        // (`Connection("connection closed")`, emitted by `core/src/connection.rs:184` and `:1014`
        // for already-pending requests) — is ambiguous ("maybe sent", not "unsent").
        model.setDraft("maybe delivered on clean close", for: tab)
        fake.fail["submitPrompt"] = .Connection(message: "connection closed")
        let closedOk = await model.submit("maybe delivered on clean close", in: tab)
        XCTAssertFalse(closedOk)
        XCTAssertEqual(
            userMessages("s1"),
            before + ["ambiguous send", "maybe delivered on clean close"],
            "clean connection close during submitPrompt must keep the row visible as maybe-sent"
        )
        XCTAssertEqual(model.draft(for: tab), "maybe delivered on clean close")
        XCTAssertTrue(model.lastError?.localizedCaseInsensitiveContains("may have already been sent") == true)

        model.setDraft("maybe delivered on drop", for: tab)
        fake.fail["submitPrompt"] = .Connection(message: "connection closed before reply")
        let dropOk = await model.submit("maybe delivered on drop", in: tab)
        XCTAssertFalse(dropOk)
        XCTAssertEqual(
            userMessages("s1"),
            before + ["ambiguous send", "maybe delivered on clean close", "maybe delivered on drop"],
            "connection loss keeps the optimistic user row visible as maybe-sent"
        )
        XCTAssertTrue(model.lastError?.localizedCaseInsensitiveContains("may have already been sent") == true)

        // Failures known to happen BEFORE writing `prompt.submit` to the transport are definitely unsent
        // and must roll back the optimistic row without a misleading "maybe sent" warning.
        let afterAmbiguous = userMessages("s1")

        // (a) Provably pre-send `.NotConnected` error from core rolls back as definitely unsent.
        model.setDraft("pre-send not connected", for: tab)
        fake.fail["submitPrompt"] = .NotConnected
        let notConnectedOk = await model.submit("pre-send not connected", in: tab)
        XCTAssertFalse(notConnectedOk)
        XCTAssertEqual(userMessages("s1"), afterAmbiguous, "NotConnected must roll back row as unsent")
        XCTAssertEqual(model.draft(for: tab), "pre-send not connected")
        XCTAssertFalse(model.lastError?.localizedCaseInsensitiveContains("may have already been sent") == true)

        // (a2) Provably pre-send `.Unavailable` error (e.g. request serialization error) rolls back as definitely unsent.
        model.setDraft("pre-send unavailable", for: tab)
        fake.fail["submitPrompt"] = .Unavailable(message: "request could not be serialized before sending: invalid utf8")
        let unavailableOk = await model.submit("pre-send unavailable", in: tab)
        XCTAssertFalse(unavailableOk)
        XCTAssertEqual(userMessages("s1"), afterAmbiguous, "pre-send Unavailable must roll back row as unsent")
        XCTAssertEqual(model.draft(for: tab), "pre-send unavailable")
        XCTAssertFalse(model.lastError?.localizedCaseInsensitiveContains("may have already been sent") == true)

        // Direct classification checks covering A7: NotConnected and pre-send Unavailable are unsent,
        // while every Connection error remains ambiguous ("maybe sent").
        XCTAssertFalse(HermesAppModel.isAmbiguousSubmitError(HermesError.NotConnected))
        XCTAssertFalse(HermesAppModel.isAmbiguousSubmitError(HermesError.Unavailable(message: "serialization failed")))
        XCTAssertFalse(HermesAppModel.isAmbiguousSubmitError(HermesError.Timeout(method: "session.resume")))
        XCTAssertFalse(HermesAppModel.isAmbiguousSubmitError(HermesError.Refused(reason: "session_busy", message: "busy")))
        XCTAssertFalse(HermesAppModel.isAmbiguousSubmitError(HermesError.Rpc(code: -32602, message: "bad params")))
        XCTAssertTrue(HermesAppModel.isAmbiguousSubmitError(HermesError.Timeout(method: "prompt.submit")))
        XCTAssertTrue(HermesAppModel.isAmbiguousSubmitError(HermesError.Connection(message: "connection closed")))
        XCTAssertTrue(HermesAppModel.isAmbiguousSubmitError(HermesError.Connection(message: "broken pipe")))
        let protocolErr: HermesError = .Protocol(message: "bad frame")
        XCTAssertTrue(HermesAppModel.isAmbiguousSubmitError(protocolErr))

        // (b) Pre-send auto-attach `session.resume` timeout before `prompt.submit` ever went out.
        model.setDraft("pre-send attach timeout", for: tab)
        fake.fail["submitPrompt"] = .Timeout(method: "session.resume")
        let resumeTimeoutOk = await model.submit("pre-send attach timeout", in: tab)
        XCTAssertFalse(resumeTimeoutOk)
        XCTAssertEqual(userMessages("s1"), afterAmbiguous, "pre-send attach timeout must roll back row as unsent")
        XCTAssertEqual(model.draft(for: tab), "pre-send attach timeout")
        XCTAssertFalse(model.lastError?.localizedCaseInsensitiveContains("may have already been sent") == true)

        // (c) Transport error during attachment staging before `submitPrompt` is even called.
        fake.fail["submitPrompt"] = nil
        fake.fail["attachFile"] = .Connection(message: "connection closed before reply")
        model.addAttachment(ComposerAttachment(filename: "note.txt", data: Data("hi".utf8)), to: tab)
        model.setDraft("staged fail", for: tab)
        let stageFailOk = await model.submit("staged fail", in: tab)
        XCTAssertFalse(stageFailOk)
        XCTAssertEqual(userMessages("s1"), afterAmbiguous, "staging failure happens before prompt send and is definitely unsent")
        XCTAssertFalse(model.lastError?.localizedCaseInsensitiveContains("may have already been sent") == true)
        fake.fail["attachFile"] = nil

        // (d) Disconnect during attachment staging stops before writing `submitPrompt`.
        let stageGate = Gate()
        fake.attachFileGate = { @Sendable in await stageGate.wait() }
        let submitsBeforeStageDisconnect = fake.calls("submitPrompt").count
        let stagedSubmit = Task { await model.submit("disconnect mid-stage", in: tab) }
        await eventually("attachFile in flight") { !self.fake.calls("attachFile").isEmpty }
        model.disconnect(gatewayId: "g1")
        await stageGate.release()
        let stageDisconnectOk = await stagedSubmit.value
        XCTAssertFalse(stageDisconnectOk)
        fake.attachFileGate = nil
        XCTAssertEqual(fake.calls("submitPrompt").count, submitsBeforeStageDisconnect, "disconnected mid-stage must not call submitPrompt")
        XCTAssertEqual(userMessages("s1"), afterAmbiguous)
        XCTAssertFalse(model.lastError?.localizedCaseInsensitiveContains("may have already been sent") == true)
    }

    private func makeSshGateway(_ id: String) -> GatewayConfig {
        var gw = GatewayConfig(
            id: id, name: id, endpoint: "", authToken: nil, operatorName: "ops", isActive: false,
            mode: "ssh", sshHost: "\(id).example", sshUser: "me", sshPort: 22, sshKeyPath: nil,
            sshRemotePort: nil, credentialKind: "session_token"
        )
        gw.sshKeyId = "key-\(id)"
        return gw
    }

    func testModalQueuePriorityOrderingAndFifoWithinSamePriority() async throws {
        try await connect()
        let tab1 = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("s1")))
        await eventually("s1 loaded") { self.model.sessions[self.ref("s1")]?.historyLoaded == true }
        model.showingChats([tab1], onScreen: tab1, window: "main")
        let scope = ProfileScope(gatewayId: "g1", profile: "default")

        // Hold GatewayEditorView active while enqueuing every priority tier in scrambled arrival order:
        // editor -> sshPassphrase(z) -> secureInput(1) -> sshPassphrase(a) -> sshHostKey(unknown)
        // -> secureInput(2) -> sshHostKey(changed) -> projectFolders.
        model.presentGatewayEditor(.new, inWindow: "main")
        XCTAssertEqual(model.activeModal(window: "main"), .gatewayEditor(.new))

        let projectCreate = ProjectEditorRequest.create(scope)
        model.projectEditor = projectCreate

        fake.sshOutcomes = [.passphraseRequired(keyId: "key-z-first")]
        try model.addGateway(makeSshGateway("z-first"))
        await eventually("z-first SSH prompt") { self.model.sshPrompts["z-first"] != nil }

        model.apply(.session(ref("s1"), .sudoRequested(prompt: SudoPrompt(
            requestId: "srq-1", command: "id", replayed: false
        ))))

        fake.sshOutcomes = [.passphraseRequired(keyId: "key-a-second")]
        try model.addGateway(makeSshGateway("a-second"))
        await eventually("a-second SSH prompt") { self.model.sshPrompts["a-second"] != nil }

        fake.sshOutcomes = [.hostKeyUnknown(algorithm: "ssh-ed25519", fingerprintSha256: "SHA256:unk")]
        try model.addGateway(makeSshGateway("m-unknown"))
        await eventually("m-unknown SSH prompt") { self.model.sshPrompts["m-unknown"] != nil }

        model.apply(.session(ref("s1"), .secretRequested(prompt: SecretPrompt(
            requestId: "srq-2", envVar: "API_KEY", prompt: "Key", replayed: false
        ))))

        fake.sshOutcomes = [.hostKeyChanged(algorithm: "ssh-ed25519", fingerprintSha256: "SHA256:chg")]
        try model.addGateway(makeSshGateway("b-changed"))
        await eventually("b-changed SSH prompt") { self.model.sshPrompts["b-changed"] != nil }

        let folders = ProjectFoldersRequest(scope: scope, projectId: "p1", name: "App")
        model.projectFolders = folders

        // Active editor stays untouched until dismissed.
        XCTAssertEqual(model.activeModal(window: "main"), .gatewayEditor(.new))
        XCTAssertEqual(model.queuedModals(inWindow: "main").count, 8, "nothing dropped while editor is active")

        // Drain the entire queue strictly through mounted-sheet dismissal -> `modalDidDismiss`.
        var presentedIds: [String] = []
        func dismissCurrentAndAdvance() {
            if let current = model.activeModal(window: "main") {
                model.modalDidAppear(current, window: "main")
                switch current {
                case .sshHostKey(let gwId, _), .sshPassphrase(let gwId):
                    model.cancelSshPrompt(gatewayId: gwId)
                case .secureInput(let req):
                    model.apply(.session(req.ref, .promptSettled(promptId: req.requestId)))
                default:
                    model.dismissActiveModal(window: "main")
                }
            }
            XCTAssertNil(model.activeModal(window: "main"), "queue must not advance before onDismiss")
            model.modalDidDismiss(window: "main")
            if let next = model.activeModal(window: "main") {
                presentedIds.append(next.id)
            }
        }

        for _ in 0..<8 {
            dismissCurrentAndAdvance()
        }
        dismissCurrentAndAdvance()

        let expected = [
            "ssh-b-changed",
            "ssh-m-unknown",
            "ssh-z-first",
            "ssh-a-second",
            "secure-srq-1",
            "secure-srq-2",
            "project-editor-\(projectCreate.id)",
            "project-folders-\(folders.id)",
        ]
        XCTAssertEqual(presentedIds, expected, "priority: hostKeyChanged > hostKeyUnknown > passphrase (FIFO) > secureInput (FIFO) > project (FIFO)")
        XCTAssertEqual(Set(presentedIds).count, presentedIds.count, "nothing presented twice")
        XCTAssertNil(model.activeModal(window: "main"))
        XCTAssertTrue(model.queuedModals(inWindow: "main").isEmpty)
    }

    func testModalQueueAdvancesOnlyOnDismissalDeduplicatesAndHandsOffProjectFoldersToEditor() async throws {
        try await connect()
        let tab1 = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("s1")))
        await eventually("s1 loaded") { self.model.sessions[self.ref("s1")]?.historyLoaded == true }
        model.showingChats([tab1], onScreen: tab1, window: "main")
        let scope = ProfileScope(gatewayId: "g1", profile: "default")

        // 1. ProjectFoldersSheet -> Add Folder (`switchProjectFoldersToEditor`) queues ProjectEditorSheet
        // and advances strictly on `modalDidDismiss` (never synchronously).
        let folders = ProjectFoldersRequest(scope: scope, projectId: "proj-1", name: "App")
        let addFolder = ProjectEditorRequest.addFolder(scope, projectId: "proj-1", name: "App")
        model.requestProjectFolders(folders)
        XCTAssertEqual(model.activeModal(window: "main"), .projectFolders(folders))
        model.modalDidAppear(.projectFolders(folders), window: "main")

        // Trailing / spurious `modalDidDismiss` while the sheet is still active & valid is a no-op.
        model.modalDidDismiss(window: "main")
        XCTAssertEqual(model.activeModal(window: "main"), .projectFolders(folders))

        model.switchProjectFoldersToEditor(addFolder)
        XCTAssertNil(model.projectFolders)
        XCTAssertEqual(model.projectEditor, addFolder)
        XCTAssertNil(model.activeModal(window: "main"), "next sheet must wait for previous sheet's onDismiss")

        // Calling `dismissActiveModal` when already nil is idempotent.
        model.dismissActiveModal(window: "main")
        XCTAssertNil(model.activeModal(window: "main"))

        // Even if a prompt arrives while `activeModal` is nil and `addFolder` is waiting for `onDismiss`,
        // `activeModal` stays nil until `modalDidDismiss` runs, at which point priority picks the prompt first.
        model.apply(.session(ref("s1"), .sudoRequested(prompt: SudoPrompt(
            requestId: "sudo-priority", command: "id", replayed: false
        ))))
        XCTAssertNil(model.activeModal(window: "main"), "still waits for onDismiss before presenting next item")

        model.modalDidDismiss(window: "main")
        if case .secureInput(let req) = model.activeModal(window: "main") {
            XCTAssertEqual(req.requestId, "sudo-priority")
            model.modalDidAppear(.secureInput(req), window: "main")
        } else {
            XCTFail("expected secureInput to outrank queued projectEditor on onDismiss")
        }

        // Swipe-down (`dismissActiveModalByUser`) puts a sudo / secret sheet away without answering
        // it (sketch-chat README "Sudo password and secrets"): the request keeps waiting (its card
        // and the pending bar), and the sheet comes back when asked, ahead of the queued editor.
        let hidden = try XCTUnwrap(model.sessions[ref("s1")]?.secureInputs.first { $0.requestId == "sudo-priority" })
        model.dismissActiveModalByUser(window: "main", onCover: false)
        XCTAssertNil(model.activeModal(window: "main"), "the sheet is put away")
        XCTAssertEqual(model.sessions[ref("s1")]?.secureInputs.map(\.requestId), ["sudo-priority"], "not answered")
        XCTAssertNil(model.presentedSecureInput)
        model.showSecureInput(hidden)
        XCTAssertNil(model.activeModal(window: "main"), "still waits for onDismiss")
        model.modalDidDismiss(window: "main")
        if case .secureInput(let req) = model.activeModal(window: "main") {
            XCTAssertEqual(req.requestId, "sudo-priority")
            model.modalDidAppear(.secureInput(req), window: "main")
        } else {
            XCTFail("the sheet comes back ahead of the queued editor")
        }

        // Re-delivering the same prompt does not duplicate it in the queue.
        model.apply(.session(ref("s1"), .sudoRequested(prompt: SudoPrompt(
            requestId: "sudo-priority", command: "id", replayed: true
        ))))
        XCTAssertEqual(model.queuedModals(inWindow: "main").filter { $0.request.id == "secure-sudo-priority" }.count, 0)

        // Settling sudo clears activeModal; `modalDidDismiss` advances to the preserved `addFolder` editor.
        model.apply(.session(ref("s1"), .promptSettled(promptId: "sudo-priority")))
        XCTAssertNil(model.activeModal(window: "main"))
        model.modalDidDismiss(window: "main")
        XCTAssertEqual(model.activeModal(window: "main"), .projectEditor(addFolder), "queued editor is never dropped")

        // Swipe-down dismisses editor and clears backing property idempotently.
        model.dismissActiveModalByUser(window: "main", onCover: false)
        XCTAssertNil(model.projectEditor)
        XCTAssertNil(model.activeModal(window: "main"))
        model.modalDidDismiss(window: "main")
        XCTAssertTrue(model.queuedModals(inWindow: "main").isEmpty)

        // 2. Same-gateway SSH host-key -> passphrase transition updates in place with the same sheet ID
        // (nothing presented twice; no duplicate queue entry).
        fake.sshOutcomes = [
            .hostKeyUnknown(algorithm: "ssh-ed25519", fingerprintSha256: "SHA256:abc"),
            .passphraseRequired(keyId: "key-ssh-step"),
        ]
        try model.addGateway(makeSshGateway("ssh-step"))
        await eventually("ssh-step hostKeyUnknown") { self.model.sshPrompts["ssh-step"] != nil }
        XCTAssertEqual(model.activeModal(window: "main"), .sshHostKey(gatewayId: "ssh-step", changed: false))
        let hostKeyId = model.activeModal(window: "main")?.id

        await model.answerSshPrompt(gatewayId: "ssh-step", answers: SshAnswers(acceptedFingerprint: "SHA256:abc"))
        XCTAssertEqual(model.activeModal(window: "main"), .sshPassphrase(gatewayId: "ssh-step"))
        XCTAssertEqual(model.activeModal(window: "main")?.id, hostKeyId, "same gateway keeps one sheet identity across hostKey -> passphrase")
        XCTAssertTrue(model.queuedModals(inWindow: "main").isEmpty)

        // Duplicate `presentGatewayEditor(.new)` while SSH is active queues once (deduplicated).
        model.presentGatewayEditor(.new, inWindow: "main")
        model.presentGatewayEditor(.new, inWindow: "main")
        XCTAssertEqual(model.queuedModals(inWindow: "main").filter { $0.request.id == "gateway-editor-new" }.count, 1)
    }

    func testBotScreenCoverHostsPromptsOnCoverWithSingleActiveAttachmentAndNoWatchdog() async throws {
        try await connect()
        let tab1 = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("s1")))
        await eventually("s1 loaded") { self.model.sessions[self.ref("s1")]?.historyLoaded == true }
        // User navigated to the Bots tab so `s1` is off screen.
        model.showingChats([tab1], onScreen: nil, window: "main")
        let key = BotScreenKey(gatewayId: "g1", profile: "default")

        // 1. Cover requested (`presentedScreenCover != nil`), before `onAppear` (`screenCoverVisible == false`):
        // NEITHER root nor cover attachment point is active yet (prevents colliding with fullScreenCover presentation).
        model.openScreenCover(key, window: "main")
        let cover = try XCTUnwrap(model.presentedScreenCover(inWindow: "main"))
        XCTAssertFalse(model.groups.screenCoverVisible)

        model.apply(.session(ref("s1"), .sudoRequested(prompt: SudoPrompt(
            requestId: "sudo-over-cover", command: "apt update", replayed: false
        ))))
        XCTAssertNil(model.activeModal(window: "main", onCover: false), "root sheet must not collide while cover is mounting")
        XCTAssertNil(model.activeModal(window: "main", onCover: true), "cover sheet waits for cover onAppear")

        // 2. Cover appears (`screenCoverVisible == true`): prompt presents directly ON TOP OF the cover!
        model.screenCoverDidAppear(cover, window: "main")
        XCTAssertTrue(model.groups.screenCoverVisible)
        XCTAssertNil(model.activeModal(window: "main", onCover: false), "root sheet stays inactive while cover is visible")
        if case .secureInput(let req) = model.activeModal(window: "main", onCover: true) {
            XCTAssertEqual(req.requestId, "sudo-over-cover")
        } else {
            XCTFail("off-screen secure input must present directly on top of the visible Bot Screen cover")
        }

        // An arriving SSH prompt queues behind the visible secure input and presents on the cover after onDismiss.
        fake.sshOutcomes = [.passphraseRequired(keyId: "key-ssh-cover")]
        try model.addGateway(makeSshGateway("ssh-cover"))
        await eventually("ssh-cover prompt") { self.model.sshPrompts["ssh-cover"] != nil }
        XCTAssertEqual(model.groups.screenCover, key, "cover stays open; no preemption or watchdog needed")
        if case .secureInput(let req) = model.activeModal(window: "main", onCover: true) {
            XCTAssertEqual(req.requestId, "sudo-over-cover")
        } else {
            XCTFail("active secure input stays mounted on cover until answered")
        }

        // Answer mounted secure input -> cover's sheet dismisses -> `modalDidDismiss` presents SSH on top of cover.
        if let active = model.activeModal(window: "main", onCover: true) {
            model.modalDidAppear(active, window: "main")
        }
        model.apply(.session(ref("s1"), .promptSettled(promptId: "sudo-over-cover")))
        XCTAssertNil(model.activeModal(window: "main", onCover: true))
        XCTAssertNil(model.activeModal(window: "main", onCover: false))
        model.modalDidDismiss(window: "main")
        XCTAssertEqual(model.activeModal(window: "main", onCover: true), .sshPassphrase(gatewayId: "ssh-cover"))
        XCTAssertNil(model.activeModal(window: "main", onCover: false))
        model.modalDidAppear(.sshPassphrase(gatewayId: "ssh-cover"), window: "main")

        // 3. Ordered cover teardown (agy 4): dismissing the cover while a mounted unanswered SSH prompt
        // is active on it MUST NOT nil both the cover and its child sheet in the same transaction.
        // Step 1: `beginScreenCoverDismissal` dismisses ONLY the child sheet first (keeping
        // `presentedScreenCover` non-nil and returning the unanswered SSH prompt to the queue).
        model.beginScreenCoverDismissal(window: "main")
        XCTAssertEqual(model.presentedScreenCover(inWindow: "main"), cover, "cover must stay non-nil until child sheet finishes dismissing")
        XCTAssertTrue(model.groups.screenCoverVisible, "screenCoverVisible stays true until cover onDismiss")
        XCTAssertNil(model.activeModal(window: "main", onCover: true), "child sheet dismisses first")
        XCTAssertNil(model.activeModal(window: "main", onCover: false))
        XCTAssertTrue(model.isDismissingModal(inWindow: "main"))

        // Step 2: child sheet's `onDismiss` (`modalDidDismiss`) now dismisses the cover itself
        // in its own transaction (without binding a new sheet onto the closing cover).
        model.modalDidDismiss(window: "main")
        XCTAssertNil(model.presentedScreenCover(inWindow: "main"), "cover dismisses only after child sheet onDismiss")
        XCTAssertNil(model.activeModal(window: "main", onCover: true))
        XCTAssertNil(model.activeModal(window: "main", onCover: false))
        XCTAssertTrue(model.queuedModals(inWindow: "main").contains { $0.request == .modal(.sshPassphrase(gatewayId: "ssh-cover")) },
                      "cover closing must not drop unanswered SSH prompt")

        // Step 3: cover's `onDismiss` (`screenCoverDidDismiss`) hands the surviving SSH prompt to root.
        model.screenCoverDidDismiss(window: "main")
        XCTAssertFalse(model.groups.screenCoverVisible)
        XCTAssertNil(model.activeModal(window: "main", onCover: true))
        XCTAssertEqual(model.activeModal(window: "main", onCover: false), .sshPassphrase(gatewayId: "ssh-cover"),
                       "root sheet picks up surviving SSH prompt after cover onDismiss")
        model.modalDidAppear(.sshPassphrase(gatewayId: "ssh-cover"), window: "main")
        model.cancelSshPrompt(gatewayId: "ssh-cover")
        model.modalDidDismiss(window: "main")

        // 4. Gateway removal closing BOTH the cover and the cover's mounted active sheet orders child sheet
        // dismissal before cover dismissal, then promotes any surviving gateway's prompt onto root.
        let coverGw = makeSshGateway("g-cover-rm")
        fake.sshOutcomes = [.passphraseRequired(keyId: "key-g-cover-rm")]
        try model.addGateway(coverGw)
        await eventually("g-cover-rm prompt") { self.model.sshPrompts["g-cover-rm"] != nil }
        model.modalDidAppear(.sshPassphrase(gatewayId: "g-cover-rm"), window: "main")
        model.cancelSshPrompt(gatewayId: "g-cover-rm")
        model.modalDidDismiss(window: "main")

        let rmCoverKey = BotScreenKey(gatewayId: "g-cover-rm", profile: "default")
        model.openScreenCover(rmCoverKey, window: "main")
        let rmCover = try XCTUnwrap(model.presentedScreenCover(inWindow: "main"))
        model.screenCoverDidAppear(rmCover, window: "main")

        fake.sshOutcomes = [.passphraseRequired(keyId: "key-g-cover-rm")]
        await model.connect(gatewayId: "g-cover-rm", interactive: true)
        XCTAssertEqual(model.activeModal(window: "main", onCover: true), .sshPassphrase(gatewayId: "g-cover-rm"))
        model.modalDidAppear(.sshPassphrase(gatewayId: "g-cover-rm"), window: "main")

        fake.sshOutcomes = [.hostKeyUnknown(algorithm: "ssh-ed25519", fingerprintSha256: "SHA256:survive")]
        try model.addGateway(makeSshGateway("g-cover-survive"))
        await eventually("g-cover-survive queued") { self.model.sshPrompts["g-cover-survive"] != nil }

        try model.removeGateway(id: "g-cover-rm")
        XCTAssertNil(model.activeModal(window: "main"), "removed gateway's child sheet dismisses first")
        XCTAssertEqual(model.presentedScreenCover(inWindow: "main"), rmCover, "cover waits for child sheet onDismiss before setting presentedScreenCover = nil")
        model.modalDidDismiss(window: "main")
        XCTAssertNil(model.presentedScreenCover(inWindow: "main"), "cover dismisses in child sheet's onDismiss")
        model.screenCoverDidDismiss(window: "main")
        XCTAssertEqual(model.activeModal(window: "main", onCover: false), .sshHostKey(gatewayId: "g-cover-survive", changed: false))
    }

    func testBotScreenCoverReopeningSameBotRejectsLateDisappearanceAndStaleCallbacksInBothOrders() async throws {
        try await connect()
        model.showingChats([], onScreen: nil, window: "main")
        let keyA = BotScreenKey(gatewayId: "g1", profile: "alpha")
        let keyB = BotScreenKey(gatewayId: "g1", profile: "beta")

        // Permutation A: `onDismiss` runs BEFORE the previous cover's `onDisappear`, reopening the SAME bot.
        model.openScreenCover(keyA, window: "main")
        let cover1 = try XCTUnwrap(model.presentedScreenCover(inWindow: "main"))
        model.screenCoverDidAppear(cover1, window: "main")
        model.screenWindowOpened(keyA)
        XCTAssertTrue(model.groups.screenCoverVisible)
        XCTAssertNotNil(model.screens[keyA])

        // Begin dismissing cover1, queue keyB then re-queue keyA (latest cover target wins in the per-window queue).
        model.beginScreenCoverDismissal(window: "main")
        model.openScreenCover(keyB, window: "main")
        model.openScreenCover(keyA, window: "main")
        XCTAssertEqual(model.queuedModals(inWindow: "main").map(\.request), [.screenCover(keyA)])
        XCTAssertNil(model.presentedScreenCover(inWindow: "main"), "queued cover waits for previous cover onDismiss")

        // Previous cover's `onDismiss` fires first -> opens cover2 with a fresh presentation token.
        model.screenCoverDidDismiss(window: "main")
        let cover2 = try XCTUnwrap(model.presentedScreenCover(inWindow: "main"))
        XCTAssertEqual(cover2.key, keyA)
        XCTAssertNotEqual(cover2.id, cover1.id, "reopened cover must have a distinct presentation token")
        XCTAssertTrue(model.queuedModals(inWindow: "main").isEmpty)

        // New cover2 appears before old cover1's `onDisappear` arrives.
        model.screenCoverDidAppear(cover2, window: "main")
        model.screenWindowOpened(keyA)
        XCTAssertTrue(model.groups.screenCoverVisible)
        XCTAssertEqual(model.groups.visibleScreenCoverToken, cover2.id)

        // Late disappearance of cover1 (ref-counted stream close) + stale callbacks for cover1 must NOT
        // cancel cover2, clear `screenCoverVisible`, or tear down cover2's active screen state.
        model.screenWindowClosed(keyA)
        model.screenCoverDidAppear(cover1, window: "main")
        model.screenCoverDidDismiss(window: "main")
        XCTAssertEqual(model.presentedScreenCover(inWindow: "main"), cover2, "late disappearance of previous cover must not cancel reopened same bot")
        XCTAssertTrue(model.groups.screenCoverVisible)
        XCTAssertEqual(model.groups.visibleScreenCoverToken, cover2.id)
        XCTAssertNotNil(model.screens[keyA], "ref-counted viewer must keep reopened screen stream alive")

        // Permutation B: old cover's `onDisappear` runs BEFORE `onDismiss`, reopening the SAME bot.
        model.beginScreenCoverDismissal(window: "main")
        model.openScreenCover(keyA, window: "main")
        XCTAssertEqual(model.queuedModals(inWindow: "main").map(\.request), [.screenCover(keyA)])

        // `onDisappear` (viewer close) runs before `onDismiss`: cover stays marked visible until `onDismiss`.
        model.screenWindowClosed(keyA)
        XCTAssertTrue(model.groups.screenCoverVisible)
        XCTAssertEqual(model.queuedModals(inWindow: "main").map(\.request), [.screenCover(keyA)])

        model.screenCoverDidDismiss(window: "main")
        let cover3 = try XCTUnwrap(model.presentedScreenCover(inWindow: "main"))
        XCTAssertEqual(cover3.key, keyA)
        XCTAssertNotEqual(cover3.id, cover2.id)
        model.screenCoverDidAppear(cover3, window: "main")
        model.screenWindowOpened(keyA)
        XCTAssertTrue(model.groups.screenCoverVisible)
        XCTAssertEqual(model.groups.visibleScreenCoverToken, cover3.id)

        // If a higher-priority prompt arrives while a queued cover waits, the prompt wins at root
        // after onDismiss and the cover WAITS in the queue (never discarded), opening once the prompt finishes.
        model.beginScreenCoverDismissal(window: "main")
        model.openScreenCover(keyB, window: "main")
        fake.sshOutcomes = [.passphraseRequired(keyId: "key-ssh-beats-cover")]
        try model.addGateway(makeSshGateway("ssh-beats-cover"))
        await eventually("ssh-beats-cover prompt") { self.model.sshPrompts["ssh-beats-cover"] != nil }

        model.screenCoverDidDismiss(window: "main")
        XCTAssertNil(model.presentedScreenCover(inWindow: "main"), "queued cover must not open over a waiting root prompt")
        XCTAssertEqual(model.activeModal(window: "main", onCover: false), .sshPassphrase(gatewayId: "ssh-beats-cover"))
        XCTAssertEqual(model.queuedModals(inWindow: "main").map(\.request), [.screenCover(keyB)], "cover waits in queue behind prompt")

        model.cancelSshPrompt(gatewayId: "ssh-beats-cover")
        model.modalDidDismiss(window: "main")
        XCTAssertEqual(model.presentedScreenCover(inWindow: "main")?.key, keyB, "cover opens once higher-priority prompt finishes")
    }

    func testMultiWindowIpadPerWindowModalOwnershipAndTransferOnWindowClose() async throws {
        try await connect()
        let tab1 = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("s1")))
        await eventually("s1 loaded") { self.model.sessions[self.ref("s1")]?.historyLoaded == true }

        // 1. Launch before registration: an SSH prompt arriving before the first RootView registers
        // waits in `pendingRegistrationModals` (not an active `""` modal) and moves into the first
        // window that registers.
        fake.sshOutcomes = [.passphraseRequired(keyId: "key-launch")]
        try model.addGateway(makeSshGateway("ssh-launch"))
        await eventually("ssh-launch prompt") { self.model.sshPrompts["ssh-launch"] != nil }
        XCTAssertNil(model.activeModal(window: ""), "nothing active before a window registers")
        XCTAssertEqual(model.pendingRegistrationModals.map(\.request), [.modal(.sshPassphrase(gatewayId: "ssh-launch"))])

        model.showingChats([tab1], onScreen: tab1, window: "win-a")
        XCTAssertEqual(model.activeModal(window: "win-a"), .sshPassphrase(gatewayId: "ssh-launch"))
        XCTAssertTrue(model.pendingRegistrationModals.isEmpty)

        // 2. Navigating in win-b does NOT steal or dismiss win-a's visible SSH prompt.
        let tab2 = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("s2")))
        await eventually("s2 loaded") { self.model.sessions[self.ref("s2")]?.historyLoaded == true }
        model.showingChats([tab2], onScreen: tab2, window: "win-b")
        XCTAssertEqual(model.activeModal(window: "win-a"), .sshPassphrase(gatewayId: "ssh-launch"), "visible SSH prompt stays pinned in win-a")
        XCTAssertNil(model.activeModal(window: "win-b"))

        // 3. Independent per-window secure-input prompts: win-b gets s2's prompt without interfering with win-a.
        model.apply(.session(ref("s2"), .sudoRequested(prompt: SudoPrompt(
            requestId: "sudo-win-b", command: "whoami", replayed: false
        ))))
        model.apply(.session(ref("s1"), .sudoRequested(prompt: SudoPrompt(
            requestId: "sudo-win-a", command: "id", replayed: false
        ))))
        XCTAssertEqual(model.activeModal(window: "win-a"), .sshPassphrase(gatewayId: "ssh-launch"), "win-a keeps its active SSH prompt")
        if case .secureInput(let reqB) = model.activeModal(window: "win-b") {
            XCTAssertEqual(reqB.requestId, "sudo-win-b")
        } else {
            XCTFail("win-b should independently present s2's secure input")
        }

        // Dismissing win-a's mounted SSH prompt advances win-a to s1's queued secure input without affecting win-b.
        model.modalDidAppear(.sshPassphrase(gatewayId: "ssh-launch"), window: "win-a")
        model.cancelSshPrompt(gatewayId: "ssh-launch")
        XCTAssertNil(model.activeModal(window: "win-a"))
        if case .secureInput(let reqB) = model.activeModal(window: "win-b") {
            XCTAssertEqual(reqB.requestId, "sudo-win-b")
        } else {
            XCTFail("win-a dismissal must not disturb win-b")
        }
        model.modalDidDismiss(window: "win-a")
        if case .secureInput(let reqA) = model.activeModal(window: "win-a") {
            XCTAssertEqual(reqA.requestId, "sudo-win-a")
        } else {
            XCTFail("win-a onDismiss should advance to s1's queued secure input")
        }

        // Clean up both secure inputs -> last-activated window is win-b.
        model.apply(.session(ref("s1"), .promptSettled(promptId: "sudo-win-a")))
        model.apply(.session(ref("s2"), .promptSettled(promptId: "sudo-win-b")))
        model.modalDidDismiss(window: "win-a")
        model.modalDidDismiss(window: "win-b")
        XCTAssertEqual(model.activeModalWindowId, "win-b")

        // 4. Visible FileViewerSheet in win-a stays pinned in win-a even when win-b also holds tab1.
        model.showingChats([tab1], onScreen: tab1, window: "win-a")
        await model.openFile(model.target(ref("s1"), profile: "default", title: nil), path: "/tmp/shared.txt")
        guard case .openFile(let file)? = model.activeModal(window: "win-a") else {
            return XCTFail("expected FileViewerSheet active in win-a")
        }
        model.showingChats([tab1], onScreen: tab1, window: "win-b")
        if case .openFile(let pinned) = model.activeModal(window: "win-a") {
            XCTAssertEqual(pinned.id, file.id)
        } else {
            XCTFail("FileViewerSheet must stay pinned in win-a")
        }
        XCTAssertNil(model.activeModal(window: "win-b"))
        model.closeOpenFile()
        model.modalDidDismiss(window: "win-a")

        // 5. Closing the window that holds an active global SSH prompt transfers it cleanly to the surviving window
        // (or queues it behind the surviving window's active modal so nothing is dropped).
        fake.sshOutcomes = [.passphraseRequired(keyId: "key-transfer")]
        try model.addGateway(makeSshGateway("ssh-transfer"))
        await eventually("ssh-transfer prompt") { self.model.sshPrompts["ssh-transfer"] != nil }
        XCTAssertEqual(model.activeModal(window: "win-b"), .sshPassphrase(gatewayId: "ssh-transfer"))

        // Put a gateway editor in win-a, then close win-b: ssh-transfer queues behind win-a's editor and pops on onDismiss.
        model.presentGatewayEditor(.new, inWindow: "win-a")
        XCTAssertEqual(model.activeModal(window: "win-a"), .gatewayEditor(.new))
        model.windowClosed("win-b")
        XCTAssertEqual(model.activeModal(window: "win-a"), .gatewayEditor(.new), "win-a's visible editor stays mounted")
        model.dismissActiveModal(window: "win-a")
        model.modalDidDismiss(window: "win-a")
        XCTAssertEqual(model.activeModal(window: "win-a"), .sshPassphrase(gatewayId: "ssh-transfer"), "closing win-b transferred global SSH prompt to win-a")
        model.cancelSshPrompt(gatewayId: "ssh-transfer")
        model.modalDidDismiss(window: "win-a")

        // 6. Closing a window that held BOTH an active global prompt and a queued global prompt
        // immediately promotes the highest-priority global prompt onto an IDLE surviving window.
        model.showingChats([tab1], onScreen: tab1, window: "win-d")
        fake.sshOutcomes = [.passphraseRequired(keyId: "key-d1")]
        try model.addGateway(makeSshGateway("ssh-d1"))
        await eventually("ssh-d1 active in win-d") { self.model.sshPrompts["ssh-d1"] != nil }
        fake.sshOutcomes = [.hostKeyChanged(algorithm: "ssh-ed25519", fingerprintSha256: "SHA256:d2")]
        try model.addGateway(makeSshGateway("ssh-d2"))
        await eventually("ssh-d2 queued") { self.model.sshPrompts["ssh-d2"] != nil }
        XCTAssertEqual(model.activeModal(window: "win-d"), .sshPassphrase(gatewayId: "ssh-d1"))
        XCTAssertNil(model.activeModal(window: "win-a"))

        model.windowClosed("win-d")
        XCTAssertEqual(model.activeModal(window: "win-a"), .sshHostKey(gatewayId: "ssh-d2", changed: true), "idle surviving window promotes highest-priority global prompt immediately when owner closes")
        model.cancelSshPrompt(gatewayId: "ssh-d2")
        model.modalDidDismiss(window: "win-a")
        XCTAssertEqual(model.activeModal(window: "win-a"), .sshPassphrase(gatewayId: "ssh-d1"))
        model.cancelSshPrompt(gatewayId: "ssh-d1")
        model.modalDidDismiss(window: "win-a")

        // 7. Bot Screen cover in win-a only switches win-a to `onCover: true`; win-c's root sheet stays independent.
        let tab3 = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("s2")))
        await eventually("s2 reloaded for win-c") { self.model.sessions[self.ref("s2")]?.historyLoaded == true }
        model.showingChats([tab3], onScreen: tab3, window: "win-c")
        let key = BotScreenKey(gatewayId: "g1", profile: "default")
        model.openScreenCover(key, window: "win-a")
        let coverA = try XCTUnwrap(model.presentedScreenCover(inWindow: "win-a"))
        XCTAssertNil(model.presentedScreenCover(inWindow: "win-c"))
        model.screenCoverDidAppear(coverA, window: "win-a")
        model.apply(.session(ref("s2"), .sudoRequested(prompt: SudoPrompt(
            requestId: "sudo-win-c-root", command: "ls", replayed: false
        ))))
        if case .secureInput(let reqC) = model.activeModal(window: "win-c", onCover: false) {
            XCTAssertEqual(reqC.requestId, "sudo-win-c-root")
        } else {
            XCTFail("cover in win-a must not block root sheet in win-c")
        }
    }

    // MARK: - Round-8 Review Reproductions (Per-Window Queues, Dismissal Fence, Cover Ordering)

    /// Reproduction of codex 1 & agy 1 (case 1 & case 2):
    /// - Navigating in `win-b` while `win-a` holds an editor + queued SSH prompt must NOT strand the
    ///   SSH prompt or wedge `win-b`.
    /// - Opening a Bot Screen cover in `win-b` while `win-a` holds an editor + queued SSH prompt
    ///   must NOT steal ownership or strand the SSH prompt in `win-a`.
    func testPerWindowQueueNavigationAndSecondWindowCoverNeverStrandQueuedSshPrompt() async throws {
        try await connect()
        let tab1 = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("s1")))
        let tab2 = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("s2")))
        await eventually("s1 & s2 loaded") {
            self.model.sessions[self.ref("s1")]?.historyLoaded == true
                && self.model.sessions[self.ref("s2")]?.historyLoaded == true
        }

        // Case 1 (codex 1 / agy 1A): win-a active editor -> SSH queues in win-a -> win-b navigates.
        model.showingChats([tab1], onScreen: tab1, window: "win-a")
        model.presentGatewayEditor(.new, inWindow: "win-a")
        XCTAssertEqual(model.activeModal(window: "win-a"), .gatewayEditor(.new))

        fake.sshOutcomes = [.passphraseRequired(keyId: "key-nav-1")]
        try model.addGateway(makeSshGateway("ssh-nav-1"))
        await eventually("ssh-nav-1 queued in win-a") { self.model.sshPrompts["ssh-nav-1"] != nil }
        XCTAssertEqual(model.queuedModals(inWindow: "win-a").map(\.request), [.modal(.sshPassphrase(gatewayId: "ssh-nav-1"))])

        // Navigating in win-b updates MRU window for NEW globals, but never moves win-a's queued SSH.
        model.showingChats([tab2], onScreen: tab2, window: "win-b")
        XCTAssertEqual(model.queuedModals(inWindow: "win-a").map(\.request), [.modal(.sshPassphrase(gatewayId: "ssh-nav-1"))])
        XCTAssertTrue(model.queuedModals(inWindow: "win-b").isEmpty)

        // win-b can still present its own editor independently without being wedged.
        model.presentGatewayEditor(.edit(gatewayId: "g1"), inWindow: "win-b")
        XCTAssertEqual(model.activeModal(window: "win-b"), .gatewayEditor(.edit(gatewayId: "g1")))

        // Dismissing win-a's mounted editor advances win-a directly to ssh-nav-1.
        model.modalDidAppear(.gatewayEditor(.new), window: "win-a")
        model.dismissActiveModal(window: "win-a")
        XCTAssertNil(model.activeModal(window: "win-a"))
        model.modalDidDismiss(window: "win-a")
        XCTAssertEqual(model.activeModal(window: "win-a"), .sshPassphrase(gatewayId: "ssh-nav-1"),
                       "SSH prompt stays in win-a's queue and pops on win-a's onDismiss")

        model.cancelSshPrompt(gatewayId: "ssh-nav-1")
        model.modalDidDismiss(window: "win-a")
        model.dismissActiveModal(window: "win-b")
        model.modalDidDismiss(window: "win-b")

        // Case 2 (agy 1B): win-a active editor + queued SSH -> win-b opens Bot Screen cover.
        model.windowActivated("win-a")
        model.presentGatewayEditor(.new, inWindow: "win-a")
        fake.sshOutcomes = [.hostKeyUnknown(algorithm: "ssh-ed25519", fingerprintSha256: "SHA256:cover-b")]
        try model.addGateway(makeSshGateway("ssh-cover-b"))
        await eventually("ssh-cover-b queued in win-a") { self.model.sshPrompts["ssh-cover-b"] != nil }

        let botKey = BotScreenKey(gatewayId: "g1", profile: "default")
        model.openScreenCover(botKey, window: "win-b")
        let coverB = try XCTUnwrap(model.presentedScreenCover(inWindow: "win-b"))
        model.screenCoverDidAppear(coverB, window: "win-b")

        model.dismissActiveModal(window: "win-a")
        model.modalDidDismiss(window: "win-a")
        XCTAssertEqual(model.activeModal(window: "win-a"), .sshHostKey(gatewayId: "ssh-cover-b", changed: false),
                       "opening Bot Screen in win-b must not strand win-a's queued SSH prompt")
        XCTAssertNil(model.activeModal(window: "win-b", onCover: true))
    }

    /// Reproduction of agy 1 (case 3): prompts arriving while a Bot Screen cover is mounting
    /// (`presentedScreenCover != nil && !screenCoverVisible`) stay queued instead of entering
    /// `active`, so prompt 1 settling before `screenCoverDidAppear` never strands prompt 2.
    func testCoverMountingQueuesPromptsSoSettlingFirstBeforeAppearNeverStrandsSecond() async throws {
        try await connect()
        let tab1 = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("s1")))
        await eventually("s1 loaded") { self.model.sessions[self.ref("s1")]?.historyLoaded == true }
        model.showingChats([tab1], onScreen: nil, window: "main")

        let key = BotScreenKey(gatewayId: "g1", profile: "default")
        model.openScreenCover(key, window: "main")
        let cover = try XCTUnwrap(model.presentedScreenCover(inWindow: "main"))
        XCTAssertFalse(model.isScreenCoverVisible(inWindow: "main"))

        // Prompt 1 and Prompt 2 arrive before `screenCoverDidAppear`.
        model.apply(.session(ref("s1"), .sudoRequested(prompt: SudoPrompt(
            requestId: "mount-1", command: "id", replayed: false
        ))))
        model.apply(.session(ref("s1"), .secretRequested(prompt: SecretPrompt(
            requestId: "mount-2", envVar: "TOKEN", prompt: "Token", replayed: false
        ))))
        XCTAssertNil(model.activeModal(window: "main"), "prompts wait in queue while cover is mounting")
        XCTAssertNil(model.activeModal(window: "main", onCover: false))
        XCTAssertNil(model.activeModal(window: "main", onCover: true))
        XCTAssertFalse(model.isDismissingModal(inWindow: "main"))
        XCTAssertEqual(model.queuedModals(inWindow: "main").count, 2)

        // Prompt 1 settles BEFORE `screenCoverDidAppear` — no sheet ever mounted, so `dismissing` stays false.
        model.apply(.session(ref("s1"), .promptSettled(promptId: "mount-1")))
        XCTAssertFalse(model.isDismissingModal(inWindow: "main"))
        XCTAssertEqual(model.queuedModals(inWindow: "main").count, 1)

        // Cover finishes mounting -> Prompt 2 immediately presents on top of the cover.
        model.screenCoverDidAppear(cover, window: "main")
        if case .secureInput(let req) = model.activeModal(window: "main", onCover: true) {
            XCTAssertEqual(req.requestId, "mount-2")
        } else {
            XCTFail("prompt 2 must promote immediately onto the cover when screenCoverDidAppear runs")
        }
    }

    /// Reproduction of agy 1 (case 4) & claude 3: launch before first `RootView.onAppear`.
    /// Multiple prompts arrive before any window registers; clearing the first never wedges the
    /// second, and registering a window that already holds a modal moves all pending launch prompts
    /// into its queue in order without dropping any.
    func testLaunchBeforeRegistrationPreservesOrderWithoutStrandingOrDropping() async throws {
        try await connect()

        // Part A: Prompt 1 & Prompt 2 arrive before any window registers; Prompt 1 cancels first.
        fake.sshOutcomes = [.passphraseRequired(keyId: "key-pre-1")]
        try model.addGateway(makeSshGateway("pre-1"))
        await eventually("pre-1") { self.model.sshPrompts["pre-1"] != nil }

        fake.sshOutcomes = [.passphraseRequired(keyId: "key-pre-2")]
        try model.addGateway(makeSshGateway("pre-2"))
        await eventually("pre-2") { self.model.sshPrompts["pre-2"] != nil }

        XCTAssertNil(model.activeModal(window: ""))
        XCTAssertEqual(model.pendingRegistrationModals.map(\.request.id), ["ssh-pre-1", "ssh-pre-2"])

        model.cancelSshPrompt(gatewayId: "pre-1")
        XCTAssertEqual(model.pendingRegistrationModals.map(\.request.id), ["ssh-pre-2"])

        model.showingChats([], onScreen: nil, window: "win-a")
        XCTAssertEqual(model.activeModal(window: "win-a"), .sshPassphrase(gatewayId: "pre-2"),
                       "surviving pre-registration prompt promotes immediately on first window registration")
        XCTAssertTrue(model.pendingRegistrationModals.isEmpty)

        model.cancelSshPrompt(gatewayId: "pre-2")
        model.modalDidDismiss(window: "win-a")

        // Part B (claude 3): All windows close -> prompts queue in `pendingRegistrationModals` ->
        // new window already holds a window-scoped editor when it registers -> launch prompts are
        // queued in order behind it, NEVER dropped.
        model.windowClosed("win-a")
        XCTAssertTrue(model.windowActivationOrder.isEmpty)

        fake.sshOutcomes = [.passphraseRequired(keyId: "key-order-1")]
        try model.addGateway(makeSshGateway("order-1"))
        await eventually("order-1") { self.model.sshPrompts["order-1"] != nil }

        fake.sshOutcomes = [.passphraseRequired(keyId: "key-order-2")]
        try model.addGateway(makeSshGateway("order-2"))
        await eventually("order-2") { self.model.sshPrompts["order-2"] != nil }

        model.presentGatewayEditor(.new, inWindow: "win-b")
        XCTAssertEqual(model.activeModal(window: "win-b"), .gatewayEditor(.new))

        model.showingChats([], onScreen: nil, window: "win-b")
        XCTAssertTrue(model.pendingRegistrationModals.isEmpty)
        XCTAssertEqual(model.activeModal(window: "win-b"), .gatewayEditor(.new))
        XCTAssertEqual(model.queuedModals(inWindow: "win-b").map(\.request.id), ["ssh-order-1", "ssh-order-2"],
                       "pre-registration modals must move into the registering window's queue in order, never dropped")

        model.dismissActiveModal(window: "win-b")
        model.modalDidDismiss(window: "win-b")
        XCTAssertEqual(model.activeModal(window: "win-b"), .sshPassphrase(gatewayId: "order-1"))
        model.cancelSshPrompt(gatewayId: "order-1")
        model.modalDidDismiss(window: "win-b")
        XCTAssertEqual(model.activeModal(window: "win-b"), .sshPassphrase(gatewayId: "order-2"))
    }

    /// Reproduction of agy 1 (case 5): shared session across iPad windows and non-MRU surviving
    /// window on `windowClosed`.
    func testSharedSessionAcrossWindowsAndWindowCloseToNonMruSurvivingWindow() async throws {
        try await connect()
        let tab1 = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("s1")))
        let tab2 = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("s2")))
        await eventually("s1 & s2 loaded") {
            self.model.sessions[self.ref("s1")]?.historyLoaded == true
                && self.model.sessions[self.ref("s2")]?.historyLoaded == true
        }

        // win-a shows s1 with an active editor and queued secureInput for s1.
        model.showingChats([tab1], onScreen: tab1, window: "win-a")
        model.presentGatewayEditor(.new, inWindow: "win-a")
        model.apply(.session(ref("s1"), .sudoRequested(prompt: SudoPrompt(
            requestId: "shared-sudo", command: "id", replayed: false
        ))))
        XCTAssertEqual(model.queuedModals(inWindow: "win-a").map(\.request.id), ["secure-shared-sudo"])

        // Idle win-b navigates to s1 -> win-b's own Edit Gateway must open immediately (never blocked by win-a).
        model.showingChats([tab1], onScreen: tab1, window: "win-b")
        model.presentGatewayEditor(.edit(gatewayId: "g1"), inWindow: "win-b")
        XCTAssertEqual(model.activeModal(window: "win-b"), .gatewayEditor(.edit(gatewayId: "g1")),
                       "win-b must not be blocked by win-a's queued secureInput for shared session s1")
        model.dismissActiveModal(window: "win-b")
        model.modalDidDismiss(window: "win-b")
        XCTAssertNil(model.activeModal(window: "win-b"))

        // win-c is now MRU and busy with an editor (showing s2, not s1).
        model.showingChats([tab2], onScreen: tab2, window: "win-c")
        model.presentGatewayEditor(.new, inWindow: "win-c")
        XCTAssertEqual(model.activeModalWindowId, "win-c")

        // Closing win-a transfers s1's secureInput to idle win-b (which shows s1) and promotes it
        // immediately, even though MRU win-c is busy!
        model.windowClosed("win-a")
        if case .secureInput(let req) = model.activeModal(window: "win-b") {
            XCTAssertEqual(req.requestId, "shared-sudo")
        } else {
            XCTFail("s1's secureInput must promote immediately onto idle win-b when win-a closes")
        }
        XCTAssertEqual(model.activeModal(window: "win-c"), .gatewayEditor(.new))
    }

    /// Reproduction of agy 2 (2A & 2B) & claude 1: in-flight dismissal fence prevents mid-dismissal
    /// `A -> nil -> B` sheet replacement and prevents `.fullScreenCover` colliding with a dismissing
    /// root sheet when the queue was empty at dismissal time.
    func testDismissalFenceBlocksMidDismissalSheetAndCoverCollisionsWhenQueueIsEmpty() async throws {
        try await connect()
        model.showingChats([], onScreen: nil, window: "main")

        // 2A (claude 1 / agy 2A): GatewayEditorView.save() adds an SSH gateway and dismisses with
        // an empty queue. SSH host-key prompt arrives before `modalDidDismiss` -> MUST wait.
        model.presentGatewayEditor(.new, inWindow: "main")
        XCTAssertEqual(model.activeModal(window: "main"), .gatewayEditor(.new))

        fake.sshOutcomes = [.hostKeyUnknown(algorithm: "ssh-ed25519", fingerprintSha256: "SHA256:mid")]
        try model.addGateway(makeSshGateway("ssh-mid"))
        // User dismisses GatewayEditorView right after addGateway (before SSH connect finishes).
        model.dismissActiveModalByUser(window: "main", onCover: false)
        XCTAssertNil(model.activeModal(window: "main"))
        XCTAssertTrue(model.isDismissingModal(inWindow: "main"), "dismissal fence must stay raised until onDismiss")

        await eventually("ssh-mid prompt arrived during dismissal animation") { self.model.sshPrompts["ssh-mid"] != nil }
        XCTAssertNil(model.activeModal(window: "main"),
                     "must NOT mutate A -> nil -> B before previous sheet's onDismiss")
        XCTAssertEqual(model.queuedModals(inWindow: "main").map(\.request.id), ["ssh-ssh-mid"])

        // Previous sheet's onDismiss clears the fence and presents the SSH prompt cleanly.
        model.modalDidDismiss(window: "main")
        XCTAssertFalse(model.isDismissingModal(inWindow: "main"))
        XCTAssertEqual(model.activeModal(window: "main"), .sshHostKey(gatewayId: "ssh-mid", changed: false))
        model.cancelSshPrompt(gatewayId: "ssh-mid")
        model.modalDidDismiss(window: "main")

        // 2B (agy 2B): Dismissing a root sheet with an empty queue -> `openScreenCover` arrives
        // before `modalDidDismiss` -> cover MUST wait in queue, never collide with dismissing sheet.
        model.presentGatewayEditor(.new, inWindow: "main")
        model.dismissActiveModalByUser(window: "main", onCover: false)
        XCTAssertTrue(model.isDismissingModal(inWindow: "main"))

        let key = BotScreenKey(gatewayId: "g1", profile: "default")
        model.openScreenCover(key, window: "main")
        XCTAssertNil(model.presentedScreenCover(inWindow: "main"),
                     "fullScreenCover must wait behind dismissing root sheet until modalDidDismiss")
        XCTAssertEqual(model.queuedModals(inWindow: "main").map(\.request), [.screenCover(key)])

        model.modalDidDismiss(window: "main")
        XCTAssertEqual(model.presentedScreenCover(inWindow: "main")?.key, key,
                       "cover opens cleanly once root sheet finishes dismissing")
    }

    /// Reproduction of codex 2, claude 2, and agy 3 (1, 2, 3):
    /// - Add Gateway and Edit Gateway work independently in multiple windows (no cross-window dedup).
    /// - Project sheets requested in `win-b` open in `win-b` even while `win-a` shows Bot Screen.
    /// - Closing `win-a` while it hosts a cover does not disturb or strand `win-b`'s cover, and
    ///   closing the MRU window transfers its active/queued global requests to the MRU surviving window.
    func testMultiWindowIndependentGatewayEditorsProjectSheetsAndMruWindowCloseTransfer() async throws {
        try await connect()
        model.showingChats([], onScreen: nil, window: "win-a")
        model.showingChats([], onScreen: nil, window: "win-b")

        // 1. Codex 2 / Claude 2 / Agy 3(1): Simultaneous Add Gateway in win-a and win-b.
        model.presentGatewayEditor(.new, inWindow: "win-a")
        model.presentGatewayEditor(.new, inWindow: "win-b")
        XCTAssertEqual(model.activeModal(window: "win-a"), .gatewayEditor(.new))
        XCTAssertEqual(model.activeModal(window: "win-b"), .gatewayEditor(.new),
                       "window-scoped Add Gateway must not deduplicate across windows")

        // Duplicate request for the same window's own active id is a no-op (no queue entry added).
        model.presentGatewayEditor(.new, inWindow: "win-a")
        XCTAssertTrue(model.queuedModals(inWindow: "win-a").isEmpty)

        model.dismissActiveModal(window: "win-a")
        model.modalDidDismiss(window: "win-a")
        model.dismissActiveModal(window: "win-b")
        model.modalDidDismiss(window: "win-b")

        // Simultaneous Edit Gateway for the same gateway in two windows also works independently.
        model.presentGatewayEditor(.edit(gatewayId: "g1"), inWindow: "win-a")
        model.presentGatewayEditor(.edit(gatewayId: "g1"), inWindow: "win-b")
        XCTAssertEqual(model.activeModal(window: "win-a"), .gatewayEditor(.edit(gatewayId: "g1")))
        XCTAssertEqual(model.activeModal(window: "win-b"), .gatewayEditor(.edit(gatewayId: "g1")))
        model.dismissActiveModal(window: "win-a")
        model.modalDidDismiss(window: "win-a")
        model.dismissActiveModal(window: "win-b")
        model.modalDidDismiss(window: "win-b")

        // 2. Agy 3(2): win-a shows Bot Screen cover; win-b requests project sheet -> opens in win-b!
        let keyA = BotScreenKey(gatewayId: "g1", profile: "alpha")
        let keyB = BotScreenKey(gatewayId: "g1", profile: "beta")
        model.openScreenCover(keyA, window: "win-a")
        let coverA = try XCTUnwrap(model.presentedScreenCover(inWindow: "win-a"))
        model.screenCoverDidAppear(coverA, window: "win-a")

        let scope = ProfileScope(gatewayId: "g1", profile: "default")
        let projReq = ProjectEditorRequest.create(scope)
        model.requestProjectEditor(projReq, inWindow: "win-b")
        XCTAssertEqual(model.activeModal(window: "win-b"), .projectEditor(projReq),
                       "project sheet requested in win-b must present in win-b, not on win-a's Bot Screen cover")
        XCTAssertNil(model.activeModal(window: "win-a", onCover: true))
        model.dismissActiveModal(window: "win-b")
        model.modalDidDismiss(window: "win-b")

        // 3. Agy 3(3) & MRU window-close transfer: win-b opens its own cover; win-c registers as
        // MRU and collects active-but-unshown (cover mounting) + queued SSH prompts; closing win-c
        // transfers them in order to MRU surviving window win-b (not win-a), and closing win-a does
        // not disrupt win-b's cover.
        model.openScreenCover(keyB, window: "win-b")
        let coverB = try XCTUnwrap(model.presentedScreenCover(inWindow: "win-b"))
        model.screenCoverDidAppear(coverB, window: "win-b")

        model.showingChats([], onScreen: nil, window: "win-c")
        // Cover mounting in win-c keeps prompts unshown in win-c's queue.
        model.openScreenCover(keyA, window: "win-c")
        fake.sshOutcomes = [.passphraseRequired(keyId: "key-mru-1")]
        try model.addGateway(makeSshGateway("mru-1"))
        await eventually("mru-1 in win-c") { self.model.sshPrompts["mru-1"] != nil }
        fake.sshOutcomes = [.passphraseRequired(keyId: "key-mru-2")]
        try model.addGateway(makeSshGateway("mru-2"))
        await eventually("mru-2 in win-c") { self.model.sshPrompts["mru-2"] != nil }
        XCTAssertEqual(model.queuedModals(inWindow: "win-c").map(\.request.id), ["ssh-mru-1", "ssh-mru-2"])

        // Closing win-a (which hosted coverA) leaves win-b's coverB completely intact.
        model.windowClosed("win-a")
        XCTAssertEqual(model.presentedScreenCover(inWindow: "win-b"), coverB)

        // Add win-d earlier than win-b? Here surviving order is [win-b], add win-e then reactivate win-b
        // so MRU surviving after win-c closes is explicitly win-b (not alphabetical win-e).
        model.showingChats([], onScreen: nil, window: "win-e")
        model.windowActivated("win-b")
        model.windowActivated("win-c")
        // MRU order: [win-e, win-b, win-c]. Closing win-c transfers [mru-1, mru-2] in order to win-b!
        model.windowClosed("win-c")
        XCTAssertEqual(model.activeModal(window: "win-b", onCover: true), .sshPassphrase(gatewayId: "mru-1"),
                       "closing win-c must move its unshown prompts in order to MRU surviving window win-b")
        XCTAssertEqual(model.queuedModals(inWindow: "win-b").map(\.request.id), ["ssh-mru-2"])
        XCTAssertNil(model.activeModal(window: "win-e"))

        model.cancelSshPrompt(gatewayId: "mru-1")
        model.modalDidDismiss(window: "win-b")
        XCTAssertEqual(model.activeModal(window: "win-b", onCover: true), .sshPassphrase(gatewayId: "mru-2"))
    }

    /// Reproduction of codex 3: a queued Bot Screen cover request waiting behind a higher-priority
    /// project sheet or editor is NEVER discarded — it waits in the same per-window queue and opens
    /// as soon as the editor finishes dismissing.
    func testCoverRequestWaitsBehindProjectAndEditorWithoutBeingDiscarded() async throws {
        try await connect()
        model.showingChats([], onScreen: nil, window: "main")
        let keyA = BotScreenKey(gatewayId: "g1", profile: "alpha")
        let keyB = BotScreenKey(gatewayId: "g1", profile: "beta")
        let scope = ProfileScope(gatewayId: "g1", profile: "default")

        // Open cover A, then begin dismissing cover A.
        model.openScreenCover(keyA, window: "main")
        let coverA = try XCTUnwrap(model.presentedScreenCover(inWindow: "main"))
        model.screenCoverDidAppear(coverA, window: "main")
        model.beginScreenCoverDismissal(window: "main")

        // Queue cover B, a gateway editor, and a project editor before cover A finishes dismissing.
        model.openScreenCover(keyB, window: "main")
        model.presentGatewayEditor(.new, inWindow: "main")
        let proj = ProjectEditorRequest.create(scope)
        model.projectEditor = proj

        // Cover A finishes dismissing -> priority order: project (4) > editor (5) > cover (6).
        model.screenCoverDidDismiss(window: "main")
        XCTAssertEqual(model.activeModal(window: "main", onCover: false), .projectEditor(proj),
                       "project sheet outranks editor and cover")
        XCTAssertNil(model.presentedScreenCover(inWindow: "main"))
        XCTAssertTrue(model.queuedModals(inWindow: "main").contains { $0.request == .screenCover(keyB) },
                      "cover request must remain in queue when project sheet wins priority")

        // Dismiss mounted project sheet -> gateway editor wins ahead of cover B.
        model.modalDidAppear(.projectEditor(proj), window: "main")
        model.dismissActiveModal(window: "main")
        model.modalDidDismiss(window: "main")
        XCTAssertEqual(model.activeModal(window: "main", onCover: false), .gatewayEditor(.new),
                       "editor outranks cover")
        XCTAssertNil(model.presentedScreenCover(inWindow: "main"))
        XCTAssertTrue(model.queuedModals(inWindow: "main").contains { $0.request == .screenCover(keyB) },
                      "cover request must remain in queue when editor wins priority")

        // Dismiss mounted gateway editor -> cover B FINALLY opens!
        model.modalDidAppear(.gatewayEditor(.new), window: "main")
        model.dismissActiveModal(window: "main")
        XCTAssertNil(model.presentedScreenCover(inWindow: "main"), "cover waits for editor onDismiss")
        model.modalDidDismiss(window: "main")
        XCTAssertEqual(model.presentedScreenCover(inWindow: "main")?.key, keyB,
                       "queued cover opens cleanly once higher-priority project/editor sheets finish")
        XCTAssertTrue(model.queuedModals(inWindow: "main").isEmpty)
    }

    /// Additional coverage for Rule 2 & Rule 3 edge cases:
    /// - Re-requesting the same modal ID while `dismissing == true` queues and opens on `modalDidDismiss`.
    /// - Re-enqueuing an item already in a window's queue when that window is idle promotes immediately
    ///   (never early-returns on "already pending" without promoting).
    /// - Switching Bot Screen cover A -> cover B while an unanswered SSH prompt is active on cover A
    ///   dismisses the child sheet first, then cover A in its `onDismiss`, presents the unanswered SSH
    ///   prompt on root while cover B waits in the queue, and opens cover B once SSH finishes.
    /// - `projectFolders` and `repoReview` requested from `win-b` while `win-a` shows Bot Screen
    ///   open in `win-b` (both via explicit `inWindow:` and via `windowActivated`).
    func testModalQueueReenqueuePromotionSameIdMidDismissalCoverSwitchAndProjectSheetsInSecondWindow() async throws {
        try await connect()
        model.showingChats([], onScreen: nil, window: "win-a")
        model.showingChats([], onScreen: nil, window: "win-b")

        // 1. Re-requesting the same modal ID while dismissing queues cleanly and pops on onDismiss.
        model.presentGatewayEditor(.new, inWindow: "win-a")
        model.dismissActiveModalByUser(window: "win-a", onCover: false)
        XCTAssertTrue(model.isDismissingModal(inWindow: "win-a"))
        model.presentGatewayEditor(.new, inWindow: "win-a")
        XCTAssertNil(model.activeModal(window: "win-a"), "must wait for dismissal fence even for same modal ID")
        XCTAssertEqual(model.queuedModals(inWindow: "win-a").map(\.request.id), ["gateway-editor-new"])
        model.modalDidDismiss(window: "win-a")
        XCTAssertEqual(model.activeModal(window: "win-a"), .gatewayEditor(.new))
        model.dismissActiveModal(window: "win-a")
        model.modalDidDismiss(window: "win-a")

        // 2. Re-enqueuing an item already sitting in an idle window's queue promotes immediately
        // (no early return on "already pending" without promoting).
        model.windowModals["win-a"]?.queue.append(
            QueuedWindowModal(request: .modal(.gatewayEditor(.new)), sequence: 999)
        )
        XCTAssertNil(model.activeModal(window: "win-a"))
        model.presentGatewayEditor(.new, inWindow: "win-a")
        XCTAssertEqual(model.activeModal(window: "win-a"), .gatewayEditor(.new),
                       "enqueuing when idle must promote even if the modal ID was already in the queue")
        XCTAssertTrue(model.queuedModals(inWindow: "win-a").isEmpty)
        model.dismissActiveModal(window: "win-a")
        model.modalDidDismiss(window: "win-a")

        // 3. Switching cover A -> cover B while an unanswered SSH prompt is active on cover A:
        // child sheet dismisses first -> cover A dismisses in child onDismiss -> SSH presents on
        // root while cover B waits in queue -> cover B opens after SSH finishes.
        let keyA = BotScreenKey(gatewayId: "g1", profile: "alpha")
        let keyB = BotScreenKey(gatewayId: "g1", profile: "beta")
        model.windowActivated("win-a")
        model.openScreenCover(keyA, window: "win-a")
        let coverA = try XCTUnwrap(model.presentedScreenCover(inWindow: "win-a"))
        model.screenCoverDidAppear(coverA, window: "win-a")

        fake.sshOutcomes = [.passphraseRequired(keyId: "key-switch-cover")]
        try model.addGateway(makeSshGateway("ssh-switch-cover"))
        await eventually("ssh-switch-cover active on coverA") { self.model.sshPrompts["ssh-switch-cover"] != nil }
        XCTAssertEqual(model.activeModal(window: "win-a", onCover: true), .sshPassphrase(gatewayId: "ssh-switch-cover"))
        model.modalDidAppear(.sshPassphrase(gatewayId: "ssh-switch-cover"), window: "win-a")

        model.openScreenCover(keyB, window: "win-a")
        // Transaction 1: child sheet dismisses first; coverA stays non-nil; coverB is queued.
        XCTAssertNil(model.activeModal(window: "win-a", onCover: true))
        XCTAssertEqual(model.presentedScreenCover(inWindow: "win-a"), coverA)
        XCTAssertTrue(model.queuedModals(inWindow: "win-a").contains { $0.request == .screenCover(keyB) })

        // Transaction 2: child sheet onDismiss now dismisses coverA (no sheet bound while cover closes).
        model.modalDidDismiss(window: "win-a")
        XCTAssertNil(model.presentedScreenCover(inWindow: "win-a"))
        XCTAssertNil(model.activeModal(window: "win-a"))

        // Transaction 3: coverA onDismiss presents unanswered SSH at root; coverB still waits in queue!
        model.screenCoverDidDismiss(window: "win-a")
        XCTAssertEqual(model.activeModal(window: "win-a", onCover: false), .sshPassphrase(gatewayId: "ssh-switch-cover"))
        XCTAssertNil(model.presentedScreenCover(inWindow: "win-a"))
        XCTAssertEqual(model.queuedModals(inWindow: "win-a").map(\.request), [.screenCover(keyB)])

        // Answering/cancelling SSH + onDismiss finally opens coverB!
        model.cancelSshPrompt(gatewayId: "ssh-switch-cover")
        model.modalDidDismiss(window: "win-a")
        let coverB = try XCTUnwrap(model.presentedScreenCover(inWindow: "win-a"))
        XCTAssertEqual(coverB.key, keyB)
        model.screenCoverDidAppear(coverB, window: "win-a")

        // 4. Agy 3(2): While win-a shows coverB, `projectFolders` and `repoReview` requested from
        // win-b (both with explicit `inWindow:` and via `windowActivated`) present in win-b, never win-a.
        let scope = ProfileScope(gatewayId: "g1", profile: "default")
        let folders = ProjectFoldersRequest(scope: scope, projectId: "p-win-b", name: "App")
        model.requestProjectFolders(folders, inWindow: "win-b")
        XCTAssertEqual(model.activeModal(window: "win-b"), .projectFolders(folders))
        XCTAssertNil(model.activeModal(window: "win-a", onCover: true))
        model.dismissActiveModal(window: "win-b")
        model.modalDidDismiss(window: "win-b")

        model.windowActivated("win-b")
        await model.requestRepoReview(scope, rescan: false)
        XCTAssertEqual(model.activeModal(window: "win-b"), .repoReview(RepoReviewRequest(scope: scope)))
        XCTAssertNil(model.activeModal(window: "win-a", onCover: true))
        model.dismissActiveModal(window: "win-b")
        model.modalDidDismiss(window: "win-b")
    }

    // MARK: - Round-9 Review Reproductions (Mount Tracking, Validation, Stale Cover, Per-Window Project Sheets, Closed Window Repo Scan)

    /// Reproduction of claude 2, codex 1, and agy 1 (1A & 1B):
    /// - Clearing an active modal that NEVER mounted (`active -> nil` before `modalDidAppear`) must
    ///   NOT raise `dismissing = true`, must immediately promote the next valid modal, and must
    ///   ignore any late `modalDidAppear` for a modal that is no longer active.
    /// - Both without a cover (RootView) and on a visible Bot Screen cover (so "Done" is never
    ///   trapped by an unmounted child sheet).
    func testTransientActiveToNilBeforeMountNeverDeadlocksWithoutOrWithCover() async throws {
        try await connect()
        let tab1 = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("s1")))
        await eventually("s1 loaded") { self.model.sessions[self.ref("s1")]?.historyLoaded == true }
        model.showingChats([tab1], onScreen: tab1, window: "win-a")

        // 1. Without cover: sudoRequested -> immediately promptSettled in same turn before mount.
        model.apply(.session(ref("s1"), .sudoRequested(prompt: SudoPrompt(
            requestId: "transient-1", command: "id", replayed: false
        ))))
        let firstModal = try XCTUnwrap(model.activeModal(window: "win-a"))
        XCTAssertFalse(model.isActiveModalMounted(inWindow: "win-a"))
        XCTAssertFalse(model.isDismissingModal(inWindow: "win-a"))

        model.apply(.session(ref("s1"), .promptSettled(promptId: "transient-1")))
        XCTAssertNil(model.activeModal(window: "win-a"))
        XCTAssertFalse(model.isDismissingModal(inWindow: "win-a"),
                       "clearing an unmounted active sheet must NOT raise dismissing fence")

        // Late onAppear for the cleared modal is ignored.
        model.modalDidAppear(firstModal, window: "win-a")
        XCTAssertFalse(model.isActiveModalMounted(inWindow: "win-a"))
        XCTAssertFalse(model.isDismissingModal(inWindow: "win-a"))

        // Next prompt arrives and becomes active immediately (window is not deadlocked).
        model.apply(.session(ref("s1"), .sudoRequested(prompt: SudoPrompt(
            requestId: "after-transient", command: "whoami", replayed: false
        ))))
        if case .secureInput(let req) = model.activeModal(window: "win-a") {
            XCTAssertEqual(req.requestId, "after-transient")
        } else {
            XCTFail("subsequent prompt must activate immediately after transient unmounted clear")
        }

        // Queue a third prompt behind the still-unmounted second prompt, then settle the second:
        // third promotes immediately without waiting for onDismiss, and late onAppear for second is ignored.
        let secondModal = try XCTUnwrap(model.activeModal(window: "win-a"))
        model.apply(.session(ref("s1"), .secretRequested(prompt: SecretPrompt(
            requestId: "queued-third", envVar: "TOKEN", prompt: "Token", replayed: false
        ))))
        model.apply(.session(ref("s1"), .promptSettled(promptId: "after-transient")))
        if case .secureInput(let req) = model.activeModal(window: "win-a") {
            XCTAssertEqual(req.requestId, "queued-third",
                           "settling an unmounted active modal promotes the next queued modal immediately")
        } else {
            XCTFail("expected queued-third to promote immediately when unmounted active cleared")
        }
        XCTAssertFalse(model.isDismissingModal(inWindow: "win-a"))
        XCTAssertFalse(model.isActiveModalMounted(inWindow: "win-a"))

        // Late onAppear for `secondModal` must NOT mark `queued-third` as mounted, and a late
        // `modalDidDismiss` from a sheet committed before `onAppear` (claude r10 2) leaves the
        // valid active `queued-third` modal intact.
        model.modalDidAppear(secondModal, window: "win-a")
        XCTAssertFalse(model.isActiveModalMounted(inWindow: "win-a"),
                       "late onAppear for a non-active modal must be ignored")
        model.modalDidDismiss(window: "win-a")
        if case .secureInput(let req) = model.activeModal(window: "win-a") {
            XCTAssertEqual(req.requestId, "queued-third",
                           "late modalDidDismiss must leave valid active modal intact")
        } else {
            XCTFail("late modalDidDismiss must not clobber valid active modal")
        }
        XCTAssertFalse(model.isActiveModalMounted(inWindow: "win-a"))

        // Once `queued-third` actually mounts, clearing it DOES raise the dismissal fence until onDismiss.
        let thirdModal = try XCTUnwrap(model.activeModal(window: "win-a"))
        model.modalDidAppear(thirdModal, window: "win-a")
        XCTAssertTrue(model.isActiveModalMounted(inWindow: "win-a"))
        model.presentGatewayEditor(.new, inWindow: "win-a")
        model.apply(.session(ref("s1"), .promptSettled(promptId: "queued-third")))
        XCTAssertNil(model.activeModal(window: "win-a"))
        XCTAssertTrue(model.isDismissingModal(inWindow: "win-a"),
                      "clearing a mounted active sheet must raise dismissing fence until onDismiss")
        model.modalDidDismiss(window: "win-a")
        XCTAssertEqual(model.activeModal(window: "win-a"), .gatewayEditor(.new))
        model.dismissActiveModal(window: "win-a") // unmounted: clears immediately without fence
        XCTAssertNil(model.activeModal(window: "win-a"))
        XCTAssertFalse(model.isDismissingModal(inWindow: "win-a"))

        // 2. With visible Bot Screen cover (agy 1B): unmounted child sheet settling or Done tap
        // must never wedge `dismissing = true` or trap Bot Screen's "Done" button.
        model.showingChats([tab1], onScreen: nil, window: "win-a")
        let key = BotScreenKey(gatewayId: "g1", profile: "default")
        model.openScreenCover(key, window: "win-a")
        let cover = try XCTUnwrap(model.presentedScreenCover(inWindow: "win-a"))
        model.screenCoverDidAppear(cover, window: "win-a")

        model.apply(.session(ref("s1"), .sudoRequested(prompt: SudoPrompt(
            requestId: "cover-transient", command: "ls", replayed: false
        ))))
        XCTAssertNotNil(model.activeModal(window: "win-a", onCover: true))
        XCTAssertFalse(model.isActiveModalMounted(inWindow: "win-a"))
        model.apply(.session(ref("s1"), .promptSettled(promptId: "cover-transient")))
        XCTAssertNil(model.activeModal(window: "win-a", onCover: true))
        XCTAssertFalse(model.isDismissingModal(inWindow: "win-a"))

        // Tapping Done (`beginScreenCoverDismissal`) immediately nils `presentedScreenCover`.
        model.beginScreenCoverDismissal(window: "win-a")
        XCTAssertNil(model.presentedScreenCover(inWindow: "win-a"),
                     "Done must not be trapped after an unmounted child sheet settled")
        model.screenCoverDidDismiss(window: "win-a")

        // Also test tapping Done while an unmounted SSH prompt is active on the visible cover:
        // child returns to queue without raising `dismissing`, cover dismisses directly, and
        // `screenCoverDidDismiss` presents the SSH prompt on RootView.
        model.openScreenCover(key, window: "win-a")
        let cover2 = try XCTUnwrap(model.presentedScreenCover(inWindow: "win-a"))
        model.screenCoverDidAppear(cover2, window: "win-a")
        fake.sshOutcomes = [.passphraseRequired(keyId: "key-unmounted-cover")]
        try model.addGateway(makeSshGateway("ssh-unmounted-cover"))
        await eventually("ssh-unmounted-cover") { self.model.sshPrompts["ssh-unmounted-cover"] != nil }
        XCTAssertEqual(model.activeModal(window: "win-a", onCover: true), .sshPassphrase(gatewayId: "ssh-unmounted-cover"))
        XCTAssertFalse(model.isActiveModalMounted(inWindow: "win-a"))

        model.beginScreenCoverDismissal(window: "win-a")
        XCTAssertNil(model.activeModal(window: "win-a", onCover: true))
        XCTAssertFalse(model.isDismissingModal(inWindow: "win-a"))
        XCTAssertNil(model.presentedScreenCover(inWindow: "win-a"),
                     "cover dismisses directly when child sheet never mounted")
        model.screenCoverDidDismiss(window: "win-a")
        XCTAssertEqual(model.activeModal(window: "win-a", onCover: false), .sshPassphrase(gatewayId: "ssh-unmounted-cover"),
                       "surviving SSH prompt hands off cleanly to RootView after cover onDismiss")
        model.cancelSshPrompt(gatewayId: "ssh-unmounted-cover")

        // Also test `removeGateway` while a visible cover holds an unmounted child sheet for the
        // removed gateway + a surviving gateway's queued prompt: cover dismisses directly without
        // flashing the surviving prompt onto the closing cover, then RootView picks it up.
        let rmGw = makeSshGateway("g-rm-unmounted-child")
        fake.sshOutcomes = [.passphraseRequired(keyId: "key-rm-unmounted")]
        try model.addGateway(rmGw)
        await eventually("g-rm-unmounted-child prompt") { self.model.sshPrompts["g-rm-unmounted-child"] != nil }
        model.cancelSshPrompt(gatewayId: "g-rm-unmounted-child")

        let rmKey = BotScreenKey(gatewayId: "g-rm-unmounted-child", profile: "default")
        model.openScreenCover(rmKey, window: "win-a")
        let rmCover = try XCTUnwrap(model.presentedScreenCover(inWindow: "win-a"))
        model.screenCoverDidAppear(rmCover, window: "win-a")

        fake.sshOutcomes = [.passphraseRequired(keyId: "key-rm-unmounted")]
        await model.connect(gatewayId: "g-rm-unmounted-child", interactive: true)
        XCTAssertEqual(model.activeModal(window: "win-a", onCover: true), .sshPassphrase(gatewayId: "g-rm-unmounted-child"))
        XCTAssertFalse(model.isActiveModalMounted(inWindow: "win-a"))

        fake.sshOutcomes = [.hostKeyUnknown(algorithm: "ssh-ed25519", fingerprintSha256: "SHA256:survive-unmounted")]
        try model.addGateway(makeSshGateway("g-survive-unmounted"))
        await eventually("g-survive-unmounted queued") { self.model.sshPrompts["g-survive-unmounted"] != nil }

        try model.removeGateway(id: "g-rm-unmounted-child")
        XCTAssertNil(model.presentedScreenCover(inWindow: "win-a"),
                     "cover dismisses directly when removed gateway's child sheet never mounted")
        XCTAssertNil(model.activeModal(window: "win-a"),
                     "surviving prompt must not flash onto closing cover")
        XCTAssertFalse(model.isDismissingModal(inWindow: "win-a"))
        model.screenCoverDidDismiss(window: "win-a")
        XCTAssertEqual(model.activeModal(window: "win-a", onCover: false),
                       .sshHostKey(gatewayId: "g-survive-unmounted", changed: false))
        model.cancelSshPrompt(gatewayId: "g-survive-unmounted")
    }

    /// Reproduction of claude 1, agy 1.3, and agy 6:
    /// - `presentNextIfReady` prunes stale entries with `resolvedValidRequest` (e.g. off-screen
    ///   sudo queued while a cover was mounting, then `dismissAllScreenCovers()` runs before
    ///   `screenCoverDidAppear` — must never flash on RootView or wedge `dismissing`).
    /// - `windowActivated` + `drainPendingRegistration` validate before presenting so a pre-launch
    ///   prompt invalidated by `showingChats` never deadlocks the window at launch.
    /// - `openScreenCover` before any window registers queues in `pendingRegistrationModals`
    ///   instead of creating an orphan `windowModals[""]` entry.
    func testValidationPrunesStaleRequestsOnEveryPathAndPreRegistrationCoverUsesPendingQueue() async throws {
        try await connect()
        let tab1 = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("s1")))
        await eventually("s1 loaded") { self.model.sessions[self.ref("s1")]?.historyLoaded == true }

        // 1. Agy 1.3: launch before any window registers (`followsNavigation == false`), pending
        // secure input drained by `windowActivated`, then immediately invalidated by `showingChats`
        // (user on list tab, `onScreen: nil`). Must NOT deadlock the window.
        model.apply(.session(ref("s1"), .sudoRequested(prompt: SudoPrompt(
            requestId: "launch-sudo", command: "id", replayed: false
        ))))
        XCTAssertEqual(model.pendingRegistrationModals.map(\.request.id), ["secure-launch-sudo"])

        model.windowActivated("win-launch")
        XCTAssertFalse(model.isActiveModalMounted(inWindow: "win-launch"))

        model.showingChats([tab1], onScreen: nil, window: "win-launch")
        XCTAssertNil(model.activeModal(window: "win-launch"))
        XCTAssertFalse(model.isDismissingModal(inWindow: "win-launch"),
                       "invalidating an unmounted launch prompt in showingChats must not wedge dismissing")
        model.presentGatewayEditor(.new, inWindow: "win-launch")
        XCTAssertEqual(model.activeModal(window: "win-launch"), .gatewayEditor(.new),
                       "window must remain usable after launch prompt invalidation")
        model.dismissActiveModal(window: "win-launch")

        // 2. Claude 1: cover mounting (`!screenCoverVisible`) -> off-screen sudo arrives & queues ->
        // `dismissAllScreenCovers()` runs before `screenCoverDidAppear`. Off-screen sudo must be
        // pruned on `presentNextIfReady` (never becomes active on RootView, `dismissing` stays false).
        let key = BotScreenKey(gatewayId: "g1", profile: "default")
        model.openScreenCover(key, window: "win-launch")
        XCTAssertNotNil(model.presentedScreenCover(inWindow: "win-launch"))
        XCTAssertFalse(model.isScreenCoverVisible(inWindow: "win-launch"))
        model.apply(.session(ref("s1"), .sudoRequested(prompt: SudoPrompt(
            requestId: "claude1-sudo", command: "apt update", replayed: false
        ))))
        XCTAssertEqual(model.queuedModals(inWindow: "win-launch").map(\.request.id),
                       ["secure-launch-sudo", "secure-claude1-sudo"])

        model.dismissAllScreenCovers()
        XCTAssertNil(model.presentedScreenCover(inWindow: "win-launch"))
        XCTAssertNil(model.activeModal(window: "win-launch"),
                     "off-screen sudo must be pruned and never flash on RootView when unmounted cover cancels")
        XCTAssertFalse(model.isDismissingModal(inWindow: "win-launch"))
        XCTAssertTrue(model.isDismissingUnmountedCover(inWindow: "win-launch"))
        XCTAssertTrue(model.queuedModals(inWindow: "win-launch").isEmpty)
        model.screenCoverDidDismiss(window: "win-launch")
        XCTAssertFalse(model.isDismissingUnmountedCover(inWindow: "win-launch"))

        // Same Claude 1 path via `removeGateway` while cover is mounting: off-screen sudo is pruned
        // and any valid surviving prompt promotes cleanly without wedging `dismissing`.
        let rmMountGw = makeSshGateway("g-rm-mounting")
        fake.sshOutcomes = []
        try model.addGateway(rmMountGw)
        let rmMountKey = BotScreenKey(gatewayId: "g-rm-mounting", profile: "default")
        model.openScreenCover(rmMountKey, window: "win-launch")
        XCTAssertNotNil(model.presentedScreenCover(inWindow: "win-launch"))
        XCTAssertFalse(model.isScreenCoverVisible(inWindow: "win-launch"))
        model.apply(.session(ref("s1"), .sudoRequested(prompt: SudoPrompt(
            requestId: "claude1-rm-sudo", command: "ls", replayed: false
        ))))
        try model.removeGateway(id: "g-rm-mounting")
        XCTAssertNil(model.presentedScreenCover(inWindow: "win-launch"))
        XCTAssertNil(model.activeModal(window: "win-launch"))
        XCTAssertFalse(model.isDismissingModal(inWindow: "win-launch"))
        XCTAssertTrue(model.isDismissingUnmountedCover(inWindow: "win-launch"))
        XCTAssertTrue(model.queuedModals(inWindow: "win-launch").isEmpty)
        model.screenCoverDidDismiss(window: "win-launch")

        // 3. `drainPendingRegistration` + `windowActivated` prune stale entries when `followsNavigation` is true.
        model.windowClosed("win-launch")
        XCTAssertTrue(model.windowActivationOrder.isEmpty)
        // Manually seed an off-screen secureInput alongside a live SSH prompt in pendingRegistrationModals.
        if let liveSudo = model.sessions[ref("s1")]?.secureInputs.first {
            model.pendingRegistrationModals.append(QueuedWindowModal(request: .modal(.secureInput(liveSudo)), sequence: 1))
        }
        fake.sshOutcomes = [.passphraseRequired(keyId: "key-drain-valid")]
        try model.addGateway(makeSshGateway("ssh-drain-valid"))
        await eventually("ssh-drain-valid") { self.model.sshPrompts["ssh-drain-valid"] != nil }

        model.windowActivated("win-next")
        XCTAssertEqual(model.activeModal(window: "win-next"), .sshPassphrase(gatewayId: "ssh-drain-valid"),
                       "drainPendingRegistration must prune off-screen stale prompts and promote valid ones")
        XCTAssertTrue(model.queuedModals(inWindow: "win-next").isEmpty)
        model.cancelSshPrompt(gatewayId: "ssh-drain-valid")

        // 4. Agy 6: `openScreenCover` before any window registers goes to `pendingRegistrationModals`
        // (no orphan `windowModals[""]` entry) and opens cleanly in the first window that registers.
        model.windowClosed("win-next")
        XCTAssertTrue(model.windowActivationOrder.isEmpty)
        model.openScreenCover(key)
        XCTAssertNil(model.windowModals[""], "must not create an orphan empty-string window bucket")
        XCTAssertFalse(model.hasOpenSheet, "pre-registration queued cover must not permanently pin hasOpenSheet")
        XCTAssertEqual(model.pendingRegistrationModals.map(\.request), [.screenCover(key)])

        model.windowActivated("win-cover-owner")
        XCTAssertTrue(model.pendingRegistrationModals.isEmpty)
        XCTAssertEqual(model.presentedScreenCover(inWindow: "win-cover-owner")?.key, key)
    }

    /// Reproduction of agy 5 & claude 4: a stale `screenCoverDidDismiss(window:)` while no cover
    /// is visible (`screenCoverVisible == false`) must NOT clear a dismissing root sheet's fence.
    func testStaleScreenCoverDidDismissNeverClearsRootSheetDismissingFence() async throws {
        try await connect()
        model.showingChats([], onScreen: nil, window: "main")

        // Mount and dismiss a root sheet -> `dismissing == true` with no cover visible.
        model.presentGatewayEditor(.new, inWindow: "main")
        model.modalDidAppear(.gatewayEditor(.new), window: "main")
        model.dismissActiveModalByUser(window: "main", onCover: false)
        XCTAssertNil(model.activeModal(window: "main"))
        XCTAssertTrue(model.isDismissingModal(inWindow: "main"))
        XCTAssertFalse(model.isScreenCoverVisible(inWindow: "main"))

        // Queue a follow-up sheet behind the dismissing root sheet.
        model.presentGatewayEditor(.edit(gatewayId: "g1"), inWindow: "main")
        XCTAssertNil(model.activeModal(window: "main"))

        // Stale `screenCoverDidDismiss` (both explicit window and default nil) must be ignored.
        model.screenCoverDidDismiss(window: "main")
        model.screenCoverDidDismiss()
        XCTAssertTrue(model.isDismissingModal(inWindow: "main"),
                      "stale screenCoverDidDismiss while cover is not visible must not clear root sheet's fence")
        XCTAssertNil(model.activeModal(window: "main"),
                     "next root sheet must still wait for the dismissing root sheet's modalDidDismiss")

        // Actual root sheet `modalDidDismiss` clears the fence and promotes the queued sheet.
        model.modalDidDismiss(window: "main")
        XCTAssertFalse(model.isDismissingModal(inWindow: "main"))
        XCTAssertEqual(model.activeModal(window: "main"), .gatewayEditor(.edit(gatewayId: "g1")))
    }

    func testMoveProjectKeepsTheClickedSessionInItsOwnWindow() async throws {
        try await connect()
        model.showingChats([], onScreen: nil, window: "win-a")
        model.showingChats([], onScreen: nil, window: "win-b")
        let ref = SessionRef(gatewayId: "g1", sessionId: "side-chat")
        let target = model.target(ref, profile: "ops", title: "Plan")
        let picker = AppModal.moveProject(target)
        model.enqueuePerWindowModal(picker, inWindow: "win-a")
        XCTAssertEqual(model.activeModal(window: "win-a"), picker)
        XCTAssertNil(model.activeModal(window: "win-b"))
        model.modalDidAppear(picker, window: "win-a")

        let scope = ProfileScope(gatewayId: ref.gatewayId, profile: target.profile)
        let editor = AppModal.projectEditor(.create(scope))
        model.enqueuePerWindowModal(editor, inWindow: "win-a", promoteIfIdle: false)
        model.dismissActiveModal(window: "win-a")
        XCTAssertNil(model.activeModal(window: "win-a"))
        model.modalDidDismiss(window: "win-a")
        XCTAssertEqual(model.activeModal(window: "win-a"), editor)
        XCTAssertNil(model.activeModal(window: "win-b"))
    }

    /// Reproduction of claude 3: project editor, project folders, and repo review sheets are
    /// per-window state so two windows can open the same or different requests independently
    /// without blocking, clobbering, or dismissing each other.
    func testPerWindowProjectFoldersAndRepoReviewSheetsAreIndependentAcrossWindows() async throws {
        try await connect()
        model.showingChats([], onScreen: nil, window: "win-a")
        model.showingChats([], onScreen: nil, window: "win-b")

        let scope = ProfileScope(gatewayId: "g1", profile: "default")
        let createReq = ProjectEditorRequest.create(scope)
        let addFolderReq = ProjectEditorRequest.addFolder(scope, projectId: "p1", name: "App")

        // 1. Same ProjectEditorRequest open simultaneously in win-a and win-b.
        model.requestProjectEditor(createReq, inWindow: "win-a")
        model.requestProjectEditor(createReq, inWindow: "win-b")
        XCTAssertEqual(model.activeModal(window: "win-a"), .projectEditor(createReq))
        XCTAssertEqual(model.activeModal(window: "win-b"), .projectEditor(createReq),
                       "same project editor request must open independently in a second window")

        // Dismissing win-b's mounted project editor leaves win-a untouched.
        model.modalDidAppear(.projectEditor(createReq), window: "win-a")
        model.modalDidAppear(.projectEditor(createReq), window: "win-b")
        model.dismissProjectEditor(createReq, inWindow: "win-b")
        XCTAssertEqual(model.activeModal(window: "win-a"), .projectEditor(createReq))
        XCTAssertNil(model.activeModal(window: "win-b"))
        XCTAssertTrue(model.isDismissingModal(inWindow: "win-b"))
        model.modalDidDismiss(window: "win-b")

        // 2. Different ProjectEditorRequest in win-b does NOT replace or close win-a's sheet.
        model.requestProjectEditor(addFolderReq, inWindow: "win-b")
        XCTAssertEqual(model.activeModal(window: "win-a"), .projectEditor(createReq),
                       "different project editor in win-b must not clobber win-a's unsaved form")
        XCTAssertEqual(model.activeModal(window: "win-b"), .projectEditor(addFolderReq))
        model.dismissProjectEditor(createReq, inWindow: "win-a")
        model.modalDidDismiss(window: "win-a")
        model.dismissProjectEditor(addFolderReq, inWindow: "win-b")

        // 3. Simultaneous ProjectFoldersSheet in win-a and win-b; switching win-b to editor leaves win-a untouched.
        let foldersA = ProjectFoldersRequest(scope: scope, projectId: "p1", name: "App")
        let foldersB = ProjectFoldersRequest(scope: scope, projectId: "p2", name: "Docs")
        model.requestProjectFolders(foldersA, inWindow: "win-a")
        model.requestProjectFolders(foldersB, inWindow: "win-b")
        XCTAssertEqual(model.activeModal(window: "win-a"), .projectFolders(foldersA))
        XCTAssertEqual(model.activeModal(window: "win-b"), .projectFolders(foldersB))
        model.modalDidAppear(.projectFolders(foldersA), window: "win-a")
        model.modalDidAppear(.projectFolders(foldersB), window: "win-b")

        let addToB = ProjectEditorRequest.addFolder(scope, projectId: "p2", name: "Docs")
        model.switchProjectFoldersToEditor(addToB, inWindow: "win-b")
        XCTAssertEqual(model.activeModal(window: "win-a"), .projectFolders(foldersA),
                       "switching folders to editor in win-b must not dismiss win-a's folders sheet")
        XCTAssertNil(model.activeModal(window: "win-b"))
        XCTAssertTrue(model.isDismissingModal(inWindow: "win-b"))
        model.modalDidDismiss(window: "win-b")
        XCTAssertEqual(model.activeModal(window: "win-b"), .projectEditor(addToB))
        model.dismissProjectFolders(foldersA, inWindow: "win-a")
        model.modalDidDismiss(window: "win-a")
        model.dismissProjectEditor(addToB, inWindow: "win-b")

        // 4. Simultaneous RepoReviewSheet in win-a and win-b; closing win-a discards win-a's without touching win-b.
        await model.requestRepoReview(scope, rescan: false, inWindow: "win-a")
        await model.requestRepoReview(scope, rescan: false, inWindow: "win-b")
        XCTAssertEqual(model.activeModal(window: "win-a"), .repoReview(RepoReviewRequest(scope: scope)))
        XCTAssertEqual(model.activeModal(window: "win-b"), .repoReview(RepoReviewRequest(scope: scope)))

        model.windowClosed("win-a")
        XCTAssertNil(model.windowModals["win-a"])
        XCTAssertEqual(model.activeModal(window: "win-b"), .repoReview(RepoReviewRequest(scope: scope)))
        model.dismissRepoReview(RepoReviewRequest(scope: scope), inWindow: "win-b")
        XCTAssertNil(model.activeModal(window: "win-b"))
    }

    /// Reproduction of codex 3: a repo scan that completes after its originating window closes
    /// must NOT recreate modal presentation state for the closed window (nor may late requests
    /// targeting a closed window recreate its state).
    func testCompletedRepoScanDoesNotRecreateModalStateForClosedWindow() async throws {
        try await connect()
        model.showingChats([], onScreen: nil, window: "win-a")
        model.showingChats([], onScreen: nil, window: "win-b")

        let scope = ProfileScope(gatewayId: "g1", profile: "default")
        fake.discovered = [DiscoveredRepo(root: "/code/app", label: "app", sessions: 2, lastActive: 100)]
        let scanGate = Gate()
        fake.discoverReposGate = { @Sendable in await scanGate.wait() }

        let scanTask = Task {
            await model.requestRepoReview(scope, rescan: true, inWindow: "win-a")
        }
        await eventually("discoverRepos in flight") {
            self.fake.calls("discoverRepos default true").count == 1
        }

        // Originating window closes while scanRepos is still awaiting the gateway response.
        model.windowClosed("win-a")
        XCTAssertNil(model.windowModals["win-a"])

        await scanGate.release()
        await scanTask.value
        fake.discoverReposGate = nil

        XCTAssertNil(model.windowModals["win-a"],
                     "completing repo scan must NOT recreate presentation state for closed window")
        XCTAssertNil(model.activeModal(window: "win-a"))
        XCTAssertNil(model.repoReview(inWindow: "win-a"))
        XCTAssertNil(model.activeModal(window: "win-b"),
                     "surviving window stays undisturbed when originating window closed mid-scan")

        // Late window-scoped requests targeting a closed window also refuse to recreate its state.
        model.presentGatewayEditor(.new, inWindow: "win-a")
        model.requestProjectEditor(.create(scope), inWindow: "win-a")
        model.openScreenCover(BotScreenKey(gatewayId: "g1", profile: "default"), window: "win-a")
        XCTAssertNil(model.windowModals["win-a"])

        // A live surviving window can still scan and open RepoReviewSheet cleanly.
        await model.requestRepoReview(scope, rescan: true, inWindow: "win-b")
        XCTAssertEqual(model.activeModal(window: "win-b"), .repoReview(RepoReviewRequest(scope: scope)))
    }

    /// Reproduction of claude r10 1: presenting the Bot Screen `.fullScreenCover` (and returning to
    /// `RootView.onAppear` during cover dismissal) must NOT close the window, close its tabs, mark
    /// it in `closedModalWindows`, or transfer its queued prompts to another window. Only a real
    /// scene disconnect matching this window's scene session closes the window and transfers prompts.
    func testPresentingBotScreenCoverDoesNotCloseOrTransferWindowQueueUntilRealSceneDisconnect() async throws {
        try await connect()
        let tab1 = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("s1")))
        await eventually("s1 loaded") { self.model.sessions[self.ref("s1")]?.historyLoaded == true }

        model.showingChats([tab1], onScreen: tab1, window: "win-a")
        model.showingChats([], onScreen: nil, window: "win-b")
        model.windowActivated("win-a")

        var trackerA = SceneSessionDisconnectTracker()
        trackerA.attach(sessionId: "scene-session-a")
        var trackerB = SceneSessionDisconnectTracker()
        trackerB.attach(sessionId: "scene-session-b")

        // Open Bot Screen cover in win-a while win-a holds an open chat and receives prompts.
        let key = BotScreenKey(gatewayId: "g1", profile: "default")
        model.openScreenCover(key, window: "win-a")
        let cover = try XCTUnwrap(model.presentedScreenCover(inWindow: "win-a"))

        // Queue a prompt while the cover is mounting (`!screenCoverVisible`): stays in win-a's queue.
        fake.sshOutcomes = [.passphraseRequired(keyId: "key-cover-stay")]
        try model.addGateway(makeSshGateway("ssh-cover-stay"))
        await eventually("ssh-cover-stay") { self.model.sshPrompts["ssh-cover-stay"] != nil }
        XCTAssertEqual(model.queuedModals(inWindow: "win-a").map(\.request.id), ["ssh-ssh-cover-stay"])
        XCTAssertNil(model.activeModal(window: "win-b"), "presenting cover in win-a must not transfer queue to win-b")

        // Cover appears on screen: win-a stays open, holds its chat, is not marked closed,
        // keeps the cover visible, and presents the queued prompt directly on top of the cover.
        model.screenCoverDidAppear(cover, window: "win-a")
        XCTAssertTrue(model.windowActivationOrder.contains("win-a"))
        XCTAssertFalse(model.closedModalWindows.contains("win-a"))
        XCTAssertNotNil(model.tab(tab1), "showing a cover must not close win-a's open tabs")
        XCTAssertEqual(model.presentedScreenCover(inWindow: "win-a"), cover)
        XCTAssertTrue(model.isScreenCoverVisible(inWindow: "win-a"))
        XCTAssertEqual(model.activeModal(window: "win-a", onCover: true), .sshPassphrase(gatewayId: "ssh-cover-stay"))
        XCTAssertNil(model.activeModal(window: "win-b"))
        XCTAssertTrue(model.pendingRegistrationModals.isEmpty)

        // Mount child prompt, tap Done on cover, and simulate `RootView.onAppear` (`showingChats`)
        // firing before `screenCoverDidDismiss`: queue stays in win-a and waits for cover onDismiss.
        model.modalDidAppear(.sshPassphrase(gatewayId: "ssh-cover-stay"), window: "win-a")
        model.beginScreenCoverDismissal(window: "win-a")
        model.modalDidDismiss(window: "win-a")
        XCTAssertNil(model.presentedScreenCover(inWindow: "win-a"))
        XCTAssertTrue(model.isScreenCoverVisible(inWindow: "win-a"))

        model.showingChats([tab1], onScreen: tab1, window: "win-a")
        XCTAssertNil(model.activeModal(window: "win-a", onCover: false),
                     "RootView re-appearing before cover onDismiss must not prematurely bind a root sheet")
        XCTAssertNil(model.activeModal(window: "win-b"))

        model.screenCoverDidDismiss(window: "win-a")
        XCTAssertEqual(model.activeModal(window: "win-a", onCover: false), .sshPassphrase(gatewayId: "ssh-cover-stay"),
                       "win-a's prompt stays in win-a and promotes to RootView once cover finishes dismissing")
        XCTAssertNil(model.activeModal(window: "win-b"))

        // Disconnecting a different scene (`scene-session-b`) or nil does NOT close win-a.
        XCTAssertFalse(trackerA.shouldClose(forDisconnectedSession: nil))
        XCTAssertFalse(trackerA.shouldClose(forDisconnectedSession: "scene-session-b"))
        XCTAssertTrue(trackerB.shouldClose(forDisconnectedSession: "scene-session-b"))
        XCTAssertFalse(trackerB.shouldClose(forDisconnectedSession: "scene-session-b"),
                       "duplicate disconnect notification for the same session must fire at most once")
        XCTAssertEqual(model.activeModal(window: "win-a", onCover: false), .sshPassphrase(gatewayId: "ssh-cover-stay"))

        // Only a real scene disconnect matching win-a's session triggers `windowClosed("win-a")`
        // and transfers win-a's global SSH prompt to surviving win-b.
        XCTAssertTrue(trackerA.shouldClose(forDisconnectedSession: "scene-session-a"))
        XCTAssertFalse(trackerA.shouldClose(forDisconnectedSession: "scene-session-a"))
        model.windowClosed("win-a")
        XCTAssertTrue(model.closedModalWindows.contains("win-a"))
        XCTAssertNil(model.windowModals["win-a"])
        XCTAssertEqual(model.activeModal(window: "win-b"), .sshPassphrase(gatewayId: "ssh-cover-stay"),
                       "real scene disconnect transfers win-a's global prompt to surviving win-b")
        model.cancelSshPrompt(gatewayId: "ssh-cover-stay")
    }

    /// Reproduction of claude r10 3: closing a requested-but-unshown Bot Screen cover must not
    /// immediately bind a root sheet while UIKit may still be animating that cover in or out;
    /// promotion waits for a late `screenCoverDidDismiss` (without disturbing any root sheet's
    /// `dismissing` fence) or recovers via the bounded fallback timer if SwiftUI coalesced it.
    func testClosingRequestedButUnshownCoverDefersPromotionUntilDismissOrFallback() async throws {
        try await connect()
        model.showingChats([], onScreen: nil, window: "main")
        let key = BotScreenKey(gatewayId: "g1", profile: "alpha")

        // 1. Late UIKit `screenCoverDidDismiss` path: closing before `screenCoverDidAppear` holds
        // the queued prompt instead of binding it immediately, then promotes on `screenCoverDidDismiss`.
        model.screenTasks.unmountedCoverDismissFallbackDelay = .seconds(5)
        model.openScreenCover(key, window: "main")
        XCTAssertNotNil(model.presentedScreenCover(inWindow: "main"))
        XCTAssertFalse(model.isScreenCoverVisible(inWindow: "main"))

        fake.sshOutcomes = [.passphraseRequired(keyId: "key-unshown-cover")]
        try model.addGateway(makeSshGateway("ssh-unshown-cover"))
        await eventually("ssh-unshown-cover queued") { self.model.sshPrompts["ssh-unshown-cover"] != nil }
        XCTAssertEqual(model.queuedModals(inWindow: "main").map(\.request.id), ["ssh-ssh-unshown-cover"])

        model.beginScreenCoverDismissal(window: "main")
        XCTAssertNil(model.presentedScreenCover(inWindow: "main"))
        XCTAssertTrue(model.isDismissingUnmountedCover(inWindow: "main"))
        XCTAssertNil(model.activeModal(window: "main", onCover: false),
                     "closing a requested-but-unshown cover must not promote immediately before dismiss or fallback")
        XCTAssertEqual(model.queuedModals(inWindow: "main").map(\.request.id), ["ssh-ssh-unshown-cover"])

        model.screenCoverDidDismiss(window: "main")
        XCTAssertFalse(model.isDismissingUnmountedCover(inWindow: "main"))
        XCTAssertEqual(model.activeModal(window: "main", onCover: false), .sshPassphrase(gatewayId: "ssh-unshown-cover"),
                       "late screenCoverDidDismiss promotes the queued prompt cleanly")
        model.cancelSshPrompt(gatewayId: "ssh-unshown-cover")

        // 2. Fallback timer recovery path: if SwiftUI coalesced the cover and never delivers
        // `screenCoverDidDismiss`, the bounded fallback promotes the queued sheet cleanly.
        model.screenTasks.unmountedCoverDismissFallbackDelay = .milliseconds(25)
        model.openScreenCover(key, window: "main")
        model.presentGatewayEditor(.new, inWindow: "main")
        model.beginScreenCoverDismissal(window: "main")
        XCTAssertTrue(model.isDismissingUnmountedCover(inWindow: "main"))
        XCTAssertNil(model.activeModal(window: "main", onCover: false))

        await eventually("fallback promotes editor after coalesced unshown cover") {
            !self.model.isDismissingUnmountedCover(inWindow: "main")
                && self.model.activeModal(window: "main", onCover: false) == .gatewayEditor(.new)
        }
        model.dismissActiveModal(window: "main")
    }

    /// Reproduction of claude r10 5: `closedModalWindows` is capped FIFO at `maxClosedModalWindows`
    /// so long multi-window sessions cannot grow it without bound, and re-activating removes entries.
    func testClosedModalWindowsIsBoundedFifoAndReActivationRemovesWindow() async throws {
        try await connect()
        let total = HermesAppModel.maxClosedModalWindows + 16
        for i in 0..<total {
            let win = "win-\(i)"
            model.showingChats([], onScreen: nil, window: win)
            model.windowClosed(win)
        }
        XCTAssertEqual(model.closedModalWindows.count, HermesAppModel.maxClosedModalWindows)
        XCTAssertEqual(model.closedModalWindowOrder.count, HermesAppModel.maxClosedModalWindows)
        for i in 0..<16 {
            XCTAssertFalse(model.closedModalWindows.contains("win-\(i)"),
                           "oldest closed window win-\(i) should have been evicted FIFO")
        }
        for i in 16..<total {
            XCTAssertTrue(model.closedModalWindows.contains("win-\(i)"),
                          "recent closed window win-\(i) must remain guarded")
        }

        let reopened = "win-\(total - 1)"
        model.windowActivated(reopened)
        XCTAssertFalse(model.closedModalWindows.contains(reopened))
        XCTAssertFalse(model.closedModalWindowOrder.contains(reopened))
        XCTAssertEqual(model.closedModalWindows.count, HermesAppModel.maxClosedModalWindows - 1)
    }

    /// Reproduction of agy r10 1: `dismissPerWindowModal` prunes matching queued entries BEFORE
    /// dismissing an unmounted active modal, so wildcard dismissal clears all matching modals
    /// instead of promoting a second queued match into `active`.
    func testDismissPerWindowModalPrunesQueueBeforeDismissingUnmountedActive() async throws {
        try await connect()
        model.showingChats([], onScreen: nil, window: "win-a")

        let scope = ProfileScope(gatewayId: "g1", profile: "default")
        let first = ProjectEditorRequest.create(scope)
        let second = ProjectEditorRequest.addFolder(scope, projectId: "p1", name: "App")

        model.requestProjectEditor(first, inWindow: "win-a")
        model.requestProjectEditor(second, inWindow: "win-a")
        model.presentGatewayEditor(.new, inWindow: "win-a")

        XCTAssertEqual(model.activeModal(window: "win-a"), .projectEditor(first))
        XCTAssertFalse(model.isActiveModalMounted(inWindow: "win-a"))
        XCTAssertEqual(
            model.queuedModals(inWindow: "win-a").map(\.request),
            [.modal(.projectEditor(second)), .modal(.gatewayEditor(.new))]
        )

        // Wildcard dismissal must remove BOTH `first` (active, unmounted) and `second` (queued),
        // promoting the unrelated `.gatewayEditor(.new)` instead of promoting `second`.
        model.dismissProjectEditor(nil, inWindow: "win-a")
        XCTAssertNil(model.projectEditor(inWindow: "win-a"),
                     "wildcard dismissal must not promote a second matching queued project editor")
        XCTAssertEqual(model.activeModal(window: "win-a"), .gatewayEditor(.new),
                       "unrelated queued modal promotes cleanly after wildcard dismissal")
        XCTAssertTrue(model.queuedModals(inWindow: "win-a").isEmpty)
    }

    func testPendingCapabilityPollRefreshesDrainOnGatewayReconnect() async throws {
        try await connect()
        let scope = ProfileScope(gatewayId: "g1", profile: "default")
        model.setCapabilityScope(scope)
        await eventually("initial skills") { self.fake.calls("capabilitySkills").count >= 1 }

        // Disconnect and hold back a poll refresh while offline.
        model.disconnect(gatewayId: "g1")
        model.capabilityTasks.pendingPollRefresh.insert(.skills)
        model.capabilityActivityChanged()
        XCTAssertTrue(model.capabilityTasks.pendingPollRefresh.contains(.skills), "stays queued while disconnected")

        let skillsBefore = fake.calls("capabilitySkills").count
        await model.connect(gatewayId: "g1")
        await eventually("pending capability refresh drained") {
            self.model.capabilityTasks.pendingPollRefresh.isEmpty && self.fake.calls("capabilitySkills").count > skillsBefore
        }
    }

    func testBoundedFileReaderBatchStatsBeforeReadingAndEnforcesAggregateBudget() async throws {
        let dir = configDir.appendingPathComponent("batch-files")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let f1 = dir.appendingPathComponent("a.bin")
        let f2 = dir.appendingPathComponent("b.bin")
        let f3 = dir.appendingPathComponent("c.bin")
        let huge = dir.appendingPathComponent("huge.bin")
        try Data(repeating: 1, count: 400).write(to: f1)
        try Data(repeating: 2, count: 400).write(to: f2)
        try Data(repeating: 3, count: 400).write(to: f3)
        try Data(repeating: 4, count: 600).write(to: huge)

        // Per-file limit 500 B, total limit 1000 B, existing 100 B => remaining 900 B.
        // a (400) + b (400) fit (800 <= 900); c (400) exceeds remaining 100 B; huge (600) exceeds per-file 500 B.
        // Record every URL actually opened for reading to prove oversized/overflow files are never read.
        var readNames: [String] = []
        let batch = BoundedFileReader.readBatch(
            urls: [f1, f2, f3, huge],
            maxFileBytes: 500,
            maxTotalBytes: 1000,
            existingTotalBytes: 100,
            securityScoped: false,
            readFile: { url, limit in
                readNames.append(url.lastPathComponent)
                return try BoundedFileReader.read(url: url, maxBytes: limit)
            }
        )
        XCTAssertEqual(batch.files.map(\.name), ["a.bin", "b.bin"])
        XCTAssertEqual(readNames, ["a.bin", "b.bin"], "oversized and aggregate-overflow files must be refused by stat before reading")
        XCTAssertEqual(batch.errors.count, 2, "both aggregate-skip and per-file errors must be collected")
        XCTAssertTrue(batch.errors[0].contains("c.bin"))
        XCTAssertTrue(batch.errors[1].contains("huge.bin"))

        // Model-level 50 MB cap also refuses staging beyond ComposerAttachment.maxTotalBytes.
        let tab = UUID()
        model.addAttachment(ComposerAttachment(filename: "big1.bin", data: Data(count: 25 * 1024 * 1024)), to: tab)
        model.addAttachment(ComposerAttachment(filename: "big2.bin", data: Data(count: 25 * 1024 * 1024)), to: tab)
        XCTAssertEqual(model.attachments[tab]?.count, 2)
        model.addAttachment(ComposerAttachment(filename: "overflow.bin", data: Data(count: 1024)), to: tab)
        XCTAssertEqual(model.attachments[tab]?.count, 2, "must refuse staging past 50 MB aggregate cap")
        XCTAssertNotNil(model.lastError)

        // Aspect-fit thumbnail math preserves aspect ratio and never upscales small images.
        let wide = try XCTUnwrap(ImageThumbnailSize.aspectFit(pixelWidth: 1600, pixelHeight: 900, maxWidth: 780, maxHeight: 660))
        XCTAssertEqual(wide.width, 780)
        XCTAssertEqual(wide.height, 439)
        let small = try XCTUnwrap(ImageThumbnailSize.aspectFit(pixelWidth: 300, pixelHeight: 200, maxWidth: 780, maxHeight: 660))
        XCTAssertEqual(small.width, 300)
        XCTAssertEqual(small.height, 200)
    }

    func testStaleMemoryProviderConfigResponseIsDroppedWhenProviderChanges() async throws {
        try await connect()
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        let slowGate = Gate()
        fake.memoryProviderConfigGate = { @Sendable name in
            if name == "honcho" { await slowGate.wait() }
        }
        let first = Task { await model.openMemoryProviderConfig(name: "honcho") }
        await eventually("honcho config requested") { self.fake.calls("memoryProviderConfig g1 honcho").count == 1 }
        await model.openMemoryProviderConfig(name: "mem0")
        XCTAssertEqual(model.settings.memory.providerConfig?.value?.name, "mem0")
        await slowGate.release()
        await first.value
        fake.memoryProviderConfigGate = nil
        XCTAssertEqual(model.settings.memory.providerConfig?.value?.name, "mem0", "stale honcho answer must not overwrite mem0")
    }

    func testStaleEnvValidationIsDroppedWhenEditingAnotherKey() async throws {
        try await connect()
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        model.settings.providers.editingEnvKey = "OPENAI_API_KEY"
        let gate = Gate()
        fake.providerValidateGate = { @Sendable in await gate.wait() }
        let check = Task { await model.validateEnvCredential(key: "OPENAI_API_KEY", value: "sk-test") }
        await eventually("validation started") { self.fake.calls("providerValidate g1 OPENAI_API_KEY").count == 1 }
        // User moves on to editing another key before validation answers.
        model.settings.providers.editingEnvKey = "ANTHROPIC_API_KEY"
        await gate.release()
        _ = await check.value
        fake.providerValidateGate = nil
        XCTAssertNil(model.settings.providers.providerValidation, "stale validation for OPENAI_API_KEY must not show on ANTHROPIC_API_KEY")
    }

    func testOpenBotChatTabDropsSupersededResultOnRapidSwitch() async throws {
        try await connect()
        let p1 = FakeGatewayClient.profile("alpha")
        let p2 = FakeGatewayClient.profile("beta")
        fake.botRosters["g1"] = BotRoster(profiles: [p1, p2], botModeProtocol: true)
        await model.refreshBotRoster(gatewayId: "g1")
        let bots = model.botRoster
        let alpha = try XCTUnwrap(bots.first { $0.name == "alpha" })
        let beta = try XCTUnwrap(bots.first { $0.name == "beta" })

        fake.openBotChatDelay = .milliseconds(80)
        let t1 = Task { await model.openBotChatTab(alpha) }
        try? await Task.sleep(for: .milliseconds(15))
        fake.openBotChatDelay = nil
        let tab2 = await model.openBotChatTab(beta)
        let tab1 = await t1.value
        XCTAssertNotNil(tab2)
        // §3o.B round 2: alpha's tab is given at the tap; beta's tap closes it, so the phone pops
        // it, and alpha's answer never pushes a stale chat.
        let alphaTab = try XCTUnwrap(tab1)
        await eventually("both opens done") { model.botTasks.chatOpens.isEmpty }
        XCTAssertNil(model.tab(alphaTab), "superseded openBotChatTab must not leave alpha's tab to push")
        XCTAssertEqual(model.selectedTabId, tab2)
    }

    // MARK: - Capabilities

    func testTheCapabilityBannerShowsOneMessageAtATime() async {
        var state = CapabilitiesState()
        state.error = "Install failed"
        let afterError = state.bannerNonce
        state.notice = "Installed"
        XCTAssertNil(state.error, "a newer notice replaces the old failure")
        XCTAssertGreaterThan(state.bannerNonce, afterError)
        state.error = "Again"
        XCTAssertNil(state.notice)
    }

    func testMcpArgumentRowsKeepTheirIdentityWhenOneIsRemoved() async {
        var form = McpServerForm()
        form.arguments = ["--a", "--b", "--c"]
        let ids = form.argumentRows.map(\.id)
        form.argumentRows.remove(at: 1)
        XCTAssertEqual(form.argumentRows.map(\.id), [ids[0], ids[2]])
        XCTAssertEqual(form.arguments, ["--a", "--c"])
        form.arguments = ["--a", "--z"]
        XCTAssertEqual(form.argumentRows.map(\.id), [ids[0], ids[2]], "editing values keeps the rows")
    }

    // MARK: - Bot relay

    func testTheStoredRelayChoiceShowsFromLaunch() async throws {
        defaults.set(true, forKey: HermesAppModel.botRelayDefaultsKey)
        let relaunched = HermesAppModel(manager: try MultiGatewayManager(configDir: configDir.path), client: FakeGatewayClient(), defaults: defaults)
        XCTAssertTrue(relaunched.groups.relayEnabled)
        relaunched.shutdown()
    }

    // MARK: - Review Round 3 Regressions: Lifecycle Fencing

    func testLateCreateSessionAndSubmitAfterShutdownOrRemovalRespectLifecycleAndPreserveDrafts() async throws {
        // 1. Draft submit suspended in `createSession` across `shutdown()`: never creates session,
        // never submits prompt, and keeps the retained draft intact.
        try await connect()
        model.newSession(gatewayId: "g1")
        let draftTab = try XCTUnwrap(model.selectedTabId)
        model.setDraft("keep across shutdown", for: draftTab)

        let createGate = Gate()
        fake.createSessionGate = { @Sendable in await createGate.wait() }
        let pendingSubmit = Task { await model.submit("keep across shutdown", in: draftTab) }
        await eventually("createSession in flight") { self.fake.calls("createSession g1").count == 1 }

        model.shutdown()
        XCTAssertFalse(model.isConnected("g1"), "shutdown must mark gateways disconnected")
        await createGate.release()
        let ok = await pendingSubmit.value
        fake.createSessionGate = nil

        XCTAssertFalse(ok)
        XCTAssertTrue(model.sessions.isEmpty, "late createSession after shutdown must not create session state")
        XCTAssertTrue(fake.calls("submitPrompt").isEmpty, "late createSession after shutdown must not call submitPrompt")
        XCTAssertEqual(model.draft(for: draftTab), "keep across shutdown", "shutdown must preserve retained draft")

        // 2. Draft submit suspended in `createSession` across `removeGateway`: never recreates session or submits.
        let model2 = HermesAppModel(manager: try MultiGatewayManager(configDir: configDir.appendingPathComponent("m2").path), client: fake, defaults: defaults)
        defer { model2.shutdown() }
        try model2.addGateway(GatewayConfig(
            id: "g2", name: "G2", endpoint: "wss://g2.example/api/ws", authToken: nil, operatorName: "ops",
            isActive: true, mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil,
            sshRemotePort: nil, credentialKind: "session_token"
        ))
        await eventually("g2 connected") { model2.isConnected("g2") && model2.sidebar["g2"] != nil }
        model2.newSession(gatewayId: "g2")
        let tab2 = try XCTUnwrap(model2.selectedTabId)
        let createGate2 = Gate()
        fake.createSessionGate = { @Sendable in await createGate2.wait() }
        let submit2 = Task { await model2.submit("dropped on removal", in: tab2) }
        await eventually("g2 createSession in flight") { self.fake.calls("createSession g2").count == 1 }

        try model2.removeGateway(id: "g2")
        await createGate2.release()
        let ok2 = await submit2.value
        fake.createSessionGate = nil

        XCTAssertFalse(ok2)
        XCTAssertTrue(model2.sessions.isEmpty, "late createSession after removeGateway must not create session state")
        XCTAssertTrue(fake.calls("submitPrompt").isEmpty, "late createSession after removeGateway must not call submitPrompt")

        // 3. In-flight `submitPrompt` returning a receipt after `shutdown()` must preserve the retained draft.
        let model3 = HermesAppModel(manager: try MultiGatewayManager(configDir: configDir.appendingPathComponent("m3").path), client: fake, defaults: defaults)
        defer { model3.shutdown() }
        try model3.addGateway(GatewayConfig(
            id: "g3", name: "G3", endpoint: "wss://g3.example/api/ws", authToken: nil, operatorName: "ops",
            isActive: true, mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil,
            sshRemotePort: nil, credentialKind: "session_token"
        ))
        await eventually("g3 connected") { model3.isConnected("g3") && model3.sidebar["g3"] != nil }
        let tab3 = try XCTUnwrap(model3.openChat(gatewayId: "g3", session: FakeGatewayClient.summary("s3")))
        await eventually("s3 loaded") { model3.sessions[SessionRef(gatewayId: "g3", sessionId: "s3")]?.historyLoaded == true }
        model3.setDraft("retained draft", for: tab3)

        let submitGate = Gate()
        fake.submitPromptGate = { @Sendable in await submitGate.wait() }
        let submit3 = Task { await model3.submit("retained draft", in: tab3) }
        await eventually("submitPrompt in flight") { self.fake.calls("submitPrompt s3").count == 1 }
        model3.shutdown()
        await submitGate.release()
        let ok3 = await submit3.value
        fake.submitPromptGate = nil

        XCTAssertFalse(ok3)
        XCTAssertEqual(model3.draft(for: tab3), "retained draft", "late submitPrompt receipt after shutdown must not clear retained draft")
    }

    func testLateSidebarChatLoadBotWriteAndTelegramPairingStopAtLifecycleFence() async throws {
        try await connect()
        let scope = ProfileScope(gatewayId: "g1", profile: "default")
        model.selectSettingsScope(scope)

        // 1. Gate sidebar, chat resume, bot creation, and Telegram pairing simultaneously across shutdown().
        let sidebarGate = Gate()
        let resumeGate = Gate()
        let createProfileGate = Gate()
        let tgStartGate = Gate()
        fake.sidebarGate = { @Sendable in await sidebarGate.wait() }
        fake.resumeSessionGate = { @Sendable in await resumeGate.wait() }
        fake.createProfileGate = { @Sendable in await createProfileGate.wait() }
        fake.telegramOnboardingStartGate = { @Sendable in await tgStartGate.wait() }

        let sidebarBefore = fake.calls("sidebar g1").count
        let sidebarTask = Task { await model.refreshSidebar(gatewayId: "g1") }
        _ = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("late-load")))
        var botForm = BotForm(gatewayId: "g1")
        botForm.name = "nova"
        botForm.shape = "cloud"
        let createBotTask = Task { await model.createBot(botForm) }
        let tgTask = Task { await model.startTelegramOnboarding(botName: "helper", pollIntervalOverride: .milliseconds(5)) }

        await eventually("all four gated RPCs in flight") {
            self.fake.calls("sidebar g1").count == sidebarBefore + 1
                && self.fake.calls("resumeSession g1 late-load").count == 1
                && self.fake.calls("createProfile g1 nova").count == 1
                && self.fake.calls("telegramOnboardingStart g1 helper").count == 1
        }

        let cronBefore = fake.calls("cronJobs").count
        let topicsBefore = fake.calls("topicNames").count
        let processBefore = fake.calls("processList").count
        let metaBefore = fake.calls("saveBotMeta").count
        let avatarBefore = fake.calls("setProfileAvatar").count
        let openBotBefore = fake.calls("openBotChat").count
        let tgStatusBefore = fake.calls("telegramOnboardingStatus").count
        let tgCancelBefore = fake.calls("telegramOnboardingCancel").count

        model.shutdown()
        XCTAssertFalse(model.isConnected("g1"))

        await sidebarGate.release()
        await resumeGate.release()
        await createProfileGate.release()
        await tgStartGate.release()

        await sidebarTask.value
        _ = await createBotTask.value
        let tgStarted = await tgTask.value
        fake.sidebarGate = nil
        fake.resumeSessionGate = nil
        fake.createProfileGate = nil
        fake.telegramOnboardingStartGate = nil

        // Give any mistakenly spawned child tasks a chance to run.
        try? await Task.sleep(for: .milliseconds(30))

        XCTAssertFalse(tgStarted)
        XCTAssertEqual(fake.calls("cronJobs").count, cronBefore, "late sidebar after shutdown must not schedule cron queries")
        XCTAssertEqual(fake.calls("topicNames").count, topicsBefore, "late sidebar after shutdown must not query topic names")
        XCTAssertEqual(model.sessions[ref("late-load")]?.historyLoaded, false, "late resumeSession after shutdown must not populate session")
        XCTAssertNil(model.localCache.loadSession(ref("late-load")), "late resumeSession after shutdown must not write cache")
        XCTAssertEqual(fake.calls("processList").count, processBefore, "late resumeSession after shutdown must not query processes")
        XCTAssertEqual(fake.calls("saveBotMeta").count, metaBefore, "late createBot after shutdown must not write bot meta")
        XCTAssertEqual(fake.calls("setProfileAvatar").count, avatarBefore, "late createBot after shutdown must not upload avatar")
        XCTAssertEqual(fake.calls("openBotChat").count, openBotBefore, "late createBot after shutdown must not open bot chat")
        XCTAssertNil(model.settings.messaging.activeTelegramOnboarding, "late Telegram pairing after shutdown must not activate")
        XCTAssertNil(model.settingsTasks.telegramOnboardingPollTask, "late Telegram pairing after shutdown must not start poll task")
        XCTAssertEqual(fake.calls("telegramOnboardingStatus").count, tgStatusBefore)
        XCTAssertEqual(fake.calls("telegramOnboardingCancel").count, tgCancelBefore)

        // Direct post-shutdown refreshSidebar must also be a no-op.
        let sidebarAfterShutdown = fake.calls("sidebar g1").count
        await model.refreshSidebar(gatewayId: "g1")
        XCTAssertEqual(fake.calls("sidebar g1").count, sidebarAfterShutdown)
    }

    func testRoutineActionErrorsStayScopedToRoutinesWithoutTouchingGlobalLastError() async throws {
        try await connect()
        fake.botRosters["g1"] = BotRoster(profiles: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("scout")], botModeProtocol: true)
        fake.storedRoutines["g1/scout"] = [
            RoutineJob(
                jobId: "j1", name: "Morning digest", schedule: "every day", enabled: true, state: "scheduled",
                nextRunAt: nil, lastRunAt: nil, lastStatus: nil, promptPreview: "summarize", deliver: nil,
                model: nil, workdir: nil, repeat: nil, pausedReason: nil, lastFireError: nil, lastDeliveryError: nil
            ),
        ]
        await model.refreshBotRoster(gatewayId: "g1")
        let scout = try XCTUnwrap(model.bot("g1::scout"))
        await model.loadRoutines(scout)

        // 1. Failing a routine action stores the error on `bots.routineErrors[scout.id]` and never writes `model.lastError`.
        model.lastError = nil
        fake.fail["botRoutineAction"] = .Rpc(code: 500, message: "scheduler busy")
        await model.routineAction(scout.scope, jobId: "j1", action: .pause)
        XCTAssertNil(model.lastError, "routine errors must never touch the global RootQuestions error channel")
        XCTAssertEqual(
            model.bots.routineErrors[scout.id],
            "Could not update the routine: \(HermesError.Rpc(code: 500, message: "scheduler busy").hermesMessage)"
        )

        // 2. An unrelated global error stays untouched when routine actions fail or succeed.
        model.lastError = "unrelated gateway error"
        await model.routineAction(scout.scope, jobId: "j1", action: .pause)
        XCTAssertEqual(model.lastError, "unrelated gateway error")
        XCTAssertEqual(
            model.bots.routineErrors[scout.id],
            "Could not update the routine: \(HermesError.Rpc(code: 500, message: "scheduler busy").hermesMessage)"
        )

        // 3. A subsequent successful routine action clears the bot's routine error while leaving `model.lastError` alone.
        fake.fail["botRoutineAction"] = nil
        await model.routineAction(scout.scope, jobId: "j1", action: .pause)
        XCTAssertNil(model.bots.routineErrors[scout.id])
        XCTAssertEqual(model.lastError, "unrelated gateway error")

        // 4. Explicit dismissal cleanup clears any lingering routine error.
        model.bots.routineErrors[scout.id] = "transient"
        model.clearRoutineError(for: scout.id)
        XCTAssertNil(model.bots.routineErrors[scout.id])
    }

    func testRemoveGatewayPurgesActiveAndQueuedModalsWithoutAffectingSurvivingGateways() async throws {
        try await connect()
        let survivingTab = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("s1")))
        await eventually("s1 loaded") { self.model.sessions[self.ref("s1")]?.historyLoaded == true }
        model.showingChats([survivingTab], onScreen: survivingTab, window: "main")

        // 1. Add a removable SSH gateway whose SSH prompt becomes active, plus a queued project editor,
        // queued gateway editor, `chatToShow`, and a surviving gateway's queued prompts behind it.
        let sshGw = makeSshGateway("g-ssh")
        fake.sshOutcomes = [.passphraseRequired(keyId: "key-g-ssh")]
        try model.addGateway(sshGw)
        await eventually("g-ssh prompt") { self.model.sshPrompts["g-ssh"] != nil }
        XCTAssertEqual(model.activeModal(window: "main"), .sshPassphrase(gatewayId: "g-ssh"))

        let removedTab = try XCTUnwrap(model.openChat(gatewayId: "g-ssh", session: FakeGatewayClient.summary("s-ssh")))
        model.chatToShow = removedTab
        let removedScope = ProfileScope(gatewayId: "g-ssh", profile: "default")
        let survivingScope = ProfileScope(gatewayId: "g1", profile: "default")
        model.projectEditor = .create(removedScope)
        model.presentGatewayEditor(.edit(gatewayId: "g-ssh"), inWindow: "main")
        model.projectFolders = ProjectFoldersRequest(scope: survivingScope, projectId: "p1", name: "Keep")

        let survivingSsh = makeSshGateway("g-keep")
        fake.sshOutcomes = [.hostKeyUnknown(algorithm: "ssh-ed25519", fingerprintSha256: "SHA256:keep")]
        try model.addGateway(survivingSsh)
        await eventually("g-keep prompt") { self.model.sshPrompts["g-keep"] != nil }

        // Also queue a second removable gateway's prompt purely in `win`'s queue.
        let queuedRemovedSsh = makeSshGateway("g-queued-drop")
        fake.sshOutcomes = [.passphraseRequired(keyId: "key-g-queued-drop")]
        try model.addGateway(queuedRemovedSsh)
        await eventually("g-queued-drop prompt") { self.model.sshPrompts["g-queued-drop"] != nil }

        // Removing `g-queued-drop` purges its queued prompt without touching active `g-ssh`.
        try model.removeGateway(id: "g-queued-drop")
        XCTAssertEqual(model.activeModal(window: "main"), .sshPassphrase(gatewayId: "g-ssh"))
        XCTAssertFalse(model.queuedModals(inWindow: "main").contains { $0.request.gatewayId == "g-queued-drop" })
        model.modalDidAppear(.sshPassphrase(gatewayId: "g-ssh"), window: "main")

        // Removing `g-ssh` purges its mounted active SSH prompt, queued project editor, queued gateway editor,
        // tabs, sessions, and `chatToShow` without spawning resume calls or dropping surviving prompts.
        let resumesBefore = fake.calls("resumeSession g-ssh").count
        try model.removeGateway(id: "g-ssh")

        XCTAssertNil(model.activeModal(window: "main"), "active modal for removed gateway clears without advancing before onDismiss")
        XCTAssertNil(model.chatToShow, "removeGateway must not keep chatToShow pointing at a deleted tab")
        XCTAssertNil(model.projectEditor)
        XCTAssertNil(model.tab(removedTab))
        XCTAssertFalse(model.queuedModals(inWindow: "main").contains { $0.request.gatewayId == "g-ssh" })
        XCTAssertEqual(fake.calls("resumeSession g-ssh").count, resumesBefore)

        // Surviving queued prompts advance cleanly in priority order on `modalDidDismiss`.
        model.modalDidDismiss(window: "main")
        XCTAssertEqual(model.activeModal(window: "main"), .sshHostKey(gatewayId: "g-keep", changed: false))
        model.modalDidAppear(.sshHostKey(gatewayId: "g-keep", changed: false), window: "main")
        model.cancelSshPrompt(gatewayId: "g-keep")
        model.modalDidDismiss(window: "main")
        XCTAssertEqual(model.activeModal(window: "main"), .projectFolders(ProjectFoldersRequest(scope: survivingScope, projectId: "p1", name: "Keep")))
    }

    func testLateBranchAndSlashFollowUpsStopAtLifecycleFenceAfterRemovalOrShutdown() async throws {
        try await connect()
        _ = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("s1")))
        await eventually("s1 loaded") { self.model.sessions[self.ref("s1")]?.historyLoaded == true }
        let target = model.target(ref("s1"), profile: "default", title: "Root")

        // 1. Late `branchSession` returning after `removeGateway` must not resurrect a dead tab or session.
        let branchGate = Gate()
        fake.branchSessionGate = { @Sendable in await branchGate.wait() }
        let branchTask = Task { await model.branch(target, throughRowId: 41) }
        await eventually("branchSession in flight") { !self.fake.calls("branchSession").isEmpty }

        try model.removeGateway(id: "g1")
        await branchGate.release()
        await branchTask.value
        fake.branchSessionGate = nil

        XCTAssertTrue(model.tabs.isEmpty, "late branch completion must not create a tab for a removed gateway")
        XCTAssertTrue(model.sessions.isEmpty, "late branch completion must not create a session for a removed gateway")
        XCTAssertNil(model.lastError)

        // 2. Late `slashExec` ("prefill" and "alias") and cancelled `ensureSession` on shutdown must not
        // mutate drafts, recurse into aliases, or pollute `lastError`.
        try await connect()
        let tab2 = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("s2")))
        await eventually("s2 loaded") { self.model.sessions[self.ref("s2")]?.historyLoaded == true }
        model.setDraft("keep my draft", for: tab2)

        let slashGate = Gate()
        fake.slashOutcome = SlashOutcome(kind: "prefill", output: nil, message: "stale prefill", notice: nil, warning: nil, confirmRequired: false)
        fake.slashExecGate = { @Sendable in await slashGate.wait() }
        let slashTask = Task { await model.runSlash("/status", in: tab2) }
        await eventually("slashExec in flight") { !self.fake.calls("slashExec /status").isEmpty }

        // Also hold a draft tab in `ensureSession` (`createSessionGate`) for `/btw` to verify
        // `CancellationError` on shutdown does not pollute `lastError`.
        let draftTab = try XCTUnwrap(model.startChat(gatewayId: "g1"))
        let createGate = Gate()
        fake.createSessionGate = { @Sendable in await createGate.wait() }
        let btwTask = Task { await model.runSlash("/btw check status", in: draftTab) }
        await eventually("createSession in flight for /btw") { !self.fake.calls("createSession").isEmpty }

        model.lastError = nil
        model.shutdown()
        await slashGate.release()
        await createGate.release()
        await slashTask.value
        await btwTask.value
        fake.slashExecGate = nil
        fake.createSessionGate = nil

        XCTAssertEqual(model.draft(for: tab2), "keep my draft", "late slash prefill after shutdown must not alter draft")
        XCTAssertNil(model.lastError, "shutdown cancellation in slash/ensureSession must not write lastError")
        XCTAssertTrue(fake.calls("promptBtw").isEmpty, "cancelled /btw ensureSession must not call promptBtw")
    }

    func testWorkspaceAndProcessDetailShareOneCoalescedActivityPoll() async throws {
        try await connect()
        _ = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("s1")))
        await eventually("s1 loaded") { self.model.sessions[self.ref("s1")]?.historyLoaded == true }
        let target = model.target(ref("s1"), profile: "default", title: "Work")

        let baselineSubagents = fake.calls("subagentList s1").count
        // Simulate WorkspaceProcessesPane and ProcessOutputView both subscribing concurrently.
        let workspacePoll = Task { await model.pollWorkspaceActivity(target, every: .milliseconds(40)) }
        let detailPoll = Task { await model.pollWorkspaceActivity(target, every: .milliseconds(40)) }

        await eventually("both subscribers registered on one poller") {
            self.model.workspaceActivityPollers[self.ref("s1")]?.subscribers.count == 2
        }
        let poller = try XCTUnwrap(model.workspaceActivityPollers[ref("s1")])
        XCTAssertEqual(poller.subscribers.count, 2)
        XCTAssertEqual(model.workspaceActivityPollers.count, 1, "two overlapping subscribers must share one poller")

        // Wait deterministically for the single shared poller to tick instead of a fixed sleep.
        await eventually("shared poller ticked with two subscribers") {
            self.fake.calls("subagentList s1").count > baselineSubagents
        }
        XCTAssertTrue(self.model.workspaceActivityPollers[ref("s1")] === poller)
        XCTAssertEqual(poller.subscribers.count, 2)

        // Leaving ProcessOutputView keeps the single poller alive for WorkspaceProcessesPane.
        detailPoll.cancel()
        await detailPoll.value
        XCTAssertEqual(model.workspaceActivityPollers[ref("s1")]?.subscribers.count, 1)
        let ticksBeforeLeave = fake.calls("subagentList s1").count
        await eventually("shared poller keeps ticking for remaining subscriber") {
            self.fake.calls("subagentList s1").count > ticksBeforeLeave
        }

        // Leaving WorkspaceProcessesPane cancels and removes the shared poller cleanly.
        workspacePoll.cancel()
        await workspacePoll.value
        XCTAssertNil(model.workspaceActivityPollers[ref("s1")])
        XCTAssertNil(poller.task, "shared poll task must be cancelled and cleared when last subscriber leaves")
    }
}
