import Foundation
import HermesCore
import XCTest
@testable import Angelos

@MainActor
final class Batch8VaultBillingTests: XCTestCase {
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!
    private var suiteName: String!
    private var defaults: UserDefaults!
    private var configDir: URL!
    private var openedUrls: [URL] = []

    override func setUp() async throws {
        fake = FakeGatewayClient()
        openedUrls = []
        suiteName = "test.batch8.vaultbilling.\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suiteName)!
        configDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("hermes-vb-tests-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: configDir, withIntermediateDirectories: true)
        let manager = try MultiGatewayManager(configDir: configDir.path)
        model = HermesAppModel(manager: manager, client: fake, defaults: defaults)
        model.openInBrowser = { [weak self] url in
            self?.openedUrls.append(url)
        }
        fake.sidebarRows["g1"] = ["default", "free", "work"].map {
            ProfileSessions(profile: FakeGatewayClient.profile($0), sessions: [], error: nil)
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

    private func eventually(_ message: String, timeoutSeconds: Double = 3.0, _ cond: @escaping () -> Bool) async {
        let deadline = Date().addingTimeInterval(timeoutSeconds)
        while Date() < deadline {
            if cond() { return }
            try? await Task.sleep(for: .milliseconds(20))
        }
        XCTFail("Timed out waiting for: \(message)")
    }

    func testVaultUnlockWipesPasswordImmediatelyAddValidatesAndPaneSwitchScrubsSecrets() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))

        await model.loadVaultPane()
        guard case .loaded(let initial) = model.settings.vault.items else {
            return XCTFail("Expected vault items loaded")
        }
        XCTAssertEqual(initial.map(\.label), ["GitHub"])
        let bw = try XCTUnwrap(model.settings.vault.sources.first(where: { $0.name == "bitwarden" }))
        XCTAssertFalse(bw.unlocked)

        // Unlock with wrong password wipes unlockPassword immediately (`Owner Decision 3`) and keeps error inline.
        model.beginUnlockVaultSource(bw)
        model.settings.vault.unlockPassword = "wrong-pw-never-retained"
        await model.submitVaultUnlock()
        XCTAssertTrue(model.settings.vault.unlockPassword.isEmpty)
        XCTAssertNotNil(model.settings.vault.unlockError)

        // Unlock with valid password, verify status flips, then lock again.
        model.settings.vault.unlockPassword = "correct-bw-pw"
        await model.submitVaultUnlock()
        XCTAssertTrue(model.settings.vault.unlockPassword.isEmpty)
        XCTAssertNil(model.settings.vault.unlockTargetName)
        XCTAssertTrue(model.settings.vault.sources.first(where: { $0.name == "bitwarden" })?.unlocked == true)

        await model.lockVaultSource("bitwarden")
        XCTAssertTrue(model.settings.vault.sources.first(where: { $0.name == "bitwarden" })?.unlocked == false)

        // Validate unsafe origin / missing password before RPC, then add login and verify immediate secret wipe + confirmation delete.
        model.settings.vault.addKind = "login"
        model.settings.vault.addLabel = "Portal"
        model.settings.vault.addOrigin = "javascript:alert(1)"
        model.settings.vault.addIdentifier = "ada"
        model.settings.vault.addPassword = "pw-should-clear"
        await model.submitVaultAdd()
        XCTAssertNotNil(model.settings.vault.error)

        model.settings.vault.addOrigin = "https://portal.acme.test"
        await model.submitVaultAdd()
        XCTAssertTrue(model.settings.vault.addPassword.isEmpty)
        XCTAssertTrue(model.settings.vault.addOtpSecret.isEmpty)
        guard case .loaded(let afterAdd) = model.settings.vault.items else {
            return XCTFail("Expected loaded items after add")
        }
        let added = try XCTUnwrap(afterAdd.first(where: { $0.label == "Portal" }))

        // Confirmation required for remove (`Owner Decision 2`). The dialog clears the target
        // as it closes, before the confirm Task runs.
        model.requestRemoveVaultItem(added)
        let pendingRemove = try XCTUnwrap(model.settings.vault.removeConfirmationTarget)
        XCTAssertEqual(pendingRemove.id, added.id)
        XCTAssertEqual(fake.calls("vaultRemove"), [], "nothing is removed before the user confirms")
        model.settings.vault.removeConfirmationTarget = nil
        await model.executeRemoveVaultItem(pendingRemove)
        XCTAssertEqual(fake.calls("vaultRemove"), ["vaultRemove g1 \(added.id)"])
        guard case .loaded(let afterRemove) = model.settings.vault.items else {
            return XCTFail("Expected loaded items after remove")
        }
        XCTAssertFalse(afterRemove.contains(where: { $0.id == added.id }))

        // Navigating away from Vault scrubs in-progress password drafts & CustomDebugStringConvertible hides secrets.
        model.settings.vault.addPassword = "draft-secret-123"
        let dbg = String(reflecting: model.settings.vault.buildAddRequest())
        XCTAssertFalse(dbg.contains("draft-secret-123"))
        model.openSettingsPane(.general)
        XCTAssertTrue(model.settings.vault.addPassword.isEmpty)
    }

