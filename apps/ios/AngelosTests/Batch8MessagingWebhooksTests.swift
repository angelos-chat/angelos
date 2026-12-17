import Foundation
import HermesCore
import Observation
import XCTest
@testable import Angelos

/// Set from an `withObservationTracking` change handler.
private final class ObservedFlag: @unchecked Sendable {
    var fired = false
}

@MainActor
final class Batch8MessagingWebhooksTests: XCTestCase {
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!
    private var suiteName: String!
    private var defaults: UserDefaults!
    private var configDir: URL!
    private var openedUrls: [URL] = []

    override func setUp() async throws {
        fake = FakeGatewayClient()
        openedUrls = []
        suiteName = "test.batch8.messagingwebhooks.\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suiteName)!
        configDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("hermes-msgwh-tests-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: configDir, withIntermediateDirectories: true)
        let manager = try MultiGatewayManager(configDir: configDir.path)
        model = HermesAppModel(manager: manager, client: fake, defaults: defaults)
        model.openInBrowser = { [weak self] url in
            self?.openedUrls.append(url)
        }
        try model.addGateway(GatewayConfig(
            id: "g1",
            name: "G1",
            endpoint: "ws://127.0.0.1:8642/api/ws",
            authToken: nil,
            operatorName: "ops",
            isActive: true,
            mode: "remote",
            sshHost: nil,
            sshUser: nil,
            sshPort: nil,
            sshKeyPath: nil,
            sshRemotePort: nil,
            credentialKind: "session_token"
        ))
        await eventually("g1 connected") { self.model.isConnected("g1") && self.model.sidebar["g1"] != nil }
    }

    override func tearDown() async throws {
        model.shutdown()
        defaults.removePersistentDomain(forName: suiteName)
        if let configDir {
            try? FileManager.default.removeItem(at: configDir)
        }
        model = nil
        fake = nil
    }

    func testMessagingPlatformsSecretWipeAllowlistTestPostureAnd409Conflict() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadSettingsMessaging(force: true)

        let platforms = try XCTUnwrap(model.settings.messaging.platforms?.value)
        let telegram = try XCTUnwrap(platforms.first(where: { $0.id == "telegram" }))
        let tokenVar = try XCTUnwrap(telegram.envVars.first(where: { $0.key == "TELEGRAM_BOT_TOKEN" }))
        XCTAssertTrue(tokenVar.isSet)
        XCTAssertEqual(tokenVar.value, "")
        XCTAssertEqual(tokenVar.redactedPreview, "1234••••90")
        XCTAssertNil(model.settings.messaging.edits["telegram"]?["TELEGRAM_BOT_TOKEN"])
        // Team Relay offers the platforms the gateway marks `relay_fronted` (`messaging.py:303`).
        XCTAssertEqual(model.settings.messaging.relayFrontedPlatforms.map(\.id), ["telegram"])

        // Allowlist chip helpers + password replacement wiped immediately on save (`Owner Decision 3`).
        model.addMessagingAllowlistEntry(platformId: "telegram", key: "TELEGRAM_ALLOWED_USERS", rawEntry: "333333, 222222")
        XCTAssertEqual(
            model.messagingAllowlistEntries(platformId: "telegram", key: "TELEGRAM_ALLOWED_USERS"),
            ["111111", "222222", "333333"]
        )
        model.removeMessagingAllowlistEntry(platformId: "telegram", key: "TELEGRAM_ALLOWED_USERS", entry: "111111")
        model.setMessagingEdit(platformId: "telegram", key: "TELEGRAM_BOT_TOKEN", value: "tg_bot_secret_999")

        let saved = await model.saveMessagingPlatformEnv(telegram)
        XCTAssertTrue(saved)
        XCTAssertNil(model.settings.messaging.edits["telegram"]?["TELEGRAM_BOT_TOKEN"])
        XCTAssertFalse(fake.calls.contains(where: { $0.contains("tg_bot_secret_999") }))
        XCTAssertEqual(
            fake.fakeMessagingSubmittedEnv(platformId: "telegram").first(where: { $0.key == "TELEGRAM_BOT_TOKEN" })?.value,
            "tg_bot_secret_999"
        )
        XCTAssertTrue(model.settings.messaging.notice?.contains("Restart the gateway manually") == true)

        // Pane change wipes unsaved transient password drafts (`Owner Decision 3`).
        model.setMessagingEdit(platformId: "telegram", key: "TELEGRAM_BOT_TOKEN", value: "tg_unsaved_secret_abc")
        model.handleSettingsPaneChanged(.webhooks)
        XCTAssertNil(model.settings.messaging.edits["telegram"]?["TELEGRAM_BOT_TOKEN"])

        // Destructive confirm required before clearing a stored secret (`Owner Decision 2`).
        let refreshedTelegram = try XCTUnwrap(model.settings.messaging.platforms?.value?.first(where: { $0.id == "telegram" }))
        model.requestClearMessagingPlatformEnv(platform: refreshedTelegram, envVar: tokenVar)
        let clearTarget = try XCTUnwrap(model.settings.messaging.pendingClearEnv)
        // The dialog clears the pending value as it closes, before the confirm Task runs.
        model.settings.messaging.pendingClearEnv = nil
        let clearedSecretOk = await model.confirmClearMessagingPlatformEnv(clearTarget)
        XCTAssertTrue(clearedSecretOk)
        let clearedToken = try XCTUnwrap(
            model.settings.messaging.platforms?.value?
                .first(where: { $0.id == "telegram" })?
                .envVars.first(where: { $0.key == "TELEGRAM_BOT_TOKEN" })
        )
        XCTAssertFalse(clearedToken.isSet)

        // Test connection surfaces auth posture & docs URL opens externally (`Owner Decision 4`).
        let testResult = await model.testMessagingPlatform(refreshedTelegram)
        XCTAssertEqual(testResult?.authPosture, "allowlist")
        if let docsUrl = refreshedTelegram.docsUrl {
            XCTAssertTrue(model.openValidatedExternalUrl(docsUrl))
            XCTAssertEqual(openedUrls.last?.absoluteString, docsUrl)
        }

        // 409 multiplex conflict surfaces cleanly on toggle without mutating state.
        fake.configureSlice6MessagingConflict("Bot token is already active on another profile (409)")
        let toggleOk = await model.toggleMessagingPlatformEnabled(refreshedTelegram, enabled: false)
        XCTAssertFalse(toggleOk)
        XCTAssertTrue(model.settings.messaging.error?.contains("409") == true)
    }

