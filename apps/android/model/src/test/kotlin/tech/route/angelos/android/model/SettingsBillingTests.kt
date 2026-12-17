package tech.route.angelos.android.model

import tech.route.angelos.android.core.BillingChargeStatus
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.SubscriptionPreview
import tech.route.angelos.android.model.SettingsPagesFakeGateway.Companion.chargeStatus
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.delay
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/**
 * Settings ▸ Billing: the Billing cases of `Batch8VaultBillingTests.swift`, `IosReviewFixTests.swift`
 * and `AdminSettingsTests.swift`, and the money paths: a retry reuses its key, a double tap sends
 * one request, the poller never reports a charge it can't confirm, a scope switch or leaving the
 * page mid-charge sends nothing twice and shows nothing on another scope, backgrounding sends
 * nothing again, and the step-up is never approved by the app.
 */
class SettingsBillingTests {
    @get:Rule
    val directory = TemporaryFolder()

    private val default = ProfileScope("g1", "default")
    private val work = ProfileScope("g1", "work")

    private val AppModel.billing get() = settings.billing
    private val SettingsBillingController.now get() = state.value
    private val SettingsBillingController.phase get() = state.value.chargePhase

    /** Settings on screen at Billing, as `SettingsScreen` shows it on a phone. */
    private suspend fun AppModel.openBilling(scope: ProfileScope = default) {
        settings.handleShown()
        settings.openPane(SettingsPaneId.Billing)
        settings.selectScope(scope)
        billing.load()
    }

    /** Ask for [amountUsd] as the page does (a preset or another amount), then answer the question. */
    private suspend fun AppModel.topUp(amountUsd: String, wait: Boolean = true): kotlinx.coroutines.Job? {
        if (amountUsd in billing.now.billing?.value?.chargePresets.orEmpty()) billing.selectPreset(amountUsd) else billing.setCustomAmount(amountUsd)
        billing.requestTopUpConfirmation()
        val confirmation = billing.now.activeConfirmation ?: return null
        assertEquals(BillingConfirmation.Charge(amountUsd), confirmation)
        val job = billing.confirm(confirmation)
        if (wait) job?.join()
        return job
    }

    /** Gateway events are handled in order: once this marker is in, every event sent before it was too. */
    private suspend fun SettingsPagesFakeGateway.drainEvents(model: AppModel) {
        val before = model.chat.platformsChangeTick.value["g1"] ?: 0
        emitGateway("g1", "platforms.changed")
        settingsEventually("events handled") { (model.chat.platformsChangeTick.value["g1"] ?: 0) > before }
    }

    // MARK: iOS parity

    @Test
    fun freeTierLinkTopUpStepUpEventAndARetryThatReusesTheKey() =
        settingsPagesWithModel(directory, profiles = mapOf("g1" to listOf("default", "free", "work"))) { fake, model ->
            val settings = model.settings
            val billing = model.billing
            val opened = mutableListOf<String>()
            settings.browser = ExternalBrowser { opened += it; true }
            billing.pollIntervalOverrideMs = 5

            // The free tier: not signed in, nothing to charge.
            fake.billingByScope["g1/free"] = SettingsPagesFakeGateway.seedFreeTierBilling()
            model.openBilling(ProfileScope("g1", "free"))
            assertEquals(SettingsPage.Billing, settings.shell.value.page)
            val free = billing.now.billing?.value!!
            assertTrue(free.freeTierAccount)
            assertEquals("nous/hermes-free", free.freeTierModel)

            // Link pays (no card), and the account needs a step-up first.
            fake.billingByScope["g1/work"] = SettingsPagesFakeGateway.seedLinkBilling()
            fake.requireStepUp += "g1/work"
            settings.selectScope(work)
            billing.load()
            val linked = billing.now.billing?.value!!
            assertNull(linked.card)
            assertEquals("link", linked.paymentMethod?.kind)
            assertEquals("10", billing.now.selectedPresetUsd)

            // An amount out of bounds asks nothing.
            billing.setCustomAmount("1")
            assertNull("typing an amount leaves the presets", billing.now.selectedPresetUsd)
            billing.requestTopUpConfirmation()
            assertNull(billing.now.activeConfirmation)
            assertNotNull(billing.now.error)

            billing.setCustomAmount("25")
            billing.requestTopUpConfirmation()
            assertEquals(BillingConfirmation.Charge("25"), billing.now.activeConfirmation)
            assertTrue("nothing is charged before the user confirms", fake.calls("billingCharge").isEmpty())
            billing.confirm(BillingConfirmation.Charge("25"))!!.join()
            assertEquals(listOf("billingCharge g1 work 25"), fake.calls("billingCharge"))
            assertTrue(billing.now.needsStepUp)
            assertEquals(BillingChargePhase.Failed("Authorize billing scope in browser."), billing.phase)
            val firstKey = billing.now.lastIdempotencyKey!!
            assertEquals("a refusal for more permission keeps the key", firstKey, billing.pendingCharge(work)?.idempotencyKey)

            // The step-up's code and page arrive as an event while it waits; an unsafe page is refused.
            fake.stepUpGate = CompletableDeferred()
            fake.stepUpEventPayload = """{"verification_url":"javascript:alert(1)","user_code":"BAD"}"""
            val stepUp = billing.launchStartStepUp()
            settingsEventually("the step-up's event") { billing.now.stepUpUserCode == "BAD" }
            assertNull(billing.now.stepUpVerificationUrl)
            assertTrue(opened.isEmpty())
            assertTrue(billing.now.stepUpInProgress)
            fake.emitGateway(
                "g1", "billing.step_up.verification",
                """{"verification_url":"https://nousresearch.com/device?code=HERM-4242","user_code":"HERM-4242"}""",
            )
            settingsEventually("the safe page") { billing.now.stepUpUserCode == "HERM-4242" }
            assertEquals("https://nousresearch.com/device?code=HERM-4242", billing.now.stepUpVerificationUrl)
            assertEquals(listOf("https://nousresearch.com/device?code=HERM-4242"), opened)
            assertTrue("the app approves nothing itself", billing.now.needsStepUp)
            fake.stepUpGate!!.complete(Unit)
            stepUp.join()
            assertFalse(billing.now.needsStepUp)
            assertFalse(billing.now.stepUpInProgress)
            assertNull(billing.now.stepUpUserCode)
            assertEquals("Step-up verification complete.", billing.now.notice)

            // The retry reuses the same key and is followed until the gateway says it settled.
            model.topUp("25")
            assertTrue("accepted is not settled", billing.phase is BillingChargePhase.Polling)
            settingsEventually("the charge settles") { billing.phase is BillingChargePhase.Settled }
            assertEquals(BillingChargePhase.Settled("25", "2026-11-13T10:02:00Z"), billing.phase)
            assertEquals(listOf(firstKey, firstKey), fake.chargeKeys)
            assertNull("an accepted charge drops its key", billing.now.lastIdempotencyKey)
            assertNull(billing.pendingCharge(work))
            settingsEventually("the balance is re-read") { billing.now.billing?.value?.balanceDisplay == "$37.50" }
        }