    func testVaultAndBillingMapOldGatewayUnavailable() async throws {
        fake.configureSlice7OldGatewayError(.Unavailable(message: "This gateway is too old to list credential vault items."))
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))

        await model.loadVaultPane()
        guard case .failed(let vaultMsg) = model.settings.vault.items else {
            return XCTFail("Expected unavailable failure on vault items")
        }
        XCTAssertTrue(vaultMsg.contains("too old"))

        await model.loadBillingPane()
        guard case .failed(let billMsg) = model.settings.billing.billing else {
            return XCTFail("Expected unavailable failure on billing state")
        }
        XCTAssertTrue(billMsg.contains("too old"))
    }

    func testBillingFreeTierLinkAccountTopUpStepUpEventIdempotencyAndPoller() async throws {
        model.settings.billing.pollIntervalOverride = .milliseconds(5)

        // Free tier branch on profile "free"
        fake.configureSlice7FreeTier(gatewayId: "g1", profile: "free")
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "free"))
        await model.loadBillingPane()
        guard case .loaded(let freeState) = model.settings.billing.billing else {
            return XCTFail("Expected free-tier billing loaded")
        }
        XCTAssertTrue(freeState.freeTierAccount)
        XCTAssertEqual(freeState.freeTierModel, "nous/hermes-free")

        // Link payment method without `card`, plus insufficient_scope -> step_up event -> retry with SAME idempotency key -> poll settled.
        fake.configureSlice7LinkAccount(gatewayId: "g1", profile: "work", requireStepUp: true)
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "work"))
        await model.loadBillingPane()
        guard case .loaded(let workState) = model.settings.billing.billing else {
            return XCTFail("Expected work billing loaded")
        }
        XCTAssertNil(workState.card)
        XCTAssertEqual(workState.paymentMethod?.kind, "link")

        // A step-up is armed, and its event presented, only while Billing is on screen (review P2).
        model.adminPaneShown(.billing)

        // Validation blocks invalid custom amount before confirmation.
        model.settings.billing.customAmountText = "1"
        model.requestTopUpConfirmation()
        XCTAssertNil(model.settings.billing.pendingChargeConfirmationAmount)
        XCTAssertNotNil(model.settings.billing.error)

        model.settings.billing.customAmountText = "25"
        model.requestTopUpConfirmation()
        let confirmedAmount = try XCTUnwrap(model.settings.billing.pendingChargeConfirmationAmount)
        XCTAssertEqual(confirmedAmount, "25")
        XCTAssertEqual(fake.calls("billingCharge "), [], "nothing is charged before the user confirms")

        // The dialog clears the pending amount as it closes, before the confirm Task runs.
        model.settings.billing.pendingChargeConfirmationAmount = nil
        await model.executeConfirmedCharge(confirmedAmount)
        XCTAssertEqual(fake.calls("billingCharge "), ["billingCharge g1 25"])
        XCTAssertTrue(model.settings.billing.needsStepUp)
        let firstKey = try XCTUnwrap(model.settings.billing.lastIdempotencyKey)

        // Unsafe verification URL is rejected; valid HTTPS + code surfaces (`Owner Decision 4`).
        model.billingGatewayEvent(
            gatewayId: "g1",
            payloadJson: #"{"verification_url":"javascript:alert(1)","user_code":"BAD"}"#
        )
        XCTAssertNil(model.settings.billing.stepUpVerificationUrl)
        model.billingGatewayEvent(
            gatewayId: "g1",
            payloadJson: #"{"verification_url":"https://nousresearch.com/device?code=HERM-4242","user_code":"HERM-4242"}"#
        )
        XCTAssertEqual(model.settings.billing.stepUpVerificationUrl, "https://nousresearch.com/device?code=HERM-4242")
        XCTAssertEqual(model.settings.billing.stepUpUserCode, "HERM-4242")
        XCTAssertEqual(openedUrls.map(\.absoluteString), ["https://nousresearch.com/device?code=HERM-4242"])

        await model.startBillingStepUp()
        XCTAssertFalse(model.settings.billing.needsStepUp)

        // Retry charge reuses same idempotency key and polls to settled.
        model.requestTopUpConfirmation()
        await model.executeConfirmedCharge()
        for _ in 0..<50 {
            if case .settled = model.settings.billing.chargePhase { break }
            try await Task.sleep(for: .milliseconds(10))
        }
        guard case .settled(let amt, _) = model.settings.billing.chargePhase else {
            return XCTFail("Expected top-up charge to settle, got \(model.settings.billing.chargePhase)")
        }
        XCTAssertEqual(amt, "25")
        XCTAssertEqual(fake.slice7ChargeIdempotencyKeys(), [firstKey, firstKey])
        XCTAssertNil(model.settings.billing.lastIdempotencyKey, "an accepted charge drops its key")

        // The balance is re-read after `.settled` is shown: wait for it rather than racing it.
        await eventually("the balance is refreshed after the charge settles") {
            self.model.settings.billing.billing?.value?.balanceDisplay == "$37.50"
        }
    }

    func testBillingAutoReloadKeepGoingAndSubscriptionLifecycle() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        model.adminPaneShown(.billing)
        await model.loadBillingPane()

        // Auto-reload rejects target <= threshold, confirms valid bounds, then disables.
        model.settings.billing.autoReloadThresholdText = "25"
        model.settings.billing.autoReloadTargetText = "20"
        model.requestSaveAutoReload()
        XCTAssertNil(model.settings.billing.pendingAutoReloadSave)
        XCTAssertNotNil(model.settings.billing.error)

        // Each dialog clears its pending value as it closes, before the confirm Task runs, so
        // the tests capture it, clear it, then confirm with it (P1 #1).
        model.settings.billing.autoReloadThresholdText = "10"
        model.settings.billing.autoReloadTargetText = "60"
        model.requestSaveAutoReload()
        let pendingSave = try XCTUnwrap(model.settings.billing.pendingAutoReloadSave)
        XCTAssertEqual(fake.calls("billingAutoReload"), [], "nothing is saved before the user confirms")
        model.settings.billing.pendingAutoReloadSave = nil
        await model.executeConfirmedSaveAutoReload(pendingSave)
        XCTAssertEqual(fake.calls("billingAutoReload"), ["billingAutoReload g1 true 10 60"])
        if case .loaded(let b1) = model.settings.billing.billing {
            XCTAssertTrue(b1.autoReload?.enabled == true)
            XCTAssertEqual(b1.autoReload?.reloadToUsd, "60")
        } else {
            XCTFail("Expected updated billing state")
        }

        // Keep going confirmation + execute.
        model.requestKeepGoingChange(enabled: true)
        let pendingKeepGoing = try XCTUnwrap(model.settings.billing.pendingKeepGoingConfirmation)
        XCTAssertTrue(pendingKeepGoing)
        model.settings.billing.pendingKeepGoingConfirmation = nil
        await model.executeConfirmedKeepGoingChange(pendingKeepGoing)
        XCTAssertEqual(fake.calls("billingKeepGoingOnCredits"), ["billingKeepGoingOnCredits g1 true"])
        if case .loaded(let b3) = model.settings.billing.billing {
            XCTAssertEqual(b3.keepGoingOnCredits, true)
        }

        // Downgrade preview -> confirm -> scheduled -> undo/resume.
        await model.beginPlanChange(tierId: "starter")
        let downgrade = try XCTUnwrap(model.settings.billing.pendingPreview)
        XCTAssertEqual(downgrade.effect, "scheduled")
        XCTAssertEqual(fake.calls("subscriptionChange"), [], "nothing is scheduled before the user confirms")
        model.settings.billing.pendingPreview = nil
        await model.executeConfirmedPlanChange(downgrade)
        if case .loaded(let s1) = model.settings.billing.subscription {
            XCTAssertEqual(s1.current?.pendingDowngradeTierName, "Starter")
        } else {
            XCTFail("Expected subscription state")
        }
        model.requestResumeSubscription()
        model.settings.billing.pendingResumeConfirmation = false
        await model.executeResumeSubscription()
        if case .loaded(let s2) = model.settings.billing.subscription {
            XCTAssertNil(s2.current?.pendingDowngradeTierName)
        }

        // Cancel at period end -> resume.
        await model.executeCancelSubscription()
        if case .loaded(let s3) = model.settings.billing.subscription {
            XCTAssertEqual(s3.current?.cancelAtPeriodEnd, true)
        }
        await model.executeResumeSubscription()
        XCTAssertEqual(fake.calls("subscriptionResume"), ["subscriptionResume g1", "subscriptionResume g1"])

        // Upgrade to Max completes.
        await model.beginPlanChange(tierId: "max")
        let upgrade = try XCTUnwrap(model.settings.billing.pendingPreview)
        XCTAssertEqual(upgrade.effect, "charge_now")
        model.settings.billing.pendingPreview = nil
        await model.executeConfirmedPlanChange(upgrade)
        XCTAssertEqual(model.settings.billing.notice, "Upgraded to Max.")
        if case .loaded(let s4) = model.settings.billing.subscription {
            XCTAssertEqual(s4.current?.tierId, "max")
        } else {
            XCTFail("Expected upgraded subscription state")
        }
    }

    /// P1 #6: upstream refuses `billing.auto_reload` without both amounts, even to turn it off.
    func testTurningAutoReloadOffSendsTheStoredAmounts() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadBillingPane()
        model.settings.billing.autoReloadThresholdText = "15"
        model.settings.billing.autoReloadTargetText = "60"
        model.requestSaveAutoReload()
        await model.executeConfirmedSaveAutoReload(try XCTUnwrap(model.settings.billing.pendingAutoReloadSave))

        // Edits in the fields since the save must not ride along with "off".
        model.settings.billing.autoReloadThresholdText = "99"
        model.settings.billing.pendingAutoReloadDisableConfirmation = true
        model.settings.billing.pendingAutoReloadDisableConfirmation = false
        await model.executeDisableAutoReload()

        XCTAssertEqual(fake.calls("billingAutoReload").last, "billingAutoReload g1 false 15 60")
        XCTAssertNil(model.settings.billing.refusalMessage)
        XCTAssertEqual(model.settings.billing.notice, "Auto-Reload disabled.")
        guard case .loaded(let state) = model.settings.billing.billing else {
            return XCTFail("Expected billing state")
        }
        XCTAssertEqual(state.autoReload?.enabled, false)
        XCTAssertEqual(HermesAppModel.autoReloadAmount(nil, "$1,250.50"), "1250.50")
        XCTAssertNil(HermesAppModel.autoReloadAmount(nil, "—"))
    }

    /// P1 #7: `subscription.upgrade` answers `ok: true` whatever happened; only "upgraded" is success.
    func testPlanUpgradeReportsTheRealStatusAndOffersRecovery() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        model.adminPaneShown(.billing)
        await model.loadBillingPane()

        func upgradeToMax() async throws {
            await model.beginPlanChange(tierId: "max")
            let preview = try XCTUnwrap(model.settings.billing.pendingPreview)
            model.settings.billing.pendingPreview = nil
            await model.executeConfirmedPlanChange(preview)
        }
        func currentTier() -> String? {
            guard case .loaded(let sub) = model.settings.billing.subscription else { return nil }
            return sub.current?.tierId
        }

        // Bank approval needed: not upgraded, recovery offered, key kept so a retry replays it.
        fake.configureSlice7UpgradeStatus(gatewayId: "g1", profile: "default", status: "requires_action")
        try await upgradeToMax()
        XCTAssertNil(model.settings.billing.notice)
        XCTAssertTrue(model.settings.billing.refusalMessage?.contains("approve") == true)
        XCTAssertEqual(model.settings.billing.upgradeRecoveryUrl, "https://portal.nousresearch.com/billing/sca")
        let heldKey = try XCTUnwrap(model.settings.billing.lastUpgradeIdempotencyKey)
        XCTAssertEqual(currentTier(), "pro")
        XCTAssertTrue(model.openValidatedExternalUrl(try XCTUnwrap(model.settings.billing.upgradeRecoveryUrl)))
        XCTAssertEqual(openedUrls.last?.absoluteString, "https://portal.nousresearch.com/billing/sca")

        // Payment failed: not upgraded, recovery offered, key dropped so the next try is fresh.
        fake.configureSlice7UpgradeStatus(gatewayId: "g1", profile: "default", status: "payment_failed")
        try await upgradeToMax()
        XCTAssertNil(model.settings.billing.notice)
        XCTAssertTrue(model.settings.billing.refusalMessage?.contains("failed") == true)
        XCTAssertNotNil(model.settings.billing.upgradeRecoveryUrl)
        XCTAssertNil(model.settings.billing.lastUpgradeIdempotencyKey)
        XCTAssertEqual(currentTier(), "pro")

        // No status: never claimed as an upgrade.
        fake.configureSlice7UpgradeStatus(gatewayId: "g1", profile: "default", status: "")
        try await upgradeToMax()
        XCTAssertNil(model.settings.billing.notice)
        XCTAssertTrue(model.settings.billing.refusalMessage?.contains("Couldn't confirm") == true)
        let unsureKey = try XCTUnwrap(model.settings.billing.lastUpgradeIdempotencyKey, "kept so a retry can't charge twice")
        XCTAssertTrue(unsureKey != heldKey, "the failed payment's key was dropped")

        try await upgradeToMax()
        XCTAssertEqual(model.settings.billing.notice, "Upgraded to Max.")
        XCTAssertNil(model.settings.billing.refusalMessage)
        XCTAssertNil(model.settings.billing.upgradeRecoveryUrl)
        XCTAssertEqual(currentTier(), "max")
    }

    /// P1 #9: undoing a scheduled change turns recurring charges back on, so it asks first.
    func testUndoScheduledChangeAsksBeforeResuming() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadBillingPane()
        model.settings.billing.pendingCancelConfirmation = false
        await model.executeCancelSubscription()

        model.requestResumeSubscription()
        XCTAssertTrue(model.settings.billing.pendingResumeConfirmation)
        XCTAssertEqual(fake.calls("subscriptionResume"), [], "nothing resumes before the user confirms")

        // The Bool dialog reads no pending value, so closing it first still resumes.
        model.settings.billing.pendingResumeConfirmation = false
        await model.executeResumeSubscription()
        XCTAssertEqual(fake.calls("subscriptionResume"), ["subscriptionResume g1"])
        guard case .loaded(let sub) = model.settings.billing.subscription else {
            return XCTFail("Expected subscription state")
        }
        XCTAssertEqual(sub.current?.cancelAtPeriodEnd, false)
    }

    /// P2: the poller waits out rate limits and read errors, and says "unconfirmed", never
    /// "failed", when it can't tell (`use-charge-poller.ts`).
    func testChargePollerBacksOffAndNeverCallsAnUnconfirmedChargeFailed() async throws {
        model.settings.billing.pollIntervalOverride = .milliseconds(5)
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadBillingPane()

        func pending(_ status: String? = "pending", ok: Bool = true, error: String? = nil, retryAfter: Double? = nil) -> BillingChargeStatus {
            BillingChargeStatus(ok: ok, status: status, amountUsd: "25", settledAt: nil, reason: nil,
                                error: error, message: error, portalUrl: nil, retryAfter: retryAfter)
        }

        // A 429 mid-poll waits `retry_after` and keeps going until it settles.
        fake.configureSlice7ChargeStatusScript([
            pending(nil, ok: false, error: "rate_limited", retryAfter: 0.01),
            pending(nil, ok: false, error: "stripe_unavailable", retryAfter: 0.01),
            pending(),
        ])
        await model.executeConfirmedCharge("25")
        await eventually("charge settles") {
            if case .settled = self.model.settings.billing.chargePhase { return true }
            return false
        }

        // Read errors until the cap: unconfirmed, with the portal offered, not failed.
        model.settings.billing.pollCapOverride = .milliseconds(80)
        fake.fail["billingChargeStatus"] = .Unavailable(message: "connection lost")
        let readsBefore = fake.calls("billingChargeStatus").count
        await model.executeConfirmedCharge("25")
        await eventually("charge unconfirmed after the cap") {
            if case .unconfirmed = self.model.settings.billing.chargePhase { return true }
            return false
        }
        XCTAssertGreaterThan(fake.calls("billingChargeStatus").count, readsBefore + 2, "one failed read must not end the poll")
        fake.fail["billingChargeStatus"] = nil

        // A refusal mid-poll (session logged out) can't tell either.
        model.settings.billing.pollCapOverride = nil
        fake.configureSlice7ChargeStatusScript([pending(nil, ok: false, error: "session_revoked")])
        await model.executeConfirmedCharge("25")
        await eventually("refusal mid-poll is unconfirmed") {
            if case .unconfirmed(let msg) = self.model.settings.billing.chargePhase { return msg.contains("session_revoked") }
            return false
        }
    }

    /// P2: an accepted charge drops its key, so a later top-up of the same amount is a new
    /// charge; and no second charge can start while one is polling.
    func testAcceptedChargeDropsItsKeyAndAddCreditsWaitsForThePoller() async throws {
        model.settings.billing.pollIntervalOverride = .milliseconds(5)
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadBillingPane()

        fake.fail["billingChargeStatus"] = .Unavailable(message: "connection lost")
        await model.executeConfirmedCharge("25")
        XCTAssertTrue(model.settings.billing.chargeInFlight)
        XCTAssertNil(model.settings.billing.lastIdempotencyKey)

        model.settings.billing.customAmountText = "25"
        model.requestTopUpConfirmation()
        XCTAssertNil(model.settings.billing.pendingChargeConfirmationAmount)
        await model.executeConfirmedCharge("25")
        XCTAssertEqual(fake.calls("billingCharge ").count, 1, "a second charge must wait for the first")

        // Let the first one end unconfirmed, then top up the same amount again.
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "work"))
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadBillingPane()
        fake.fail["billingChargeStatus"] = nil
        await model.executeConfirmedCharge("25")
        await eventually("second charge settles") {
            if case .settled = self.model.settings.billing.chargePhase { return true }
            return false
        }
        let keys = fake.slice7ChargeIdempotencyKeys()
        XCTAssertEqual(keys.count, 2)
        XCTAssertTrue(keys.first != keys.last, "a new top-up must not replay the earlier charge")
    }

    /// P2: `insufficient_scope` from `subscription.*` offers the same step-up as the charge.
    func testPlanChangesOfferStepUp() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        model.adminPaneShown(.billing)
        await model.loadBillingPane()
        fake.configureSlice7RequireStepUp(gatewayId: "g1", profile: "default")

        await model.beginPlanChange(tierId: "starter")
        XCTAssertNil(model.settings.billing.pendingPreview)
        XCTAssertTrue(model.settings.billing.needsStepUp)

        await model.startBillingStepUp()
        XCTAssertFalse(model.settings.billing.needsStepUp)

        await model.beginPlanChange(tierId: "starter")
        let preview = try XCTUnwrap(model.settings.billing.pendingPreview)
        fake.configureSlice7RequireStepUp(gatewayId: "g1", profile: "default")
        await model.executeConfirmedPlanChange(preview)
        XCTAssertTrue(model.settings.billing.needsStepUp)

        await model.startBillingStepUp()
        model.settings.billing.pendingCancelConfirmation = false
        fake.configureSlice7RequireStepUp(gatewayId: "g1", profile: "default")
        await model.executeCancelSubscription()
        XCTAssertTrue(model.settings.billing.needsStepUp)
    }

    /// P2 shared: a confirmed write never moves to another gateway when its own drops.
    func testWritesStayOnTheirGatewayWhenItDrops() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        model.adminPaneShown(.billing)
        await model.loadBillingPane()
        await model.beginPlanChange(tierId: "starter")
        let preview = try XCTUnwrap(model.settings.billing.pendingPreview)
        await model.loadVaultPane()
        let item = try XCTUnwrap(model.settings.vault.items?.value?.first)

        // The picked gateway is gone; `ensureSettingsScope()` would move these writes to g1.
        let gone = ProfileScope(gatewayId: "gone", profile: "default")
        model.settings.scope = gone
        await model.executeConfirmedCharge("25")
        await model.executeConfirmedPlanChange(preview)
        model.settings.billing.pendingCancelConfirmation = false
        await model.executeCancelSubscription()
        await model.executeResumeSubscription()
        await model.executeDisableAutoReload()
        await model.executeConfirmedSaveAutoReload((threshold: "10", reloadTo: "50"))
        await model.executeConfirmedKeepGoingChange(true)
        await model.executeRemoveVaultItem(item)

        XCTAssertEqual(model.settings.scope, gone)
        for method in ["billingCharge ", "subscriptionChange", "subscriptionResume", "billingAutoReload", "billingKeepGoingOnCredits", "vaultRemove"] {
            XCTAssertEqual(fake.calls(method), [], "\(method) must not run on another gateway")
        }
        XCTAssertNotNil(model.settings.billing.error)
        XCTAssertNotNil(model.settings.vault.error)
    }

    func testClosingSettingsClearsVaultSecretDrafts() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        model.settings.vault.isAddFormPresented = true
        model.settings.vault.addPassword = "pw"
        model.settings.vault.addCardNumber = "4242424242424242"
        model.settings.vault.addCvc = "123"
        model.settings.vault.unlockTargetName = "bitwarden"
        model.settings.vault.unlockPassword = "master"

        model.handleSettingsClosed()

        XCTAssertTrue(model.settings.vault.addPassword.isEmpty)
        XCTAssertTrue(model.settings.vault.addCardNumber.isEmpty)
        XCTAssertTrue(model.settings.vault.addCvc.isEmpty)
        XCTAssertTrue(model.settings.vault.unlockPassword.isEmpty)
        XCTAssertFalse(model.settings.vault.isAddFormPresented)
    }

    func testVaultAndBillingDropStaleResponsesOnScopeSwitch() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        fake.configureSlice7Delay(.milliseconds(90))

        let vaultTask = Task { @MainActor in
            await model.loadVaultPane()
        }
        let billingTask = Task { @MainActor in
            await model.loadBillingPane()
        }
        try await Task.sleep(for: .milliseconds(15))
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "work"))
        await vaultTask.value
        await billingTask.value

        XCTAssertNil(model.settings.vault.items)
        XCTAssertNil(model.settings.billing.billing)
    }
}