    func testTeamRelayPortalModePollAndUnlinkConfirm() async throws {
        fake.configureSlice6RelayPortalMode(
            gatewayId: "g1",
            profile: "default",
            portalUrl: "https://portal.example.com/relay"
        )
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadSettingsMessaging(force: true)

        let portalState = try XCTUnwrap(model.settings.messaging.relayLinks?.value)
        XCTAssertEqual(portalState.managedBy, "portal")
        if let portalUrl = portalState.portalUrl {
            XCTAssertTrue(model.openValidatedExternalUrl(portalUrl))
            XCTAssertEqual(openedUrls.last?.absoluteString, "https://portal.example.com/relay")
        }

        fake.configureSlice6RelayGatewayMode(
            gatewayId: "g1",
            profile: "default",
            // Upstream's states: `pending`, then `inactive` once used (`types/hermes.ts:415-419`).
            pollStates: [
                RelayLinkCodeState(code: "LINK-1234", state: "pending"),
                RelayLinkCodeState(code: "LINK-1234", state: "inactive"),
            ]
        )
        await model.loadSettingsMessaging(force: true)
        let started = await model.startRelayLink(platform: "telegram", pollIntervalOverride: .milliseconds(10))
        XCTAssertTrue(started)
        XCTAssertEqual(model.settings.messaging.activeRelayLink?.platformName, "Telegram")

        await eventually("relay link completes via poll") {
            let accounts = self.model.settings.messaging.relayLinks?.value?.platforms.flatMap(\.accounts) ?? []
            return self.model.settings.messaging.activeRelayLink == nil
                && accounts.contains(where: { $0.platformUserId == "445566" })
        }
        XCTAssertEqual(model.settings.messaging.notice, "Telegram account linked. Message the bot to talk to your agent.")

        let linked = try XCTUnwrap(
            model.settings.messaging.relayLinks?.value?.platforms.flatMap(\.accounts)
                .first(where: { $0.platformUserId == "445566" })
        )
        model.requestUnlinkRelayAccount(linked)
        let unlinkTarget = try XCTUnwrap(model.settings.messaging.pendingUnlinkRelay)
        XCTAssertFalse(fake.calls.contains(where: { $0.hasPrefix("messagingRelayUnlink") }))
        model.settings.messaging.pendingUnlinkRelay = nil
        let unlinkedOk = await model.confirmUnlinkRelayAccount(unlinkTarget)
        XCTAssertTrue(unlinkedOk)
        XCTAssertTrue(fake.calls.contains("messagingRelayUnlink g1 telegram 445566"))

        // `inactive` with no new account: the code was not used (`relay-link.tsx:155-164`).
        fake.configureSlice6RelayGatewayMode(
            gatewayId: "g1",
            profile: "default",
            pollStates: [RelayLinkCodeState(code: "LINK-1234", state: "inactive")],
            redeemsCode: false
        )
        _ = await model.startRelayLink(platform: "telegram", pollIntervalOverride: .milliseconds(10))
        await eventually("unused code ends the wait") { self.model.settings.messaging.activeRelayLink == nil }
        XCTAssertTrue(model.settings.messaging.notice?.contains("no new account appeared") == true)

        // `refused` ends it with an error.
        fake.configureSlice6RelayGatewayMode(
            gatewayId: "g1",
            profile: "default",
            pollStates: [RelayLinkCodeState(code: "LINK-1234", state: "refused")]
        )
        _ = await model.startRelayLink(platform: "telegram", pollIntervalOverride: .milliseconds(10))
        await eventually("refused code ends the wait") { self.model.settings.messaging.activeRelayLink == nil }
        XCTAssertEqual(model.settings.messaging.error, "Telegram refused the link. Get a new code and try again.")
    }