    @Test
    fun autoReloadKeepGoingAndPlanChangesAskFirstThenApply() = settingsPagesWithModel(directory) { fake, model ->
        val billing = model.billing
        model.openBilling()
        assertEquals("10", billing.now.autoReloadThresholdText)
        assertEquals("50", billing.now.autoReloadTargetText)

        // Auto-Reload refuses a target at or under the threshold, asks for valid amounts, then saves.
        billing.setAutoReloadThreshold("25")
        billing.setAutoReloadTarget("20")
        billing.requestSaveAutoReload()
        assertNull(billing.now.activeConfirmation)
        assertNotNull(billing.now.error)
        billing.setAutoReloadThreshold("10")
        billing.setAutoReloadTarget("60")
        billing.requestSaveAutoReload()
        val save = billing.now.activeConfirmation as BillingConfirmation.SaveAutoReload
        assertEquals(BillingConfirmation.SaveAutoReload("10", "60", alreadyEnabled = false), save)
        assertTrue("nothing is saved before the user confirms", fake.calls("billingAutoReload").isEmpty())
        billing.confirm(save)!!.join()
        assertEquals(listOf("billingAutoReload g1 default true 10 60"), fake.calls("billingAutoReload"))
        assertEquals(true, billing.now.billing?.value?.autoReload?.enabled)
        assertEquals("60", billing.now.billing?.value?.autoReload?.reloadToUsd)
        billing.requestSaveAutoReload()
        assertEquals(true, (billing.now.activeConfirmation as BillingConfirmation.SaveAutoReload).alreadyEnabled)
        billing.dismiss(billing.now.activeConfirmation!!)
        assertNull(billing.now.activeConfirmation)
        assertEquals("dismissing sends nothing", 1, fake.calls("billingAutoReload").size)

        // Keep going asks, then applies.
        billing.requestKeepGoingChange(true)
        assertEquals(BillingConfirmation.KeepGoing(true), billing.now.activeConfirmation)
        billing.confirm(BillingConfirmation.KeepGoing(true))!!.join()
        assertEquals(listOf("billingKeepGoingOnCredits g1 default true"), fake.calls("billingKeepGoingOnCredits"))
        assertEquals(true, billing.now.billing?.value?.keepGoingOnCredits)
        assertFalse(billing.now.keepGoingBusy)

        // A downgrade is previewed, asked, scheduled, then undone after its own question.
        billing.beginPlanChange("starter")
        val downgrade = (billing.now.activeConfirmation as BillingConfirmation.PlanChange).preview
        assertEquals("scheduled", downgrade.effect)
        assertTrue("nothing is scheduled before the user confirms", fake.calls("subscriptionChange").isEmpty())
        billing.confirm(BillingConfirmation.PlanChange(downgrade))!!.join()
        assertEquals("Starter", billing.now.subscription?.value?.current?.pendingDowngradeTierName)
        billing.requestResumeSubscription()
        assertEquals(BillingConfirmation.ResumePlan, billing.now.activeConfirmation)
        assertTrue("nothing resumes before the user confirms", fake.calls("subscriptionResume").isEmpty())
        billing.confirm(BillingConfirmation.ResumePlan)!!.join()
        assertNull(billing.now.subscription?.value?.current?.pendingDowngradeTierName)

        // Cancelling at period end asks (destructive), then resumes.
        billing.requestCancelPlan()
        assertEquals(BillingConfirmation.CancelPlan, billing.now.activeConfirmation)
        assertTrue(BillingConfirmation.CancelPlan.destructive)
        billing.confirm(BillingConfirmation.CancelPlan)!!.join()
        assertEquals(true, billing.now.subscription?.value?.current?.cancelAtPeriodEnd)
        billing.requestResumeSubscription()
        billing.confirm(BillingConfirmation.ResumePlan)!!.join()
        assertEquals(listOf("subscriptionResume g1 default", "subscriptionResume g1 default"), fake.calls("subscriptionResume"))
        assertEquals(false, billing.now.subscription?.value?.current?.cancelAtPeriodEnd)

        // An upgrade charges now, after its quote is confirmed, with its own key.
        billing.beginPlanChange("max")
        val upgrade = (billing.now.activeConfirmation as BillingConfirmation.PlanChange).preview
        assertEquals("charge_now", upgrade.effect)
        assertEquals(7500L, upgrade.amountDueNowCents)
        assertTrue(fake.calls("subscriptionUpgrade").isEmpty())
        billing.confirm(BillingConfirmation.PlanChange(upgrade))!!.join()
        assertEquals("Upgraded to Max.", billing.now.notice)
        assertEquals("max", billing.now.subscription?.value?.current?.tierId)
        assertTrue(fake.upgradeKeys.single().startsWith("sub-"))
        assertNull(billing.now.lastUpgradeIdempotencyKey)

        // The plan already held is a notice, not a question.
        billing.beginPlanChange("pro")
        assertNull(billing.now.activeConfirmation)
        assertEquals("You are already on this plan.", billing.now.notice)
        assertEquals(1, fake.calls("subscriptionUpgrade").size)
    }

    /** P1 #6: upstream refuses `billing.auto_reload` without both amounts, even to turn it off. */
    @Test
    fun turningAutoReloadOffSendsTheStoredAmountsNotTheTypedOnes() = settingsPagesWithModel(directory) { fake, model ->
        val billing = model.billing
        model.openBilling()
        billing.setAutoReloadThreshold("15")
        billing.setAutoReloadTarget("60")
        billing.requestSaveAutoReload()
        billing.confirm(billing.now.activeConfirmation!!)!!.join()

        // Edits in the fields since the save must not ride along with "off".
        billing.setAutoReloadThreshold("99")
        billing.requestDisableAutoReload()
        assertEquals(BillingConfirmation.DisableAutoReload, billing.now.activeConfirmation)
        assertTrue(BillingConfirmation.DisableAutoReload.destructive)
        billing.confirm(BillingConfirmation.DisableAutoReload)!!.join()
        assertEquals("billingAutoReload g1 default false 15 60", fake.calls("billingAutoReload").last())
        assertNull(billing.now.refusalMessage)
        assertEquals("Auto-Reload disabled.", billing.now.notice)
        assertEquals(false, billing.now.billing?.value?.autoReload?.enabled)
    }

