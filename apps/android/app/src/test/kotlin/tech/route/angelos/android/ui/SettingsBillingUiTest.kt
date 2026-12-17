package tech.route.angelos.android.ui

import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.lifecycle.Lifecycle
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.R
import tech.route.angelos.android.core.BillingAutoReload
import tech.route.angelos.android.core.BillingAutoReloadCard
import tech.route.angelos.android.core.BillingCardInfo
import tech.route.angelos.android.core.BillingChargeOutcome
import tech.route.angelos.android.core.BillingChargeStatus
import tech.route.angelos.android.core.BillingMonthlyCap
import tech.route.angelos.android.core.BillingMutationOutcome
import tech.route.angelos.android.core.BillingPaymentMethod
import tech.route.angelos.android.core.BillingState
import tech.route.angelos.android.core.ConnectionStatus
import tech.route.angelos.android.core.CurrentSubscription
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.SettingsGroupId
import tech.route.angelos.android.core.SettingsPageId
import tech.route.angelos.android.core.SubscriptionPreview
import tech.route.angelos.android.core.SubscriptionState
import tech.route.angelos.android.core.SubscriptionTierOption
import tech.route.angelos.android.core.SubscriptionUpgradeOutcome
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.BillingChargePhase
import tech.route.angelos.android.model.ConnectionState
import tech.route.angelos.android.model.SettingsHome
import tech.route.angelos.android.model.SettingsPage
import tech.route.angelos.android.platform.SecureWindows
import java.util.Collections
import kotlinx.coroutines.CompletableDeferred
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows
import org.robolectric.annotation.Config

/**
 * Settings ▸ Billing (`AdminBillingView`): its row on the main page opens it under `FLAG_SECURE`
 * (the core's `holds_secrets`); a top-up asks first, sends one charge however often its question
 * is tapped or the app leaves the front, and shows "added" only once the gateway says it settled;
 * the step-up's code arrives from the gateway and its page opens in the browser for the user to
 * approve; a plan change shows its cost first, and cancelling asks.
 */