    func testTelegramOnboardingPollAllowlistValidationApplyAnd410Expiry() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        fake.configureSlice6TelegramPollSequence(
            pairingId: "tg-onb-1",
            // Upstream's statuses: `waiting`, then `ready` (`messaging.py:906-926`).
            statuses: [
                TelegramOnboardingStatus(status: "waiting", botUsername: nil, ownerUserId: nil, errorMessage: nil),
                TelegramOnboardingStatus(status: "ready", botUsername: "hermes_demo_bot", ownerUserId: "555666777", errorMessage: nil),
            ]
        )

        let started = await model.startTelegramOnboarding(botName: "DemoBot", pollIntervalOverride: .milliseconds(10))
        XCTAssertTrue(started)
        XCTAssertEqual(model.settings.messaging.activeTelegramOnboarding?.status.status, "waiting")
        XCTAssertEqual(model.settings.messaging.activeTelegramOnboarding?.canApply, false)
        await eventually("telegram onboarding reaches ready") {
            self.model.settings.messaging.activeTelegramOnboarding?.status.status == "ready"
        }
        // Apply opens, and polling stops at `ready`.
        XCTAssertEqual(model.settings.messaging.activeTelegramOnboarding?.canApply, true)
        let polls = fake.calls("telegramOnboardingStatus").count
        try? await Task.sleep(for: .milliseconds(100))
        XCTAssertEqual(fake.calls("telegramOnboardingStatus").count, polls, "no polling after ready")

        // Auto-seeded ownerUserId + rejects non-numeric ID + accepts valid ID.
        XCTAssertEqual(model.settings.messaging.activeTelegramOnboarding?.allowedUserIds, ["555666777"])
        model.addTelegramOnboardingAllowedUserId("not-numeric")
        XCTAssertNotNil(model.settings.messaging.activeTelegramOnboarding?.validationError)
        model.addTelegramOnboardingAllowedUserId("987654321")
        XCTAssertNil(model.settings.messaging.activeTelegramOnboarding?.validationError)
        XCTAssertEqual(model.settings.messaging.activeTelegramOnboarding?.allowedUserIds, ["555666777", "987654321"])