    /** P1 #7: `subscription.upgrade` answers `ok: true` whatever happened; only "upgraded" is success. */
    @Test
    fun aPlanUpgradeReportsTheRealStatusAndOffersRecovery() = settingsPagesWithModel(directory) { fake, model ->
        val billing = model.billing
        val opened = mutableListOf<String>()
        model.settings.browser = ExternalBrowser { opened += it; true }
        model.openBilling()

        suspend fun upgradeToMax() {
            billing.beginPlanChange("max")
            billing.confirm(billing.now.activeConfirmation!!)!!.join()
        }
        fun currentTier() = billing.now.subscription?.value?.current?.tierId

        // The bank must approve: not upgraded, recovery offered, key kept so a retry replays it.
        fake.upgradeStatusByScope["g1/default"] = "requires_action"
        upgradeToMax()
        assertNull(billing.now.notice)
        assertTrue(billing.now.refusalMessage!!.contains("approve"))
        assertEquals("https://portal.nousresearch.com/billing/sca", billing.now.upgradeRecoveryUrl)
        val heldKey = billing.now.lastUpgradeIdempotencyKey!!
        assertEquals(heldKey, billing.pendingUpgrade(default)?.idempotencyKey)
        assertEquals("pro", currentTier())
        assertTrue(model.settings.openValidatedExternalUrl(billing.now.upgradeRecoveryUrl!!))
        assertEquals("https://portal.nousresearch.com/billing/sca", opened.last())

        // The retry replays the held key; the payment then fails: not upgraded, key dropped.
        fake.upgradeStatusByScope["g1/default"] = "payment_failed"
        upgradeToMax()
        assertEquals(listOf(heldKey, heldKey), fake.upgradeKeys)
        assertNull(billing.now.notice)
        assertTrue(billing.now.refusalMessage!!.contains("failed"))
        assertNotNull(billing.now.upgradeRecoveryUrl)
        assertNull(billing.now.lastUpgradeIdempotencyKey)
        assertNull(billing.pendingUpgrade(default))
        assertEquals("pro", currentTier())

        // No status: never claimed as an upgrade; the key is kept.
        fake.upgradeStatusByScope["g1/default"] = ""
        upgradeToMax()
        assertNull(billing.now.notice)
        assertTrue(billing.now.refusalMessage!!.contains("Couldn't confirm"))
        val unsureKey = billing.now.lastUpgradeIdempotencyKey!!
        assertNotEquals("the failed payment's key was dropped", heldKey, unsureKey)

        upgradeToMax()
        assertEquals(unsureKey, fake.upgradeKeys.last())
        assertEquals("Upgraded to Max.", billing.now.notice)
        assertNull(billing.now.refusalMessage)
        assertNull(billing.now.upgradeRecoveryUrl)
        assertEquals("max", currentTier())

        // A lost answer to an upgrade keeps its key and says to check first.
        fake.fail["subscriptionUpgrade"] = HermesException.Connection("socket closed")
        fake.subscriptionByScope.remove("g1/default")
        billing.load()
        upgradeToMax()
        assertTrue(billing.now.error!!.startsWith("Couldn't confirm the upgrade"))
        assertNotNull(billing.pendingUpgrade(default))
    }

    /** P2: the poller waits out rate limits and read errors, and says "unconfirmed", never "failed" or "settled", when it can't tell. */
    @Test
    fun thePollerBacksOffTimesOutAsUnconfirmedAndNeverReportsAnUnconfirmedCharge() = settingsPagesWithModel(directory) { fake, model ->
        val billing = model.billing
        billing.pollIntervalOverrideMs = 5
        model.openBilling()

        // A 429 or Stripe outage mid-poll waits `retry_after` and keeps going until it settles.
        fake.chargeStatusScript += listOf(
            chargeStatus(null, ok = false, error = "rate_limited", retryAfter = 0.01),
            chargeStatus(null, ok = false, error = "stripe_unavailable", retryAfter = 0.01),
            chargeStatus(),
        )
        model.topUp("25")
        settingsEventually("charge settles") { billing.phase is BillingChargePhase.Settled }
        assertEquals("Added $25 to your credit balance.", billing.now.notice)

        // Read errors until the cap: unconfirmed with the last error, never failed or settled.
        billing.pollCapOverrideMs = 80
        fake.fail["billingChargeStatus"] = HermesException.Unavailable("connection lost")
        val readsBefore = fake.calls("billingChargeStatus").size
        model.topUp("25")
        assertTrue(billing.phase is BillingChargePhase.Polling)
        assertNull("nothing is added until the gateway says so", billing.now.notice)
        settingsEventually("charge unconfirmed after the cap") { billing.phase is BillingChargePhase.Unconfirmed }
        val timedOut = billing.phase as BillingChargePhase.Unconfirmed
        assertTrue(timedOut.message.startsWith("Still processing after 5 minutes (last error: connection lost)"))
        assertTrue(timedOut.message.contains("check the billing portal"))
        assertTrue("one failed read must not end the poll", fake.calls("billingChargeStatus").size > readsBefore + 2)
        assertNull(billing.now.notice)
        fake.fail.remove("billingChargeStatus")

        // A refusal mid-poll (the session logged out) can't tell either.
        billing.pollCapOverrideMs = null
        fake.chargeStatusScript += chargeStatus(null, ok = false, error = "session_revoked")
        model.topUp("25")
        settingsEventually("refusal mid-poll is unconfirmed") {
            (billing.phase as? BillingChargePhase.Unconfirmed)?.message?.contains("session_revoked") == true
        }

        // A charge accepted with no id can't be followed: unconfirmed, not settled.
        fake.nextChargeWithoutId = true
        model.topUp("25")
        assertTrue((billing.phase as BillingChargePhase.Unconfirmed).message.contains("sent no charge id"))

        // Only the gateway's `failed` reads as failed.
        fake.chargeStatusScript += BillingChargeStatus(true, "failed", "25", null, "card_declined", null, null, null, null)
        model.topUp("25")
        settingsEventually("the charge failed") { billing.phase == BillingChargePhase.Failed("card_declined") }
        assertFalse(billing.now.chargeInFlight)
    }

    /** P2: an accepted charge drops its key, so a later top-up of the same amount is a new charge; none starts while one is polled. */
    @Test
    fun anAcceptedChargeDropsItsKeyAndAddCreditsWaitsForThePoller() = settingsPagesWithModel(directory) { fake, model ->
        val settings = model.settings
        val billing = model.billing
        billing.pollIntervalOverrideMs = 5
        model.openBilling()

        fake.fail["billingChargeStatus"] = HermesException.Unavailable("connection lost")
        model.topUp("25")
        assertTrue(billing.now.chargeInFlight)
        assertNull(billing.now.lastIdempotencyKey)

        billing.setCustomAmount("25")
        billing.requestTopUpConfirmation()
        assertNull("no question while a charge is followed", billing.now.activeConfirmation)
        billing.executeConfirmedCharge("25")
        assertEquals("a second charge must wait for the first", 1, fake.calls("billingCharge").size)

        // Let the first one go (a scope round trip stops its poller), then top up the same amount again.
        settings.selectScope(work)
        settings.selectScope(default)
        billing.load()
        fake.fail.remove("billingChargeStatus")
        model.topUp("25")
        settingsEventually("second charge settles") { billing.phase is BillingChargePhase.Settled }
        assertEquals(2, fake.chargeKeys.size)
        assertNotEquals("a new top-up must not replay the earlier charge", fake.chargeKeys.first(), fake.chargeKeys.last())
        assertEquals(2, fake.chargesMade.size)
    }

