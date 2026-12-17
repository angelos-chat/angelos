package tech.route.angelos.android.ui

import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextInput
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.R
import tech.route.angelos.android.core.ConnectionStatus
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.MessagingEnvVarInfo
import tech.route.angelos.android.core.MessagingPlatformEnvUpdate
import tech.route.angelos.android.core.MessagingPlatformInfo
import tech.route.angelos.android.core.MessagingPlatformUpdateResult
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.PairingState
import tech.route.angelos.android.core.PairingUser
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.RelayLinksState
import tech.route.angelos.android.core.RelayPlatformLinks
import tech.route.angelos.android.core.SettingsPageId
import tech.route.angelos.android.core.TelegramOnboardingApplyOutcome
import tech.route.angelos.android.core.TelegramOnboardingStart
import tech.route.angelos.android.core.TelegramOnboardingStatus
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.ConnectionState
import tech.route.angelos.android.model.SettingsHome
import tech.route.angelos.android.model.SettingsPage
import tech.route.angelos.android.platform.QrCodeDecoder
import tech.route.angelos.android.platform.QrDecodeResult
import tech.route.angelos.android.platform.QrLuminanceFrame
import tech.route.angelos.android.platform.SecureWindows
import tech.route.angelos.android.platform.encodeQrCode
import java.util.Collections
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowDialog

/**
 * Settings ▸ Messaging (`AdminMessagingView`): its row on the main page opens it under
 * `FLAG_SECURE` (the core's `holds_secrets`), a platform opens over the list, a saved password is
 * cleared only after a confirmation, pairing asks before revoking, and Telegram's QR setup shows its
 * code in a `FLAG_SECURE` dialog of its own.
 */
@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w1000dp-h700dp")
class SettingsMessagingUiTest {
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

    private fun openRow(page: SettingsPage) {
        compose.onNodeWithTag(settingsRowTag(page)).performScrollTo().performClick()
        compose.waitForIdle()
    }

    private fun waitForTag(tag: String, timeoutMs: Long = 5_000) =
        compose.waitUntil(timeoutMs) { compose.onAllNodesWithTag(tag).fetchSemanticsNodes().isNotEmpty() }

    private fun waitForText(value: String) =
        compose.waitUntil(5_000) { compose.onAllNodesWithText(value).fetchSemanticsNodes().isNotEmpty() }

    private fun openTelegram(model: AppModel) {
        show(model)
        openRow(SettingsPage.Messaging)
        waitForTag(settingsItemTag("telegram"))
        compose.onNodeWithTag(settingsItemTag("telegram")).performClick()
        waitForTag(SETTINGS_DETAIL_TAG)
        assertEquals("telegram", model.settings.shell.value.detail)
    }

    @Test
    fun theMessagingRowOpensItsPageUnderFlagSecure() = withUiModel { _, model ->
        show(model)
        val automation = SettingsHome.groups.single { group -> group.pages.any { it.id == SettingsPageId.MESSAGING } }
        assertEquals(
            listOf(SettingsPageId.SCHEDULED_JOBS, SettingsPageId.MESSAGING, SettingsPageId.WEBHOOKS, SettingsPageId.BOT_RELAY),
            automation.pages.map { it.id },
        )
        assertTrue(SettingsPage.Messaging.holdsSecrets)
        assertFalse(activitySecure())

        openRow(SettingsPage.Messaging)
        assertEquals(SettingsPage.Messaging, model.settings.shell.value.page)
        compose.onNodeWithTag(SETTINGS_SUB_PAGE_TAG).assertIsDisplayed()
        compose.onNodeWithTag("settings-scope-picker").assertIsDisplayed()
        assertTrue("Messaging holds FLAG_SECURE", activitySecure())
        waitForTag(settingsItemTag("telegram"))
        compose.onNodeWithText(text(R.string.settings_messaging_on_state, "connected")).assertIsDisplayed()
        compose.onNodeWithText(text(R.string.settings_messaging_not_set_up)).assertIsDisplayed()
        compose.onNodeWithText("Alice").performScrollTo().assertIsDisplayed()

        openRow(SettingsPage.General)
        assertFalse("leaving Messaging releases FLAG_SECURE", activitySecure())
    }