@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w1000dp-h700dp")
class SettingsBillingUiTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    @get:Rule
    val directory = TemporaryFolder()

    private fun text(id: Int, vararg args: Any) = compose.activity.getString(id, *args)

    private fun activitySecure(): Boolean = SecureWindows.isSecure(compose.activity.window)

    private fun show(model: AppModel) {
        compose.runOnUiThread {
            val activity = compose.activity
            activity.setContentView(ComposeView(activity).apply { setContent { AngelosTheme { AngelosApp(model) } } })
        }
        compose.waitUntil(10_000) {
            compose.onAllNodesWithText(text(R.string.destination_settings)).fetchSemanticsNodes().isNotEmpty()
        }
        compose.waitUntil(10_000) { compose.runOnIdle { model.stateFor("g1") == ConnectionState.Connected && model.chat.profiles("g1").isNotEmpty() } }
        compose.onNode(hasText(text(R.string.destination_settings)) and hasClickAction()).performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag(SETTINGS_MAIN_PAGE_TAG).fetchSemanticsNodes().isNotEmpty() }
    }

    private fun openBilling(model: AppModel) {
        show(model)
        compose.onNodeWithTag(settingsRowTag(SettingsPage.Billing)).performScrollTo().performClick()
        compose.waitForIdle()
        waitForTag(BILLING_ADD_CREDITS_TAG)
    }

    private fun waitForTag(tag: String, timeoutMs: Long = 5_000) =
        compose.waitUntil(timeoutMs) { compose.onAllNodesWithTag(tag).fetchSemanticsNodes().isNotEmpty() }

    private fun waitForText(value: String, timeoutMs: Long = 5_000) =
        compose.waitUntil(timeoutMs) { compose.onAllNodesWithText(value).fetchSemanticsNodes().isNotEmpty() }

    private fun button(label: String) = compose.onNode(hasText(label) and hasClickAction())

    /** Ask for the selected preset ($10): the question shows and nothing is charged yet. */
    private fun askForTen(fake: BillingUiFakeGateway) {
        compose.onNodeWithTag(BILLING_ADD_CREDITS_TAG).performScrollTo().performClick()
        waitForText(text(R.string.settings_billing_charge_title, "10"))
        compose.onNodeWithText(text(R.string.settings_billing_charge_message, "10")).assertIsDisplayed()
        assertTrue("nothing is charged before the user confirms", fake.charges.isEmpty())
    }

    @Test
    fun theBillingRowOpensItsPageUnderFlagSecure() = withUiModel { _, model ->
        show(model)
        val account = SettingsHome.groups.single { it.id == SettingsGroupId.TOOLS_AND_ACCOUNT }
        assertEquals(
            listOf(SettingsPageId.CAPABILITIES, SettingsPageId.STATUS_AND_USAGE, SettingsPageId.VAULT, SettingsPageId.BILLING),
            account.pages.map { it.id },
        )
        assertTrue(SettingsPage.Billing.holdsSecrets)
        assertFalse(activitySecure())

        compose.onNodeWithTag(settingsRowTag(SettingsPage.Billing)).performScrollTo().performClick()
        compose.waitForIdle()
        assertEquals(SettingsPage.Billing, model.settings.shell.value.page)
        compose.onNodeWithTag(SETTINGS_SUB_PAGE_TAG).assertIsDisplayed()
        compose.onNodeWithTag("settings-scope-picker").assertIsDisplayed()
        assertTrue("Billing holds FLAG_SECURE", activitySecure())
        waitForTag(BILLING_ADD_CREDITS_TAG)
        compose.onNodeWithText("$25.00").assertIsDisplayed()
        compose.onNodeWithText("Visa •••• 4242").assertIsDisplayed()
        compose.onNodeWithTag(billingTierTag("pro")).performScrollTo().assertIsNotEnabled()
        compose.onNodeWithTag(billingTierTag("max")).performScrollTo().assertIsEnabled()

        compose.onNodeWithTag(settingsRowTag(SettingsPage.General)).performScrollTo().performClick()
        compose.waitForIdle()
        assertFalse("leaving Billing lets go of FLAG_SECURE", activitySecure())
    }

    @Test
    fun addingCreditsAsksFirstAndSaysAddedOnlyOnceTheGatewaySettlesIt() = withUiModel { fake, model ->
        fake.chargeGate = CompletableDeferred()
        openBilling(model)
        askForTen(fake)
        button(text(R.string.settings_billing_charge_confirm)).performClick()
        compose.waitUntil(5_000) { fake.charges.size == 1 }
        waitForTag(BILLING_CHARGE_PHASE_TAG)
        compose.onNodeWithText(text(R.string.settings_billing_charging)).performScrollTo().assertIsDisplayed()
        compose.onNodeWithTag(BILLING_ADD_CREDITS_TAG).assertIsNotEnabled()

        fake.chargeGate!!.complete(Unit)
        waitForText(text(R.string.settings_billing_added, "10"))
        assertEquals(listOf("10"), fake.charges)
        assertEquals(BillingChargePhase.Settled("10", "2026-11-13T10:02:00Z"), model.settings.billing.state.value.chargePhase)
        waitForText("$35.00")

        // Cancelling the question sends nothing.
        compose.onNodeWithTag(BILLING_ADD_CREDITS_TAG).performScrollTo().performClick()
        waitForText(text(R.string.settings_billing_charge_title, "10"))
        button(text(R.string.chat_cancel)).performClick()
        compose.waitForIdle()
        assertEquals(1, fake.charges.size)
    }

    @Test
    fun aDoubleTapOnChargeSendsOneCharge() = withUiModel { fake, model ->
        fake.chargeGate = CompletableDeferred()
        openBilling(model)
        askForTen(fake)
        // Two taps land before the dialog can close: the second must not charge again.
        val onClick = button(text(R.string.settings_billing_charge_confirm)).fetchSemanticsNode().config[SemanticsActions.OnClick].action!!
        compose.runOnUiThread {
            onClick()
            onClick()
        }
        compose.waitForIdle()
        fake.chargeGate!!.complete(Unit)
        waitForText(text(R.string.settings_billing_added, "10"))
        assertEquals(listOf("10"), fake.charges)
        assertEquals(1, fake.chargeKeys.toSet().size)
    }

    @Test
    fun aQuestionLeftOpenIsNotAskedAgainWhenSettingsComesBack() = withUiModel { fake, model ->
        openBilling(model)
        askForTen(fake)
        // Settings leaves the screen with the question open: Compose drops the dialog without a dismiss.
        compose.onNode(hasText(text(R.string.destination_chats)) and hasClickAction()).performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag(SETTINGS_MAIN_PAGE_TAG).fetchSemanticsNodes().isEmpty() }
        compose.onNode(hasText(text(R.string.destination_settings)) and hasClickAction()).performClick()
        waitForTag(BILLING_ADD_CREDITS_TAG)
        compose.waitForIdle()
        assertTrue(
            "the abandoned top-up is not asked again",
            compose.onAllNodesWithText(text(R.string.settings_billing_charge_title, "10")).fetchSemanticsNodes().isEmpty(),
        )
        assertTrue(fake.charges.isEmpty())
    }

    @Test
    fun leavingTheFrontMidChargeSendsNoSecondCharge() = withUiModel { fake, model ->
        fake.chargeGate = CompletableDeferred()
        openBilling(model)
        askForTen(fake)
        button(text(R.string.settings_billing_charge_confirm)).performClick()
        compose.waitUntil(5_000) { fake.charges.size == 1 }

        // The app goes to the background and comes back while the charge is out.
        compose.activityRule.scenario.moveToState(Lifecycle.State.CREATED)
        compose.runOnUiThread { model.onBackground() }
        compose.activityRule.scenario.moveToState(Lifecycle.State.RESUMED)
        compose.runOnUiThread { model.onForeground() }
        compose.waitForIdle()
        assertEquals(1, fake.charges.size)

        fake.chargeGate!!.complete(Unit)
        waitForText(text(R.string.settings_billing_added, "10"))
        assertEquals("one charge, however the app came back", listOf("10"), fake.charges)
    }

    @Test
    fun theStepUpCodeArrivesFromTheGatewayAndItsPageOpensForTheUserToApprove() = withUiModel { fake, model ->
        fake.requireStepUp = true
        fake.stepUpGate = CompletableDeferred()
        openBilling(model)
        askForTen(fake)
        button(text(R.string.settings_billing_charge_confirm)).performClick()
        waitForTag(BILLING_STEP_UP_TAG)
        // The refusal shows above, and again as the top-up's outcome.
        assertEquals(2, compose.onAllNodesWithText("Authorize billing scope in browser.").fetchSemanticsNodes().size)
        compose.onNodeWithText(text(R.string.settings_billing_step_up_note)).performScrollTo().assertIsDisplayed()

        compose.onNodeWithTag(BILLING_STEP_UP_TAG).performScrollTo().performClick()
        waitForTag(BILLING_STEP_UP_CODE_TAG)
        compose.onNodeWithText("HERM-4242").assertIsDisplayed()
        compose.onNodeWithText(text(R.string.settings_billing_waiting_approval)).assertIsDisplayed()
        compose.onNodeWithTag(BILLING_STEP_UP_TAG).assertIsNotEnabled()
        val opened = Shadows.shadowOf(compose.activity).nextStartedActivity
        assertEquals("https://nousresearch.com/device?code=HERM-4242", opened?.data?.toString())
        assertTrue("the user approves it, not the app", model.settings.billing.state.value.needsStepUp)
        assertEquals(1, fake.stepUps.size)

        fake.stepUpGate!!.complete(Unit)
        compose.waitUntil(5_000) { compose.onAllNodesWithTag(BILLING_STEP_UP_TAG).fetchSemanticsNodes().isEmpty() }
        waitForText("Step-up verification complete.")

        // The retry replays the refused charge's key.
        askForTen(fake.also { it.charges.clear() })
        button(text(R.string.settings_billing_charge_confirm)).performClick()
        waitForText(text(R.string.settings_billing_added, "10"))
        assertEquals(1, fake.chargeKeys.toSet().size)
    }

    @Test
    fun aPlanChangeShowsItsCostFirstAndCancellingThePlanAsksFirst() = withUiModel { fake, model ->
        openBilling(model)
        compose.onNodeWithTag(billingTierTag("max")).performScrollTo().performClick()
        waitForText(text(R.string.settings_billing_plan_change_title, "Max"))
        compose.onNodeWithText(
            text(R.string.settings_billing_charged_now, "$75.00") + " " + text(R.string.settings_billing_credits_delta, "+$75.00"),
        ).assertIsDisplayed()
        assertTrue("nothing changes before the user confirms", fake.upgrades.isEmpty())
        button(text(R.string.settings_billing_change_plan)).performClick()
        waitForText("Upgraded to Max.")
        assertEquals(listOf("max"), fake.upgrades)

        compose.onNodeWithTag("settings-billing-cancel-plan").performScrollTo().performClick()
        waitForText(text(R.string.settings_billing_cancel_plan_title))
        compose.onNodeWithText(text(R.string.settings_billing_cancel_plan_message)).assertIsDisplayed()
        button(text(R.string.chat_cancel)).performClick()
        compose.waitForIdle()
        assertTrue("dismissing cancels nothing", fake.changes.isEmpty())
        compose.onNodeWithTag("settings-billing-cancel-plan").performScrollTo().performClick()
        waitForText(text(R.string.settings_billing_cancel_plan_title))
        button(text(R.string.settings_billing_cancel_plan_confirm)).performClick()
        compose.waitUntil(5_000) { fake.changes.size == 1 }
        assertEquals(listOf("cancel=true"), fake.changes)
    }

    private fun uiGateway(id: String, name: String) = GatewayConfig(
        id = id, name = name, endpoint = "ws://127.0.0.1:1/api/ws", authToken = null, operatorName = "Ana",
        isActive = true, mode = "remote", sshHost = null, sshUser = null, sshPort = null, sshKeyPath = null,
        sshKeyId = null, sshRemotePort = null, credentialKind = "session_token", runsOnThisMac = false,
        hasAuthToken = false, tokenUnreadableReason = null, pinnedCaPem = null,
    )

    private fun withUiModel(block: (BillingUiFakeGateway, AppModel) -> Unit) {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            manager.addGateway(uiGateway("g1", "Home"))
            HermesClient(manager).use { core ->
                val gateway = BillingUiFakeGateway(core)
                val model = AppModel(manager, gateway, hostResolver = { emptyArray() })
                try {
                    block(gateway, model)
                } finally {
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    /** Billing's routes, in memory (the seed of `FakeGatewayClient.swift`'s slice 7). Keys are kept apart from the call log. */
    class BillingUiFakeGateway(delegate: HermesClientInterface) : HermesClientInterface by delegate {
        private lateinit var listener: GatewayListener
        val charges: MutableList<String> = Collections.synchronizedList(mutableListOf())
        val chargeKeys: MutableList<String> = Collections.synchronizedList(mutableListOf())
        val stepUps: MutableList<String> = Collections.synchronizedList(mutableListOf())
        val upgrades: MutableList<String> = Collections.synchronizedList(mutableListOf())
        val changes: MutableList<String> = Collections.synchronizedList(mutableListOf())
        @Volatile var chargeGate: CompletableDeferred<Unit>? = null
        @Volatile var stepUpGate: CompletableDeferred<Unit>? = null
        @Volatile var requireStepUp = false
        private val made = mutableMapOf<String, String>()

        @Volatile private var billing = BillingState(
            ok = true, loggedIn = true, freeTierAccount = false, freeTierModel = null,
            orgName = "Hermes Labs", orgSlug = "hermes-labs", role = "admin", isAdmin = true,
            canChangePlan = true, canCharge = true, balanceUsd = "25.00", balanceDisplay = "$25.00",
            cliBillingEnabled = true, chargePresets = listOf("10", "25", "50"), chargePresetsDisplay = listOf("$10", "$25", "$50"),
            minUsd = "5", maxUsd = "2000",
            card = BillingCardInfo("Visa", "4242", "Visa •••• 4242", "Visa •••• 4242", "stripe"),
            paymentMethod = BillingPaymentMethod("card", "Visa", "4242", null, null, null, "stripe"),
            monthlyCap = BillingMonthlyCap("200", "$200.00", "42.00", "$42.00", false),
            autoReload = BillingAutoReload(false, "10", "$10", "50", "$50", BillingAutoReloadCard("default_card", null, null, null)),
            keepGoingOnCredits = false, portalUrl = "https://portal.nousresearch.com/billing", error = null, usage = null, planUsage = null,
        )

        @Volatile private var subscription = SubscriptionState(
            ok = true, loggedIn = true, isAdmin = true, canChangePlan = true, orgName = "Hermes Labs", orgId = "org_1", role = "admin",
            context = "team",
            current = CurrentSubscription(
                "pro", "Pro", "$25.00", "$18.40", "2026-12-01T00:00:00Z", null, null, null, false, null, null,
            ),
            tiers = listOf(
                SubscriptionTierOption("starter", "Starter", 1, "$10/mo", "$10.00", false, true),
                SubscriptionTierOption("pro", "Pro", 2, "$25/mo", "$25.00", true, true),
                SubscriptionTierOption("max", "Max", 3, "$100/mo", "$100.00", false, true),
            ),
            portalUrl = "https://portal.nousresearch.com/billing", error = null, usage = null, planUsage = null,
        )

        override fun setListener(listener: GatewayListener) {
            this.listener = listener
        }

        override suspend fun connect(gatewayId: String) {
            listener.onConnectionState(gatewayId, ConnectionStatus.Connected)
        }

        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> =
            listOf(ProfileSessions(ProfileSummary("default", null, true, null, null), emptyList(), null))

        override suspend fun billingState(gatewayId: String, profile: String?) = billing

        override suspend fun subscriptionState(gatewayId: String, profile: String?) = subscription

        override suspend fun billingCharge(gatewayId: String, amountUsd: String, idempotencyKey: String?, profile: String?): BillingChargeOutcome {
            charges += amountUsd
            chargeKeys += idempotencyKey.orEmpty()
            chargeGate?.await()
            if (requireStepUp) {
                return BillingChargeOutcome(
                    false, null, idempotencyKey, "insufficient_scope", "Authorize billing scope in browser.", null, null, null, null, null,
                )
            }
            val id = synchronized(made) { made.getOrPut("$idempotencyKey|$amountUsd") { "chg_${made.size + 1}" } }
            return BillingChargeOutcome(true, id, idempotencyKey, null, null, null, null, null, null, null)
        }

        override suspend fun billingChargeStatus(gatewayId: String, chargeId: String, profile: String?): BillingChargeStatus {
            val amount = synchronized(made) { made.entries.first { it.value == chargeId }.key.substringAfter('|') }
            val total = (billing.balanceUsd?.toDoubleOrNull() ?: 0.0) + amount.toDouble()
            billing = billing.copy(balanceUsd = "%.2f".format(total), balanceDisplay = "$%.2f".format(total))
            return BillingChargeStatus(true, "settled", amount, "2026-11-13T10:02:00Z", null, null, null, null, null)
        }

        override suspend fun billingStepUp(gatewayId: String, profile: String?): BillingMutationOutcome {
            stepUps += profile ?: "default"
            listener.onGatewayEvent(
                gatewayId, "billing.step_up.verification",
                """{"verification_url":"https://nousresearch.com/device?code=HERM-4242","user_code":"HERM-4242"}""",
            )
            stepUpGate?.await()
            requireStepUp = false
            return BillingMutationOutcome(true, null, "Step-up verification complete.", null, null, null, null, null)
        }

        override suspend fun subscriptionPreview(gatewayId: String, subscriptionTypeId: String, profile: String?) = SubscriptionPreview(
            ok = true, effect = if (subscriptionTypeId == "max") "charge_now" else "scheduled", reason = null,
            currentTierId = "pro", currentTierName = "Pro", targetTierId = subscriptionTypeId,
            targetTierName = subscriptionTypeId.replaceFirstChar { it.uppercase() },
            monthlyCreditsDelta = if (subscriptionTypeId == "max") "+$75.00" else "-$15.00",
            amountDueNowCents = if (subscriptionTypeId == "max") 7500L else null,
            effectiveAt = "2026-12-01T00:00:00Z", error = null, message = null, portalUrl = null, retryAfter = null,
        )

        override suspend fun subscriptionUpgrade(
            gatewayId: String,
            subscriptionTypeId: String,
            idempotencyKey: String?,
            profile: String?,
        ): SubscriptionUpgradeOutcome {
            upgrades += subscriptionTypeId
            val name = subscriptionTypeId.replaceFirstChar { it.uppercase() }
            subscription = subscription.copy(
                current = subscription.current!!.copy(tierId = subscriptionTypeId, tierName = name),
                tiers = subscription.tiers.map { it.copy(isCurrent = it.tierId == subscriptionTypeId) },
            )
            return SubscriptionUpgradeOutcome(true, "upgraded", name, null, null, idempotencyKey, null, null, null, null)
        }

        override suspend fun subscriptionChange(gatewayId: String, subscriptionTypeId: String?, cancel: Boolean, profile: String?): BillingMutationOutcome {
            changes += "cancel=$cancel"
            subscription = subscription.copy(current = subscription.current!!.copy(cancelAtPeriodEnd = cancel))
            return BillingMutationOutcome(true, null, "Scheduled subscription change.", null, null, null, null, null)
        }
    }
}