    /** P2: `insufficient_scope` from `subscription.*` and Auto-Reload offers the same step-up as the charge. */
    @Test
    fun planChangesAndKeepGoingOfferTheStepUp() = settingsPagesWithModel(directory) { fake, model ->
        val billing = model.billing
        model.openBilling()
        fake.requireStepUp += "g1/default"

        billing.beginPlanChange("starter")
        assertNull(billing.now.activeConfirmation)
        assertTrue(billing.now.needsStepUp)
        billing.startStepUp()
        assertFalse(billing.now.needsStepUp)

        billing.beginPlanChange("starter")
        val preview = (billing.now.activeConfirmation as BillingConfirmation.PlanChange).preview
        fake.requireStepUp += "g1/default"
        billing.confirm(BillingConfirmation.PlanChange(preview))!!.join()
        assertTrue(billing.now.needsStepUp)

        billing.startStepUp()
        fake.requireStepUp += "g1/default"
        billing.requestCancelPlan()
        billing.confirm(BillingConfirmation.CancelPlan)!!.join()
        assertTrue(billing.now.needsStepUp)

        billing.startStepUp()
        fake.requireStepUp += "g1/default"
        billing.requestKeepGoingChange(true)
        billing.confirm(BillingConfirmation.KeepGoing(true))!!.join()
        assertTrue(billing.now.needsStepUp)
        assertEquals("Authorize billing scope in browser.", billing.now.refusalMessage)

        // A refused step-up says so, and the refusal stays until it is granted.
        fake.stepUpRefusedMessage = "Step-up authorization was not granted."
        billing.startStepUp()
        assertTrue(billing.now.needsStepUp)
        assertEquals("Step-up authorization was not granted.", billing.now.stepUpError)
        assertFalse(billing.now.stepUpInProgress)
    }

    /** P2 shared: a confirmed write never moves to another gateway when its own drops. */
    @Test
    fun writesStayOnTheirGatewayWhenItDrops() = settingsPagesWithModel(directory) { fake, model ->
        val billing = model.billing
        model.openBilling()
        billing.beginPlanChange("starter")
        val preview = (billing.now.activeConfirmation as BillingConfirmation.PlanChange).preview

        val gone = ProfileScope("gone", "default")
        model.settings.selectScope(gone)
        billing.executeConfirmedCharge("25")
        billing.executeConfirmedPlanChange(preview)
        billing.executeCancelSubscription()
        billing.executeResumeSubscription()
        billing.executeConfirmedSaveAutoReload(BillingAutoReloadSave("10", "50"))
        billing.executeConfirmedKeepGoingChange(true)
        billing.startStepUp()

        assertEquals(gone, model.settings.scope)
        for (method in listOf("billingCharge", "subscriptionUpgrade", "subscriptionChange", "subscriptionResume", "billingAutoReload", "billingKeepGoingOnCredits", "billingStepUp")) {
            assertTrue("$method must not run on another gateway", fake.calls(method).isEmpty())
        }
        assertEquals(SettingsController.WRITE_SCOPE_LOST, billing.now.error)
        assertEquals(SettingsController.WRITE_SCOPE_LOST, billing.now.stepUpError)
    }

    @Test
    fun anOldGatewaysErrorShowsAndAFailedReloadKeepsThePage() = settingsPagesWithModel(directory) { fake, model ->
        val billing = model.billing
        fake.fail["billingState"] = HermesException.Unavailable("This gateway is too old to load billing state.")
        model.openBilling()
        assertTrue(billing.now.billing?.error!!.contains("too old"))
        assertTrue(billing.now.subscription?.error!!.contains("too old"))

        fake.fail.remove("billingState")
        billing.load()
        assertNotNull(billing.now.billing?.value)
        fake.fail["subscriptionState"] = HermesException.Unavailable("Portal unreachable.")
        billing.load()
        assertNotNull("a loaded page stays", billing.now.billing?.value)
        assertEquals("Portal unreachable.", billing.now.error)
    }

    @Test
    fun aScopeSwitchDropsALateLoad() = settingsPagesWithModel(directory) { fake, model ->
        val settings = model.settings
        val billing = model.billing
        settings.openPane(SettingsPaneId.Billing)
        settings.selectScope(default)
        fake.billingReadGate = CompletableDeferred()
        val load = settings.launch { billing.load() }
        settingsEventually("the load is out") { fake.calls("billingState").isNotEmpty() }
        settings.selectScope(work)
        fake.billingReadGate!!.complete(Unit)
        load.join()
        assertNull(billing.now.billing)
        assertNull(billing.now.subscription)
    }

    /** `IosReviewFixTests`: a scope round trip never leaves a spent key active and never wipes a newer one. */
    @Test
    fun chargeAndUpgradeRoundTripsDoNotReuseSpentKeysAndKeepNewerOnes() = settingsPagesWithModel(directory) { fake, model ->
        val settings = model.settings
        val billing = model.billing
        model.openBilling()

        // 1. Charge default → work → default while it is out: the accepted charge clears the restored key.
        fake.paymentGate = CompletableDeferred()
        val first = settings.launch { billing.executeConfirmedCharge("10") }
        settingsEventually("first charge sent") { fake.calls("billingCharge").isNotEmpty() }
        val oldKey = billing.now.lastIdempotencyKey!!
        settings.selectScope(work)
        assertNull("the other scope shows no key", billing.now.lastIdempotencyKey)
        settings.selectScope(default)
        assertEquals("returning restored the in-flight key", oldKey, billing.now.lastIdempotencyKey)
        fake.paymentGate!!.complete(Unit)
        first.join()
        assertNull(billing.pendingCharge(default))
        assertNull("an accepted charge clears the restored key", billing.now.lastIdempotencyKey)

        fake.paymentGate = null
        billing.pollIntervalOverrideMs = 5
        billing.executeConfirmedCharge("10")
        assertEquals(2, fake.chargeKeys.size)
        assertNotEquals("a second intended charge mints a fresh key", oldKey, fake.chargeKeys.last())
        settingsEventually("second charge settled") { !billing.now.chargeInFlight }

        // 2. A newer charge started after a round trip survives the older one finishing.
        val slow = CompletableDeferred<Unit>()
        fake.paymentGate = slow
        val older = settings.launch { billing.executeConfirmedCharge("15") }
        settingsEventually("older charge sent") { fake.calls("billingCharge g1 default 15").size == 1 }
        val olderKey = billing.now.lastIdempotencyKey!!
        settings.selectScope(work)
        settings.selectScope(default)
        val second = CompletableDeferred<Unit>()
        fake.paymentGate = second
        val newer = settings.launch { billing.executeConfirmedCharge("25") }
        settingsEventually("newer charge sent") { fake.calls("billingCharge g1 default 25").size == 1 }
        val newerKey = billing.now.lastIdempotencyKey!!
        assertNotEquals(olderKey, newerKey)
        slow.complete(Unit)
        older.join()
        assertEquals("the older completion must not wipe the newer key", newerKey, billing.now.lastIdempotencyKey)
        assertEquals(newerKey, billing.pendingCharge(default)?.idempotencyKey)
        second.complete(Unit)
        newer.join()
        fake.paymentGate = null

        // 3. An upgrade default → work → default clears its spent key too.
        billing.load()
        val preview = SubscriptionPreview(
            true, "charge_now", null, "free", "Free", "pro", "Pro", "1000", 2000, null, null, null, null, null,
        )
        val upgradeGate = CompletableDeferred<Unit>()
        fake.paymentGate = upgradeGate
        val upgrade = settings.launch { billing.executeConfirmedPlanChange(preview) }
        settingsEventually("upgrade sent") { fake.calls("subscriptionUpgrade").size == 1 }
        val oldUpgradeKey = billing.now.lastUpgradeIdempotencyKey!!
        settings.selectScope(work)
        settings.selectScope(default)
        assertEquals(oldUpgradeKey, billing.now.lastUpgradeIdempotencyKey)
        upgradeGate.complete(Unit)
        upgrade.join()
        assertNull(billing.pendingUpgrade(default))
        assertNull("a completed upgrade clears the restored key", billing.now.lastUpgradeIdempotencyKey)
        fake.paymentGate = null
        billing.executeConfirmedPlanChange(preview)
        assertEquals(2, fake.upgradeKeys.size)
        assertNotEquals(oldUpgradeKey, fake.upgradeKeys.last())
    }