    @Test
    fun aPlatformSavesOnlyItsEditsAndClearingASavedPasswordAsksFirst() = withUiModel { fake, model ->
        openTelegram(model)
        compose.onNodeWithText(text(R.string.settings_messaging_saved_preview, "1234••••90")).performScrollTo().assertIsDisplayed()

        // A typed password is sent with Save, and leaves the field.
        compose.onNodeWithTag(messagingEnvTag("TELEGRAM_BOT_TOKEN")).performScrollTo()
        val tokenField = compose.onNode(hasAnyAncestor(hasTestTag(messagingEnvTag("TELEGRAM_BOT_TOKEN"))) and hasSetTextAction())
        tokenField.performTextInput("tg_ui_secret_1")
        // The app's secret field: masked, and FLAG_SECURE wherever it is drawn.
        tokenField.assert(SemanticsMatcher.keyIsDefined(SemanticsProperties.Password))
        assertTrue(compose.onAllNodesWithTag(SECRET_FIELD_TAG).fetchSemanticsNodes().isNotEmpty())
        compose.onNodeWithTag("settings-messaging-add-TELEGRAM_ALLOWED_USERS").performScrollTo().performTextInput("333333")
        compose.onNodeWithTag("settings-messaging-add-TELEGRAM_ALLOWED_USERS-button").performClick()
        compose.onNodeWithText("333333").performScrollTo().assertIsDisplayed()
        compose.onNodeWithTag("settings-messaging-save").performScrollTo().performClick()
        compose.waitUntil(5_000) { fake.updates.isNotEmpty() }
        assertEquals("telegram env=TELEGRAM_BOT_TOKEN,TELEGRAM_ALLOWED_USERS clear=", fake.updates.single())
        assertEquals("tg_ui_secret_1", fake.submitted.first { it.key == "TELEGRAM_BOT_TOKEN" }.value)
        assertEquals("111111,222222,333333", fake.submitted.first { it.key == "TELEGRAM_ALLOWED_USERS" }.value.replace(" ", ""))
        compose.waitUntil(5_000) { compose.runOnIdle { model.settings.messaging.state.value.edits.isEmpty() } }

        // Clearing the saved password asks first; Cancel sends nothing.
        compose.onNodeWithTag("settings-messaging-clear-TELEGRAM_BOT_TOKEN").performScrollTo().performClick()
        waitForText(text(R.string.settings_messaging_clear_env_message, "Telegram"))
        compose.onNodeWithText(text(R.string.chat_cancel)).performClick()
        compose.waitForIdle()
        assertEquals(1, fake.updates.size)
        compose.onNodeWithTag("settings-messaging-clear-TELEGRAM_BOT_TOKEN").performScrollTo().performClick()
        waitForText(text(R.string.settings_messaging_clear_env_title, "Bot Token"))
        compose.onNode(hasText(text(R.string.settings_messaging_clear_confirm)) and hasClickAction()).performClick()
        compose.waitUntil(5_000) { fake.updates.size == 2 }
        assertEquals("telegram env= clear=TELEGRAM_BOT_TOKEN", fake.updates.last())
    }

    @Test
    fun pairingApprovesAndAsksBeforeRevoking() = withUiModel { fake, model ->
        show(model)
        openRow(SettingsPage.Messaging)
        waitForTag("settings-pairing-approve-req-1")
        compose.onNodeWithTag("settings-pairing-approve-req-1").performScrollTo().performClick()
        compose.waitUntil(5_000) { fake.approved == listOf("req-1") }
        waitForTag("settings-pairing-revoke-telegram:900123")

        compose.onNodeWithTag("settings-pairing-revoke-discord:777001").performScrollTo().performClick()
        waitForText(text(R.string.settings_messaging_revoke_message, "discord"))
        assertTrue("nothing is revoked before the confirmation", fake.revoked.isEmpty())
        compose.onNode(hasText(text(R.string.settings_messaging_revoke_confirm)) and hasClickAction()).performClick()
        compose.waitUntil(5_000) { fake.revoked == listOf("777001") }
        compose.waitUntil(5_000) { compose.onAllNodesWithText("Charlie").fetchSemanticsNodes().isEmpty() }
    }