        // Apply sets manual restart notice (`Owner Decision 1`, no auto-restart).
        let appliedOk = await model.applyTelegramOnboarding()
        XCTAssertTrue(appliedOk)
        XCTAssertNil(model.settings.messaging.activeTelegramOnboarding)
        XCTAssertTrue(model.settings.messaging.notice?.contains("Restart the gateway manually") == true)

        // 410 expiry during poll marks session expired and halts polling.
        fake.configureSlice6TelegramPollSequence(pairingId: "tg-onb-1", statuses: [], expireOnPoll: true)
        let restartedOk = await model.startTelegramOnboarding(botName: "Expiring", pollIntervalOverride: .milliseconds(10))
        XCTAssertTrue(restartedOk)
        await eventually("telegram onboarding handles 410 expiry") {
            self.model.settings.messaging.activeTelegramOnboarding?.status.status == "expired"
        }

        // Past its expiry the gateway drops the pairing and answers 404: the sheet says so instead
        // of polling on (`messaging.py:841-861`, `telegram-qr-setup.tsx:131-140`).
        fake.configureSlice6TelegramPollSequence(
            pairingId: "tg-onb-1", statuses: [], notFoundOnPoll: true, expiresAt: "2020-01-01T00:00:00Z"
        )
        _ = await model.startTelegramOnboarding(botName: nil, pollIntervalOverride: .milliseconds(10))
        await eventually("an expired pairing stops") {
            self.model.settings.messaging.activeTelegramOnboarding?.status.status == "expired"
        }