    /** `AdminSettingsTests`: a charge left behind by a scope switch does not end the new scope's charge. */
    @Test
    fun anOlderChargeDoesNotEndTheNewProfilesBusyState() = settingsPagesWithModel(directory) { fake, model ->
        val settings = model.settings
        val billing = model.billing
        fake.requireStepUp += listOf("g1/default", "g1/work")
        model.openBilling()
        val gateA = CompletableDeferred<Unit>()
        fake.paymentGate = gateA
        val first = settings.launch { billing.executeConfirmedCharge("25") }
        settingsEventually("first charge started") { fake.calls("billingCharge g1 default 25").isNotEmpty() }

        settings.selectScope(work)
        val gateB = CompletableDeferred<Unit>()
        fake.paymentGate = gateB
        val second = settings.launch { billing.executeConfirmedCharge("50") }
        settingsEventually("second charge started") { fake.calls("billingCharge g1 work 50").isNotEmpty() }
        gateA.complete(Unit)
        first.join()
        assertTrue(billing.now.busy)
        assertEquals(BillingChargePhase.Charging, billing.phase)
        assertFalse("default's refusal shows nothing on work", billing.now.needsStepUp)

        gateB.complete(Unit)
        second.join()
        assertFalse(billing.now.busy)
        assertTrue(billing.now.needsStepUp)
    }

    @Test
    fun centsReadAsDollarsAndStoredAmountsReadAsIosReadsThem() {
        assertEquals("$12.34", billingDollars(1234))
        assertEquals("$0.05", billingDollars(5))
        assertEquals("$0.00", billingDollars(0))
        assertEquals("$1000.00", billingDollars(100_000))
        assertEquals("-$2.50", billingDollars(-250))
        assertEquals("-$92233720368547758.08", billingDollars(Long.MIN_VALUE))
        assertEquals("1250.50", billingAutoReloadAmount(null, "$1,250.50"))
        assertEquals("15", billingAutoReloadAmount("15", "$99"))
        assertNull(billingAutoReloadAmount(null, "—"))
        assertNull(billingAutoReloadAmount("0", "-5", "NaN", "10d"))
    }

    // MARK: Money paths

    /** A charge whose answer was lost keeps its key; retrying the same amount replays it, so the gateway charges once. */
    @Test
    fun aRetryAfterALostAnswerReusesTheKeyAndTheGatewayChargesOnce() = settingsPagesWithModel(directory) { fake, model ->
        val billing = model.billing
        billing.pollIntervalOverrideMs = 5
        model.openBilling()

        fake.dropNextChargeAnswer = true
        model.topUp("25")
        val lost = billing.phase as BillingChargePhase.Unconfirmed
        assertTrue(lost.message.startsWith("Couldn't confirm the charge: Connection failed: socket closed."))
        assertTrue(lost.message.contains("Check the billing portal"))
        assertNull("never reported as added", billing.now.notice)
        val key = billing.now.lastIdempotencyKey!!
        assertTrue(key.startsWith("chg-"))
        assertEquals(PendingBillingCharge(key, "25"), billing.pendingCharge(model.settings.scope!!))
        assertEquals("the gateway made it once", 1, fake.chargesMade.size)

        model.topUp("25")
        assertEquals(listOf(key, key), fake.chargeKeys)
        assertEquals("the retry replayed it, no second charge", 1, fake.chargesMade.size)
        settingsEventually("the replayed charge settles") { billing.phase is BillingChargePhase.Settled }
        assertNull(billing.now.lastIdempotencyKey)

        // Another amount is another payment, with its own key.
        fake.dropNextChargeAnswer = true
        model.topUp("30")
        val thirtyKey = billing.now.lastIdempotencyKey!!
        assertNotEquals(key, thirtyKey)
        model.topUp("40")
        assertNotEquals(thirtyKey, fake.chargeKeys.last())
        assertEquals(3, fake.chargesMade.size)
    }

    /** A second tap on the question, or a second write under it, sends one charge, one upgrade and one step-up. */
    @Test
    fun aDoubleTapSendsOneChargeOneUpgradeAndOneStepUp() = settingsPagesWithModel(directory) { fake, model ->
        val settings = model.settings
        val billing = model.billing
        billing.pollIntervalOverrideMs = 5
        model.openBilling()

        fake.paymentGate = CompletableDeferred()
        billing.selectPreset("25")
        billing.requestTopUpConfirmation()
        val charge = billing.now.activeConfirmation!!
        val first = billing.confirm(charge)
        assertNotNull(first)
        assertNull("an answered question takes no second tap", billing.confirm(charge))
        // Two writes queued for the same confirmed amount: the second finds the first out.
        val again = settings.launch { billing.executeConfirmedCharge("25") }
        again.join()
        settingsEventually("the charge is out") { fake.calls("billingCharge").size == 1 }
        assertTrue(billing.now.busy)
        fake.paymentGate!!.complete(Unit)
        first!!.join()
        settings.launch { billing.executeConfirmedCharge("25") }.join()
        assertEquals("nothing starts while the charge is followed", 1, fake.calls("billingCharge").size)
        settingsEventually("settled") { billing.phase is BillingChargePhase.Settled }
        assertEquals(1, fake.calls("billingCharge").size)
        assertEquals(1, fake.chargesMade.size)

        // The upgrade's question, twice.
        billing.beginPlanChange("max")
        val upgrade = billing.now.activeConfirmation!!
        fake.paymentGate = CompletableDeferred()
        val up = billing.confirm(upgrade)!!
        assertNull(billing.confirm(upgrade))
        settings.launch { billing.executeConfirmedPlanChange((upgrade as BillingConfirmation.PlanChange).preview) }.join()
        settingsEventually("the upgrade is out") { fake.calls("subscriptionUpgrade").size == 1 }
        fake.paymentGate!!.complete(Unit)
        up.join()
        assertEquals(1, fake.upgradeKeys.size)
        fake.paymentGate = null

        // Allow Billing Changes, twice.
        fake.stepUpGate = CompletableDeferred()
        val stepUp = billing.launchStartStepUp()
        billing.launchStartStepUp().join()
        settingsEventually("the step-up is out") { fake.calls("billingStepUp").size == 1 }
        fake.stepUpGate!!.complete(Unit)
        stepUp.join()
        assertEquals(1, fake.calls("billingStepUp").size)
    }