    @Test
    fun telegramSetupShowsItsQrInASecureDialogAndConnects() = withUiModel { fake, model ->
        openTelegram(model)
        compose.onNodeWithTag("settings-telegram-setup-open").performScrollTo().performClick()
        waitForTag(TELEGRAM_SETUP_TAG)
        compose.onNodeWithTag("settings-telegram-bot-name").performTextInput("DemoBot")
        compose.onNodeWithTag("settings-telegram-start").performClick()
        waitForTag("settings-telegram-qr")
        assertEquals(listOf("DemoBot"), fake.started)
        // Connect waits for Telegram's confirmation.
        compose.onNodeWithTag("settings-telegram-connect").performScrollTo().assertIsNotEnabled()
        val dialog = ShadowDialog.getLatestDialog()
        assertNotNull(dialog)
        assertTrue("the setup's window holds FLAG_SECURE", SecureWindows.isSecure(dialog.window!!))
        assertTrue(activitySecure())

        // The QR opens full screen, on its own FLAG_SECURE window.
        compose.onNodeWithTag("settings-telegram-qr").performClick()
        waitForTag(TELEGRAM_QR_FULL_TAG)
        assertTrue(SecureWindows.isSecure(ShadowDialog.getLatestDialog().window!!))
        compose.onNodeWithText(text(R.string.action_done)).performClick()
        compose.waitForIdle()

        // Once Telegram confirms, Connect writes the bot with its owner allowed.
        compose.waitUntil(8_000) { compose.runOnIdle { model.settings.messaging.state.value.activeTelegramOnboarding?.canApply == true } }
        waitForText("@hermes_demo_bot")
        compose.onNodeWithTag("settings-telegram-user-id").performScrollTo().performTextInput("abc")
        compose.onNodeWithTag("settings-telegram-user-id-add").performClick()
        waitForText("Telegram user IDs must be numeric (5-20 digits).")
        compose.onNodeWithTag("settings-telegram-connect").performScrollTo().assertIsEnabled().performClick()
        compose.waitUntil(5_000) { fake.applied == listOf("555666777") }
        compose.waitUntil(5_000) { compose.onAllNodesWithTag(TELEGRAM_SETUP_TAG).fetchSemanticsNodes().isEmpty() }
        waitForText("Configured @hermes_demo_bot. Restart the gateway manually to connect it.")
    }