        // Before its expiry a failed poll keeps waiting, with desktop's hint.
        fake.configureSlice6TelegramPollSequence(pairingId: "tg-onb-1", statuses: [], notFoundOnPoll: true)
        _ = await model.startTelegramOnboarding(botName: nil, pollIntervalOverride: .milliseconds(10))
        await eventually("a failed poll shows the hint") {
            self.model.settings.messaging.activeTelegramOnboarding?.status.errorMessage?
                .hasPrefix("Still waiting for Telegram") == true
        }
        XCTAssertEqual(model.settings.messaging.activeTelegramOnboarding?.status.status, "waiting")
        await model.cancelTelegramOnboarding()
        XCTAssertTrue(fake.calls.contains("telegramOnboardingCancel g1 tg-onb-1"))
    }

    func testPairingApprove429LockoutRevokeClearConfirmAndScopeGuard() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadSettingsMessaging(force: true)

        let pending = try XCTUnwrap(model.settings.messaging.pairing?.value?.pending)
        XCTAssertEqual(pending.count, 2)
        let firstReq = try XCTUnwrap(pending.first(where: { $0.requestId == "req-1" }))
        let approvedOk = await model.approvePairingRequest(firstReq)
        XCTAssertTrue(approvedOk)
        XCTAssertTrue(fake.calls.contains("pairingApprove g1 telegram req-1"))
        XCTAssertEqual(model.settings.messaging.pairing?.value?.pending.count, 1)

        // 429 lockout surfaces visibly on retry.
        fake.configureSlice6PairingLockout("Too many pairing approval attempts (429)")
        let secondReq = try XCTUnwrap(model.settings.messaging.pairing?.value?.pending.first)
        let lockoutOk = await model.approvePairingRequest(secondReq)
        XCTAssertFalse(lockoutOk)
        XCTAssertTrue(model.settings.messaging.error?.contains("429") == true)
        fake.configureSlice6PairingLockout(nil)

        // Destructive confirm required before revoke & clear pending (`Owner Decision 2`).
        let approvedUser = try XCTUnwrap(model.settings.messaging.pairing?.value?.approved.first)
        model.requestRevokePairing(approvedUser)
        XCTAssertFalse(fake.calls.contains(where: { $0.hasPrefix("pairingRevoke") }))
        let revokeTarget = try XCTUnwrap(model.settings.messaging.pendingRevokePairing)
        // The dialog clears the pending value as it closes, before the confirm Task runs.
        model.settings.messaging.pendingRevokePairing = nil
        let revokedOk = await model.confirmRevokePairing(revokeTarget)
        XCTAssertTrue(revokedOk)
        XCTAssertTrue(fake.calls.contains("pairingRevoke g1 discord 777001"))

        model.requestClearPendingPairing(platform: "telegram")
        XCTAssertFalse(fake.calls.contains(where: { $0.hasPrefix("pairingClearPending") }))
        let clearTarget = try XCTUnwrap(model.settings.messaging.pendingClearPendingPlatform)
        model.settings.messaging.pendingClearPendingPlatform = nil
        let clearedOk = await model.confirmClearPendingPairing(clearTarget)
        XCTAssertTrue(clearedOk)
        XCTAssertTrue(fake.calls.contains("pairingClearPending g1 telegram"))
        XCTAssertEqual(model.settings.messaging.pairing?.value?.pending.count, 0)

        // Stale in-flight load is discarded across scope changes.
        fake.configureSlice6Delay(.milliseconds(120))
        let staleLoad = Task { await self.model.loadSettingsMessaging(force: true) }
        try? await Task.sleep(for: .milliseconds(15))
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "work"))
        await staleLoad.value
        XCTAssertNil(model.settings.messaging.platforms)
        fake.configureSlice6Delay(nil)
    }

    func testWebhooksEnableCreateOneTimeSecretWipeAndDeleteConfirm() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadSettingsWebhooks(force: true)

        let initial = try XCTUnwrap(model.settings.webhooks.webhooks?.value)
        XCTAssertFalse(initial.enabled)
        let enabledOk = await model.enableWebhooks()
        XCTAssertTrue(enabledOk)
        XCTAssertTrue(model.settings.webhooks.webhooks?.value?.enabled == true)
        XCTAssertTrue(model.settings.webhooks.notice?.contains("Restart the gateway manually") == true)

        // Validation rejects empty prompt unless deliverOnly == true.
        model.openCreateWebhookSheet()
        // Desktop's and the server's default target (`webhooks/index.tsx:127`, `ops.py:228`).
        XCTAssertEqual(model.settings.webhooks.createDraft.deliver, "log")
        model.settings.webhooks.createDraft.name = "github-ci"
        model.settings.webhooks.createDraft.deliverOnly = false
        model.settings.webhooks.createDraft.prompt = ""
        let invalidCreate = await model.createWebhook()
        XCTAssertFalse(invalidCreate)
        XCTAssertNotNil(model.settings.webhooks.error)

        model.settings.webhooks.createDraft.eventsText = "push, pull_request"
        model.settings.webhooks.createDraft.prompt = "Summarize event {{payload.ref}}"
        let createdOk = await model.createWebhook()
        XCTAssertTrue(createdOk)
        XCTAssertEqual(
            model.settings.webhooks.webhooks?.value?.subscriptions.first(where: { $0.name == "github-ci" })?.deliver,
            "log"
        )

        // One-time secret shown on creation, never logged in fake calls, wiped on pane change (`Owner Decision 3`).
        XCTAssertEqual(model.settings.webhooks.createdSecret?.secret, "whsec_one_time_secret_777")
        XCTAssertFalse(fake.calls.contains(where: { $0.contains("whsec_one_time_secret_777") }))
        model.handleSettingsPaneChanged(.messaging)
        XCTAssertNil(model.settings.webhooks.createdSecret)

        // Toggle enabled & destructive delete confirm (`Owner Decision 2`).
        let toggledOk = await model.toggleWebhookEnabled(name: "github-ci", enabled: false)
        XCTAssertTrue(toggledOk)
        let updatedRoute = try XCTUnwrap(
            model.settings.webhooks.webhooks?.value?.subscriptions.first(where: { $0.name == "github-ci" })
        )
        XCTAssertFalse(updatedRoute.enabled)

        model.requestDeleteWebhook(name: "github-ci")
        XCTAssertFalse(fake.calls.contains(where: { $0.hasPrefix("webhookDelete") }))
        let deleteTarget = try XCTUnwrap(model.settings.webhooks.pendingDeleteName)
        // The dialog clears the pending value as it closes, before the confirm Task runs.
        model.settings.webhooks.pendingDeleteName = nil
        let deletedOk = await model.confirmDeleteWebhook(deleteTarget)
        XCTAssertTrue(deletedOk)
        XCTAssertTrue(model.settings.webhooks.webhooks?.value?.subscriptions.isEmpty == true)

        // A write never moves to another scope: with the confirmed scope gone it does nothing
        // (`settingsWriteScope()`).
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "ghost-profile"))
        let ghostDelete = await model.confirmDeleteWebhook("github-ci")
        XCTAssertFalse(ghostDelete)
        XCTAssertEqual(model.settings.scope?.profile, "ghost-profile")
        XCTAssertEqual(fake.calls("webhookDelete").count, 1)

        // Old gateway unavailability (`Owner Decision 5`).
        fake.configureSlice6WebhooksUnavailable(true)
        await model.loadSettingsWebhooks(force: true)
        if case .failed(let msg) = model.settings.webhooks.webhooks {
            XCTAssertTrue(msg.contains("too old"))
        } else {
            XCTFail("Expected failed webhooks load for old gateway")
        }
    }

    /// `platforms.changed` / `pairing.changed` reach an open Messaging page (the ticks are observed),
    /// and each re-reads only its part, keeping what the user is typing (`messaging/index.tsx:294-313`).
    func testLiveChangeEventsRefreshOnlyTheirPartAndKeepDrafts() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadSettingsMessaging(force: true)

        let platformsSeen = ObservedFlag()
        withObservationTracking { _ = model.platformsChangeTick["g1"] } onChange: { platformsSeen.fired = true }
        model.apply(.gateway(gatewayId: "g1", type: "platforms.changed", payloadJson: "{}"))
        XCTAssertTrue(platformsSeen.fired, "the page sees platforms.changed")
        let pairingSeen = ObservedFlag()
        withObservationTracking { _ = model.pairingChangeTick["g1"] } onChange: { pairingSeen.fired = true }
        model.apply(.gateway(gatewayId: "g1", type: "pairing.changed", payloadJson: "{}"))
        XCTAssertTrue(pairingSeen.fired, "the page sees pairing.changed")

        model.setMessagingEdit(platformId: "telegram", key: "TELEGRAM_BOT_TOKEN", value: "tg_typing_secret")
        model.setMessagingEdit(platformId: "telegram", key: "TELEGRAM_ALLOWED_USERS", value: "111111,999999")
        let settingsReads = { (from: Int) in
            self.fake.calls.dropFirst(from).filter { $0.hasPrefix("messaging") || $0.hasPrefix("pairing") }
        }
        let before = fake.calls.count
        await model.refreshMessagingPlatforms()
        XCTAssertEqual(settingsReads(before), ["messagingPlatformsList g1 default"])
        XCTAssertEqual(model.settings.messaging.edits["telegram"]?["TELEGRAM_BOT_TOKEN"], "tg_typing_secret")
        XCTAssertEqual(model.settings.messaging.edits["telegram"]?["TELEGRAM_ALLOWED_USERS"], "111111,999999")

        let mid = fake.calls.count
        await model.refreshMessagingPairing()
        XCTAssertEqual(settingsReads(mid), ["pairingList g1 default"])
        model.settings.messaging.clearSecretDrafts()
    }

    private func eventually(_ message: String, timeoutSeconds: Double = 3.0, _ cond: @escaping () -> Bool) async {
        let deadline = Date().addingTimeInterval(timeoutSeconds)
        while !cond(), Date() < deadline {
            try? await Task.sleep(for: .milliseconds(20))
        }
        XCTAssertTrue(cond(), "Timed out waiting for: \(message)")
    }
}