    /** The app going to the background and back mid-payment sends nothing again; a lost answer is replayed with its key. */
    @Test
    fun backgroundingMidPaymentSendsNoSecondRequest() = settingsPagesWithModel(directory) { fake, model ->
        val billing = model.billing
        billing.pollIntervalOverrideMs = 5
        model.openBilling()

        fake.paymentGate = CompletableDeferred()
        val charge = model.topUp("25", wait = false)!!
        settingsEventually("the charge is out") { fake.calls("billingCharge").size == 1 }
        model.onBackground()
        delay(50)
        model.onForeground()
        delay(50)
        billing.load() // the page shows again: it re-reads, and sends nothing else
        fake.paymentGate!!.complete(Unit)
        charge.join()
        settingsEventually("settled") { billing.phase is BillingChargePhase.Settled }
        assertEquals(1, fake.calls("billingCharge").size)
        assertEquals(1, fake.chargesMade.size)

        // The answer is lost while the app is away: unconfirmed, the key kept; back in front, the retry replays it.
        fake.dropNextChargeAnswer = true
        fake.paymentGate = CompletableDeferred()
        val lost = model.topUp("50", wait = false)!!
        settingsEventually("the second charge is out") { fake.calls("billingCharge").size == 2 }
        model.onBackground()
        fake.paymentGate!!.complete(Unit)
        lost.join()
        model.onForeground()
        fake.paymentGate = null
        assertTrue(billing.phase is BillingChargePhase.Unconfirmed)
        assertEquals("nothing was sent again on the way back", 2, fake.calls("billingCharge").size)
        model.topUp("50")
        assertEquals(fake.chargeKeys[1], fake.chargeKeys[2])
        assertEquals(2, fake.chargesMade.size)
    }

    /** A scope switch mid-charge: the other scope shows nothing of it, its poller stops, and its own scope keeps the key. */
    @Test
    fun aScopeSwitchMidChargeShowsNothingElsewhereAndKeepsTheKeyForItsScope() = settingsPagesWithModel(directory) { fake, model ->
        val settings = model.settings
        val billing = model.billing
        billing.pollIntervalOverrideMs = 5
        fake.chargePendingPolls = 1_000_000
        model.openBilling()

        fake.paymentGate = CompletableDeferred()
        fake.dropNextChargeAnswer = true
        val charge = model.topUp("25", wait = false)!!
        settingsEventually("the charge is out") { fake.calls("billingCharge").size == 1 }
        val key = billing.now.lastIdempotencyKey!!
        settings.selectScope(work)
        billing.load()
        fake.paymentGate!!.complete(Unit)
        charge.join()
        fake.paymentGate = null
        assertEquals(BillingChargePhase.Idle, billing.phase)
        assertFalse(billing.now.busy)
        assertNull(billing.now.lastIdempotencyKey)
        assertNull(billing.pendingCharge(work))

        // Back on default: the kept key returns, and the retry replays it.
        settings.selectScope(default)
        billing.load()
        assertEquals(key, billing.now.lastIdempotencyKey)
        model.topUp("25")
        assertEquals(listOf(key, key), fake.chargeKeys)
        assertEquals(1, fake.chargesMade.size)
        assertTrue(billing.phase is BillingChargePhase.Polling)

        // Its poller stops when the scope moves; nothing lands on work.
        settingsEventually("polling") { fake.calls("billingChargeStatus").size > 2 }
        settings.selectScope(work)
        val reads = fake.calls("billingChargeStatus").size
        delay(100)
        assertTrue(fake.calls("billingChargeStatus").size <= reads + 1)
        assertEquals(BillingChargePhase.Idle, billing.phase)
    }

    /** Leaving the page mid-charge: the charge still finishes on its own scope, once; a late step-up event opens nothing. */
    @Test
    fun aLateResultAfterLeavingThePageLandsOnItsScopeAndALateStepUpOpensNothing() = settingsPagesWithModel(directory) { fake, model ->
        val settings = model.settings
        val billing = model.billing
        val opened = mutableListOf<String>()
        settings.browser = ExternalBrowser { opened += it; true }
        billing.pollIntervalOverrideMs = 5
        model.openBilling()

        fake.paymentGate = CompletableDeferred()
        val charge = model.topUp("25", wait = false)!!
        settingsEventually("the charge is out") { fake.calls("billingCharge").size == 1 }
        settings.openPane(SettingsPaneId.Vault)
        fake.paymentGate!!.complete(Unit)
        charge.join()
        fake.paymentGate = null
        settingsEventually("followed to the end") { billing.phase is BillingChargePhase.Settled }
        assertEquals(default, settings.scope)
        assertEquals(1, fake.calls("billingCharge").size)

        // A step-up started on the page; Back to the main page; its event arrives late.
        fake.requireStepUp += "g1/default"
        settings.openPane(SettingsPaneId.Billing)
        fake.stepUpGate = CompletableDeferred()
        val stepUp = billing.launchStartStepUp()
        settingsEventually("the step-up is out") { fake.calls("billingStepUp").size == 1 }
        settings.showMainPage()
        fake.emitGateway("g1", "billing.step_up.verification", """{"verification_url":"https://nousresearch.com/device?code=LATE","user_code":"LATE"}""")
        fake.drainEvents(model)
        assertNull(billing.now.stepUpUserCode)
        assertNull(billing.now.stepUpVerificationUrl)
        assertTrue(opened.isEmpty())
        fake.stepUpGate!!.complete(Unit)
        stepUp.join()

        // Closing Settings drops a waiting step-up the same way; an event nobody asked for shows nothing.
        settings.openPane(SettingsPaneId.Billing)
        fake.stepUpGate = CompletableDeferred()
        val closed = billing.launchStartStepUp()
        settingsEventually("the second step-up is out") { fake.calls("billingStepUp").size == 2 }
        settings.handleClosed()
        settings.handleShown()
        fake.emitGateway("g1", "billing.step_up.verification", """{"verification_url":"https://nousresearch.com/device?code=GONE","user_code":"GONE"}""")
        fake.emitGateway("g2", "billing.step_up.verification", """{"verification_url":"https://nousresearch.com/device?code=OTHER","user_code":"OTHER"}""")
        fake.drainEvents(model)
        assertNull(billing.now.stepUpUserCode)
        assertTrue(opened.isEmpty())
        fake.stepUpGate!!.complete(Unit)
        closed.join()
    }