    @Test
    fun cancellingTheTelegramSetupCancelsItOnTheGateway() = withUiModel { fake, model ->
        openTelegram(model)
        compose.onNodeWithTag("settings-telegram-setup-open").performScrollTo().performClick()
        waitForTag(TELEGRAM_SETUP_TAG)
        compose.onNodeWithTag("settings-telegram-start").performClick()
        waitForTag("settings-telegram-qr")
        compose.onNodeWithTag("settings-telegram-cancel").performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag(TELEGRAM_SETUP_TAG).fetchSemanticsNodes().isEmpty() }
        compose.waitUntil(5_000) { fake.cancelled == listOf("tg-ui-1") }
        assertNull(model.settings.messaging.state.value.activeTelegramOnboarding)
    }

    /** The QR code drawn for Telegram's setup reads back as its payload. */
    @Test
    fun theSetupsQrCodeReadsBackAsItsPayload() {
        val payload = "https://t.me/BotFather?start=hermes_onb_1"
        val modules = encodeQrCode(payload)!!
        assertFalse(modules.toString().contains("BotFather"))
        // Four pixels a module, on the white card's margin.
        val scale = 4
        val pad = 4 * scale
        val side = modules.size * scale + 2 * pad
        val luma = ByteArray(side * side) { i ->
            val x = i % side - pad
            val y = i / side - pad
            val inside = x >= 0 && y >= 0 && x < modules.size * scale && y < modules.size * scale
            if (inside && modules.isDark(x / scale, y / scale)) 0 else 0xFF.toByte()
        }
        val decoded = QrCodeDecoder().decodeImageFrame(QrLuminanceFrame(luma, side, side))
        assertEquals(payload, (decoded as QrDecodeResult.Found).text)
        assertNull(encodeQrCode(""))
    }

    private fun uiGateway(id: String, name: String) = GatewayConfig(
        id = id, name = name, endpoint = "ws://127.0.0.1:1/api/ws", authToken = null, operatorName = "Ana",
        isActive = true, mode = "remote", sshHost = null, sshUser = null, sshPort = null, sshKeyPath = null,
        sshKeyId = null, sshRemotePort = null, credentialKind = "session_token", runsOnThisMac = false,
        hasAuthToken = false, tokenUnreadableReason = null, pinnedCaPem = null,
    )

    private fun withUiModel(block: (MessagingUiFakeGateway, AppModel) -> Unit) {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            manager.addGateway(uiGateway("g1", "Home"))
            HermesClient(manager).use { core ->
                val gateway = MessagingUiFakeGateway(core)
                val model = AppModel(manager, gateway, hostResolver = { emptyArray() })
                try {
                    block(gateway, model)
                } finally {
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    /** The Messaging routes, in memory (the seed of `FakeGatewayClient.swift`'s slice 6). */
    class MessagingUiFakeGateway(delegate: HermesClientInterface) : HermesClientInterface by delegate {
        private lateinit var listener: GatewayListener
        val updates: MutableList<String> = Collections.synchronizedList(mutableListOf())
        var submitted: List<MessagingPlatformEnvUpdate> = emptyList()
        val approved: MutableList<String> = Collections.synchronizedList(mutableListOf())
        val revoked: MutableList<String> = Collections.synchronizedList(mutableListOf())
        val started: MutableList<String> = Collections.synchronizedList(mutableListOf())
        val applied: MutableList<String> = Collections.synchronizedList(mutableListOf())
        val cancelled: MutableList<String> = Collections.synchronizedList(mutableListOf())

        private var platforms = listOf(
            MessagingPlatformInfo(
                "telegram", "Telegram", "Telegram Bot API adapter", "https://docs.example.com/messaging/telegram", true, true, true,
                "connected", null, null, "https://gw.example.com/webhooks/telegram", true, true,
                listOf(
                    MessagingEnvVarInfo("TELEGRAM_BOT_TOKEN", "Bot Token", "BotFather token", null, true, false, true, false, true, "", "1234••••90"),
                    MessagingEnvVarInfo("TELEGRAM_ALLOWED_USERS", "Allowed Users", "", null, false, false, false, true, true, "111111,222222", null),
                ),
            ),
            MessagingPlatformInfo(
                "discord", "Discord", "", null, false, false, true, "", null, null, null, true, false,
                listOf(MessagingEnvVarInfo("DISCORD_BOT_TOKEN", "Bot Token", "", null, true, false, true, false, false, "", null)),
            ),
        )
        private var pairing = PairingState(
            pending = listOf(PairingUser("telegram", "900123", "req-1", "alice", "Alice", "2026-11-13T09:50:00Z", null)),
            approved = listOf(PairingUser("discord", "777001", null, "charlie", "Charlie", null, "2026-11-12T18:00:00Z")),
        )

        override fun setListener(listener: GatewayListener) {
            this.listener = listener
        }

        override suspend fun connect(gatewayId: String) {
            listener.onConnectionState(gatewayId, ConnectionStatus.Connected)
        }

        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> =
            listOf(ProfileSessions(ProfileSummary("default", null, true, null, null), emptyList(), null))

        override suspend fun messagingPlatformsList(gatewayId: String, profile: String?) = platforms

        override suspend fun messagingPlatformUpdate(
            gatewayId: String,
            platformId: String,
            profile: String?,
            enabled: Boolean?,
            env: List<MessagingPlatformEnvUpdate>,
            clearEnv: List<String>,
        ): MessagingPlatformUpdateResult {
            updates += "$platformId env=${env.joinToString(",") { it.key }} clear=${clearEnv.joinToString(",")}"
            submitted = env
            platforms = platforms.map { p ->
                if (p.id != platformId) return@map p
                p.copy(
                    enabled = enabled ?: p.enabled,
                    envVars = p.envVars.map { v ->
                        val update = env.firstOrNull { it.key == v.key }
                        when {
                            update != null && v.isPassword -> v.copy(isSet = true, redactedPreview = "••••set")
                            update != null -> v.copy(isSet = true, value = update.value)
                            v.key in clearEnv -> v.copy(isSet = false, value = "", redactedPreview = null)
                            else -> v
                        }
                    },
                )
            }
            return MessagingPlatformUpdateResult(true, platformId, false)
        }

        override suspend fun messagingRelayLinks(gatewayId: String, profile: String?) =
            RelayLinksState("gateway", null, listOf(RelayPlatformLinks("telegram", "https://t.me/hermes_relay_bot", emptyList())))

        override suspend fun pairingList(gatewayId: String, profile: String?) = pairing

        override suspend fun pairingApprove(gatewayId: String, platform: String, requestId: String, profile: String?): PairingUser? {
            approved += requestId
            val user = pairing.pending.first { it.requestId == requestId }
            val now = user.copy(requestId = null, approvedAt = "2026-11-13T10:05:00Z")
            pairing = PairingState(pairing.pending - user, pairing.approved + now)
            return now
        }

        override suspend fun pairingRevoke(gatewayId: String, platform: String, userId: String, profile: String?): Boolean {
            revoked += userId
            pairing = pairing.copy(approved = pairing.approved.filterNot { it.userId == userId })
            return true
        }

        override suspend fun telegramOnboardingStart(gatewayId: String, botName: String?, profile: String?): TelegramOnboardingStart {
            started += botName ?: "auto"
            return TelegramOnboardingStart("tg-ui-1", "https://t.me/BotFather?start=hermes_ui_1", "https://t.me/BotFather?start=hermes_ui_1", "2099-01-01T00:00:00Z")
        }

        override suspend fun telegramOnboardingStatus(gatewayId: String, pairingId: String, profile: String?) =
            TelegramOnboardingStatus("ready", "hermes_demo_bot", "555666777", null)

        override suspend fun telegramOnboardingApply(
            gatewayId: String,
            pairingId: String,
            allowedUserIds: List<String>,
            profile: String?,
        ): TelegramOnboardingApplyOutcome {
            applied += allowedUserIds
            return TelegramOnboardingApplyOutcome(true, "hermes_demo_bot", true, false, false)
        }

        override suspend fun telegramOnboardingCancel(gatewayId: String, pairingId: String, profile: String?): Boolean {
            cancelled += pairingId
            return true
        }
    }
}