    /** The step-up waits for the user's own approval in the browser; a scope switch drops it cleanly, and its late answer lands nowhere. */
    @Test
    fun theStepUpIsNeverApprovedByTheAppAndAScopeSwitchCancelsItCleanly() = settingsPagesWithModel(directory) { fake, model ->
        val settings = model.settings
        val billing = model.billing
        val opened = mutableListOf<String>()
        settings.browser = ExternalBrowser { opened += it; true }
        fake.requireStepUp += "g1/default"
        model.openBilling()
        model.topUp("25")
        assertTrue(billing.now.needsStepUp)
        val key = billing.now.lastIdempotencyKey!!

        fake.stepUpGate = CompletableDeferred()
        val stepUp = billing.launchStartStepUp()
        settingsEventually("the step-up is out") { fake.calls("billingStepUp").size == 1 }
        fake.emitGateway("g1", "billing.step_up.verification", """{"verification_url":"https://nousresearch.com/device?code=HERM-1","user_code":"HERM-1"}""")
        settingsEventually("the code shows") { billing.now.stepUpUserCode == "HERM-1" }
        assertEquals(listOf("https://nousresearch.com/device?code=HERM-1"), opened)
        assertTrue("still waiting for the user", billing.now.stepUpInProgress)
        assertTrue(billing.now.needsStepUp)
        assertEquals("the app sends nothing else while it waits", listOf("billingStepUp g1 default"), fake.calls.filter { it.startsWith("billingStepUp") })
        assertEquals(1, fake.calls("billingCharge").size)

        settings.selectScope(work)
        billing.load()
        assertFalse(billing.now.stepUpInProgress)
        assertNull(billing.now.stepUpUserCode)
        assertNull(billing.now.stepUpVerificationUrl)
        fake.emitGateway("g1", "billing.step_up.verification", """{"verification_url":"https://nousresearch.com/device?code=HERM-2","user_code":"HERM-2"}""")
        fake.drainEvents(model)
        assertNull(billing.now.stepUpUserCode)
        assertEquals(1, opened.size)
        fake.stepUpGate!!.complete(Unit)
        stepUp.join()
        assertNull("the late answer lands nowhere", billing.now.notice)
        assertFalse(billing.now.needsStepUp)

        // Default's refused charge keeps its key for the retry; nothing was charged meanwhile.
        settings.selectScope(default)
        assertEquals(key, billing.now.lastIdempotencyKey)
        assertEquals(1, fake.calls("billingCharge").size)
    }

    /** Never log a card, a key or a payment id: the state, its records and the gateway's call log print none. */
    @Test
    fun nothingPrintsAKeyAChargeIdOrTheCard() = settingsPagesWithModel(directory) { fake, model ->
        val billing = model.billing
        billing.pollIntervalOverrideMs = 5
        fake.chargePendingPolls = 1_000_000
        fake.billingByScope["g1/work"] = SettingsPagesFakeGateway.seedLinkBilling()
        model.openBilling()

        val printed = mutableListOf<String>()
        fun print() {
            printed += billing.now.toString()
            printed += billing.phase.toString()
            printed += billing.pendingCharge(default).toString()
            printed += billing.pendingUpgrade(default).toString()
        }

        fake.dropNextChargeAnswer = true
        model.topUp("25")
        val key = billing.now.lastIdempotencyKey!!
        print()
        model.topUp("25")
        val chargeId = (billing.phase as BillingChargePhase.Polling).chargeId
        print()
        billing.beginPlanChange("max")
        fake.upgradeStatusByScope["g1/default"] = "requires_action"
        billing.confirm(billing.now.activeConfirmation!!)!!.join()
        val upgradeKey = billing.now.lastUpgradeIdempotencyKey!!
        print()
        model.settings.selectScope(work)
        billing.load()
        print()
        assertTrue(printed.any { it.contains("hasPendingKey=true") })
        for (secret in listOf(key, chargeId, upgradeKey, "4242", "Visa", "ada@example.org")) {
            assertTrue("$secret printed", printed.none { it.contains(secret) })
            assertTrue("$secret in the call log", fake.calls.none { it.contains(secret) })
        }
    }

    // MARK: Fix round 1 (Neon review)

    /** P1: a refusal that lands after the page left arms no step-up, so a later verification event opens nothing. */
    @Test
    fun aLateStepUpRefusalAfterLeavingBillingArmsNothing() = settingsPagesWithModel(directory) { fake, model ->
        val settings = model.settings
        val billing = model.billing
        val opened = mutableListOf<String>()
        settings.browser = ExternalBrowser { opened += it; true }
        model.openBilling()
        fake.requireStepUp += "g1/default"

        suspend fun eventOpensNothing(code: String) {
            fake.emitGateway("g1", "billing.step_up.verification", """{"verification_url":"https://nousresearch.com/device?code=$code","user_code":"$code"}""")
            fake.drainEvents(model)
            assertNull("no code is stored off the page", billing.now.stepUpUserCode)
            assertNull(billing.now.stepUpVerificationUrl)
            assertTrue("nothing opens off the page", opened.isEmpty())
        }

        // A phone's Back to the main page while a charge is out; its `insufficient_scope` lands after.
        fake.paymentGate = CompletableDeferred()
        val charge = model.topUp("25", wait = false)!!
        settingsEventually("the charge is out") { fake.calls("billingCharge").size == 1 }
        settings.showMainPage()
        fake.paymentGate!!.complete(Unit)
        charge.join()
        assertTrue("the refusal still lands on its own scope", billing.now.needsStepUp)
        eventOpensNothing("LATE-1")

        // Settings closed while an upgrade is out; its `insufficient_scope` lands after.
        settings.openPane(SettingsPaneId.Billing)
        fake.requireStepUp -= "g1/default"
        billing.beginPlanChange("max")
        val upgrade = billing.now.activeConfirmation!!
        fake.requireStepUp += "g1/default"
        fake.paymentGate = CompletableDeferred()
        val job = billing.confirm(upgrade)!!
        settingsEventually("the upgrade is out") { fake.calls("subscriptionUpgrade").size == 1 }
        settings.handleClosed()
        fake.paymentGate!!.complete(Unit)
        job.join()
        fake.paymentGate = null
        assertTrue(billing.now.needsStepUp)
        eventOpensNothing("LATE-2")

        // Back on the page, the step-up the user starts shows its code and opens its page.
        settings.handleShown()
        settings.openPane(SettingsPaneId.Billing)
        fake.stepUpGate = CompletableDeferred()
        val stepUp = billing.launchStartStepUp()
        settingsEventually("the step-up is out") { fake.calls("billingStepUp").size == 1 }
        fake.emitGateway("g1", "billing.step_up.verification", """{"verification_url":"https://nousresearch.com/device?code=ON-PAGE","user_code":"ON-PAGE"}""")
        settingsEventually("the code shows") { billing.now.stepUpUserCode == "ON-PAGE" }
        assertEquals(listOf("https://nousresearch.com/device?code=ON-PAGE"), opened)
        fake.stepUpGate!!.complete(Unit)
        stepUp.join()
    }

    /** On a wide window the page stays beside the main page when Settings is chosen afresh: it still takes its step-up. */
    @Test
    fun onAWideWindowBillingBesideTheListStillTakesItsStepUp() = settingsPagesWithModel(directory) { fake, model ->
        val settings = model.settings
        val billing = model.billing
        val opened = mutableListOf<String>()
        settings.browser = ExternalBrowser { opened += it; true }
        settings.setPageBesideList(true)
        model.openBilling()
        settings.showMainPage()
        assertTrue(settings.shell.value.shows(SettingsPaneId.Billing))
        fake.stepUpGate = CompletableDeferred()
        val stepUp = billing.launchStartStepUp()
        settingsEventually("the step-up is out") { fake.calls("billingStepUp").size == 1 }
        fake.emitGateway("g1", "billing.step_up.verification", """{"verification_url":"https://nousresearch.com/device?code=WIDE","user_code":"WIDE"}""")
        settingsEventually("the code shows") { billing.now.stepUpUserCode == "WIDE" }
        assertEquals(1, opened.size)
        fake.stepUpGate!!.complete(Unit)
        stepUp.join()
        assertFalse(billing.now.stepUpInProgress)

        // A phone has no page beside the list: Back takes Billing off screen.
        settings.setPageBesideList(false)
        assertFalse(settings.shell.value.shows(SettingsPaneId.Billing))
    }

    /** P2: leaving Billing drops its open questions, the step-up's code and its wait, but never a charge's kept key. */
    @Test
    fun leavingBillingDropsItsQuestionsAndStepUpButKeepsTheChargeKey() = settingsPagesWithModel(directory) { fake, model ->
        val settings = model.settings
        val billing = model.billing
        billing.pollIntervalOverrideMs = 5
        model.openBilling()

        // A quote first (before the account needs a step-up), then a refused charge that keeps its key.
        billing.beginPlanChange("starter")
        assertNotNull(billing.now.pendingPreview)
        fake.requireStepUp += "g1/default"
        model.topUp("25")
        val key = billing.now.lastIdempotencyKey!!

        // A step-up out, its code shown; then every question staged.
        fake.stepUpGate = CompletableDeferred()
        val stepUp = billing.launchStartStepUp()
        settingsEventually("the step-up is out") { fake.calls("billingStepUp").size == 1 }
        fake.emitGateway("g1", "billing.step_up.verification", """{"verification_url":"https://nousresearch.com/device?code=HERM-9","user_code":"HERM-9"}""")
        settingsEventually("the code shows") { billing.now.stepUpUserCode == "HERM-9" }
        billing.selectPreset("25")
        billing.requestTopUpConfirmation()
        billing.requestSaveAutoReload()
        billing.requestKeepGoingChange(true)
        billing.requestDisableAutoReload()
        billing.requestCancelPlan()
        billing.requestResumeSubscription()
        with(billing.now) {
            assertEquals("25", pendingChargeConfirmationAmount)
            assertNotNull(pendingAutoReloadSave)
            assertEquals(true, pendingKeepGoingConfirmation)
            assertTrue(pendingAutoReloadDisableConfirmation && pendingCancelConfirmation && pendingResumeConfirmation)
        }

        // Back to the main page: Compose drops the dialog without a dismiss, so the model must.
        settings.showMainPage()
        with(billing.now) {
            assertNull(activeConfirmation)
            assertNull(pendingChargeConfirmationAmount)
            assertNull(pendingAutoReloadSave)
            assertNull(pendingKeepGoingConfirmation)
            assertNull(pendingPreview)
            assertFalse(pendingAutoReloadDisableConfirmation || pendingCancelConfirmation || pendingResumeConfirmation)
            assertNull("the code goes with the page", stepUpUserCode)
            assertNull(stepUpVerificationUrl)
            assertFalse("the wait goes too, so the step-up can be asked again", stepUpInProgress)
            assertEquals("a charge's kept key survives, as on iOS", key, lastIdempotencyKey)
        }
        assertEquals(key, billing.pendingCharge(default)?.idempotencyKey)

        // The abandoned step-up's late answer lands nowhere.
        fake.stepUpGate!!.complete(Unit)
        stepUp.join()
        assertTrue(billing.now.needsStepUp)
        assertNull(billing.now.notice)

        // Back on the page nothing re-asks; the step-up starts again, and the retry replays the kept key.
        settings.openPane(SettingsPaneId.Billing)
        assertNull(billing.now.activeConfirmation)
        fake.stepUpGate = null
        billing.startStepUp()
        assertFalse(billing.now.needsStepUp)
        model.topUp("25")
        assertEquals(key, fake.chargeKeys.last())
        assertEquals(1, fake.chargesMade.size)

        // A quote that lands after Settings closed asks nothing when it comes back.
        fake.previewGate = CompletableDeferred()
        val preview = settings.launch { billing.beginPlanChange("max") }
        settingsEventually("the quote is out") { fake.calls("subscriptionPreview").size == 2 }
        settings.handleClosed()
        fake.previewGate!!.complete(Unit)
        preview.join()
        settings.handleShown()
        settings.openPane(SettingsPaneId.Billing)
        assertNull("no question for a quote asked off the page", billing.now.activeConfirmation)
        assertTrue(fake.calls("subscriptionUpgrade").isEmpty())
    }

    /** P2: the poller waits out `retry_after`, else backs off, rather than reading again at its interval. */
    @Test
    fun thePollerWaitsOutRetryAfterAndBacksOffWithoutIt() = settingsPagesWithModel(directory) { fake, model ->
        val billing = model.billing
        billing.pollIntervalOverrideMs = 5
        billing.pollBackoffOverrideMs = 250
        model.openBilling()
        fake.chargeStatusScript += listOf(
            chargeStatus(null, ok = false, error = "rate_limited", retryAfter = 0.5),
            chargeStatus(null, ok = false, error = "stripe_unavailable"),
            chargeStatus(),
        )
        model.topUp("25")
        settingsEventually("the charge settles", timeoutMs = 6_000) { billing.phase is BillingChargePhase.Settled }
        val t = fake.chargeStatusTimes
        assertTrue("reads: $t", t.size >= 4)
        assertTrue("waited retry_after (500 ms), not the backoff or the interval: ${t[1] - t[0]} ms", t[1] - t[0] >= 500)
        assertTrue("backed off (250 ms) with no retry_after: ${t[2] - t[1]} ms", t[2] - t[1] >= 250)
    }

    /** P2: a retryable refusal keeps the charge's key so the retry replays it; a decline drops it. */
    @Test
    fun aRetryableRefusalKeepsTheChargeKeyAndADeclineDropsIt() = settingsPagesWithModel(directory) { fake, model ->
        val billing = model.billing
        billing.pollIntervalOverrideMs = 5
        model.openBilling()

        for (code in listOf("rate_limited", "timeout", "transport", "temporarily_unavailable", "endpoint_unavailable")) {
            fake.chargeRefusals += code
            model.topUp("25")
            assertEquals(BillingChargePhase.Failed("Charge failed ($code)."), billing.phase)
            assertFalse(billing.now.needsStepUp)
            assertNotNull("$code keeps the key", billing.now.lastIdempotencyKey)
        }
        val kept = fake.chargeKeys.first()
        assertEquals("every retry replayed one key", listOf(kept), fake.chargeKeys.distinct())
        assertEquals(kept, billing.pendingCharge(default)?.idempotencyKey)
        model.topUp("25")
        assertEquals(kept, fake.chargeKeys.last())
        assertEquals("accepted once", 1, fake.chargesMade.size)
        settingsEventually("settled") { billing.phase is BillingChargePhase.Settled }

        // A decline is final: its key goes, and the next top-up is a new payment.
        fake.chargeRefusals += "card_declined"
        model.topUp("25")
        val declined = fake.chargeKeys.last()
        assertNotEquals(kept, declined)
        assertEquals(BillingChargePhase.Failed("Charge failed (card_declined)."), billing.phase)
        assertNull(billing.now.lastIdempotencyKey)
        assertNull(billing.pendingCharge(default))
        model.topUp("25")
        assertNotEquals("a declined charge's key is not replayed", declined, fake.chargeKeys.last())
    }
}
