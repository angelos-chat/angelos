package tech.route.angelos.android.ui

import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.Intent
import android.view.WindowManager
import androidx.browser.customtabs.CustomTabsIntent
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextInput
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.R
import tech.route.angelos.android.core.ConnectionStatus
import tech.route.angelos.android.core.CuratorStatus
import tech.route.angelos.android.core.CustomEndpoint
import tech.route.angelos.android.core.EnvVarEntry
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.OAuthPollState
import tech.route.angelos.android.core.OAuthProviderInfo
import tech.route.angelos.android.core.OAuthProviderStatus
import tech.route.angelos.android.core.OAuthStartSession
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.SettingsGroupId
import tech.route.angelos.android.core.VaultItem
import tech.route.angelos.android.core.VaultSource
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.ConnectionState
import tech.route.angelos.android.model.SettingsPage
import tech.route.angelos.android.model.SettingsPaneId
import tech.route.angelos.android.platform.CustomTabBrowser
import tech.route.angelos.android.platform.SecretDialog
import tech.route.angelos.android.platform.SecureWindows
import tech.route.angelos.android.platform.sensitiveClip
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowDialog

/**
 * Secret hygiene in the Settings destination (ANDROID-PLAN A11 Accept, §6.8): `FLAG_SECURE` on
 * every window that shows a secret field or value and on the core's secret pages,
 * copied secrets marked sensitive, drafts cleared when a pane is left and when Settings closes,
 * and sign-in in a Custom Tab.
 */
@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w1000dp-h700dp")
class SettingsSecretSurfacesUiTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    @get:Rule
    val directory = TemporaryFolder()

    private fun text(id: Int) = compose.activity.getString(id)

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
    }

    private fun openSettings() {
        compose.onNode(hasText(text(R.string.destination_settings)) and hasClickAction()).performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag(SETTINGS_MAIN_PAGE_TAG).fetchSemanticsNodes().isNotEmpty() }
    }

    /** Open [pane] as a person does: its sub-page's row on the main page, then its section if another is open. */
    private fun openPane(model: AppModel, pane: SettingsPaneId) {
        compose.onNodeWithTag(settingsRowTag(pane.page)).performScrollTo().performClick()
        compose.waitForIdle()
        if (compose.runOnIdle { model.settings.shell.value.openSection } != pane) {
            compose.onNodeWithTag(settingsSectionTag(pane)).performScrollTo().performClick()
            compose.waitForIdle()
        }
        assertEquals(pane, model.settings.shell.value.openSection)
    }

    private fun waitForText(value: String) =
        compose.waitUntil(5_000) { compose.onAllNodesWithText(value).fetchSemanticsNodes().isNotEmpty() }

    @Test
    fun secretPanesHoldFlagSecureOnlyWhileShown() = withUiModel { _, model ->
        show(model)
        openSettings()
        assertFalse("the Gateways pane is not a secret surface", activitySecure())

        for (pane in listOf(SettingsPaneId.Keys, SettingsPaneId.Providers, SettingsPaneId.Vault)) {
            openPane(model, pane)
            assertTrue("${pane.label} holds FLAG_SECURE", activitySecure())
            openPane(model, SettingsPaneId.General)
            assertFalse("leaving ${pane.label} releases FLAG_SECURE", activitySecure())
        }

        openPane(model, SettingsPaneId.Keys)
        assertTrue(activitySecure())
        compose.onNode(hasText(text(R.string.destination_chats)) and hasClickAction()).performClick()
        compose.waitForIdle()
        assertFalse("closing Settings releases FLAG_SECURE", activitySecure())
    }

    /**
     * The pages the core marks as holding secrets (Providers & keys, the Vault, Memory & curator)
     * hold FLAG_SECURE for as long as they are on screen, whichever of their sections is open. The
     * configuration and SSH host keys, once on pages they shared with a secret pane, no longer do.
     */
    @Test
    fun theCoresSecretPagesAreUnderFlagSecure() = withUiModel { _, model ->
        show(model)
        openSettings()
        for (pane in listOf(SettingsPaneId.ConfigModel, SettingsPaneId.ConfigAdvanced, SettingsPaneId.SshHostKeys)) {
            openPane(model, pane)
            assertFalse("${pane.page} holds no secret", activitySecure())
        }
        for (pane in listOf(SettingsPaneId.Vault, SettingsPaneId.Curator, SettingsPaneId.Providers)) {
            openPane(model, pane)
            assertTrue("${pane.page} is a secret page", activitySecure())
        }
        // Every section of Providers & keys folded: still the page that hosts them.
        openPane(model, SettingsPaneId.Keys)
        compose.onNodeWithTag(settingsSectionTag(SettingsPaneId.Keys)).performClick()
        compose.waitForIdle()
        assertEquals(null, model.settings.shell.value.openSection)
        assertTrue(activitySecure())

        for (page in listOf(
            SettingsPage.Configuration, SettingsPage.General, SettingsPage.Notifications, SettingsPage.TrustedSites,
            SettingsPage.BotRelay, SettingsPage.About,
        )) {
            compose.onNodeWithTag(settingsRowTag(page)).performScrollTo().performClick()
            compose.waitForIdle()
            assertFalse("$page holds no secret", activitySecure())
        }
        compose.onNodeWithTag(settingsRowTag(SettingsPage.Gateways)).performScrollTo().performClick()
        compose.waitForIdle()
        assertFalse(activitySecure())
    }

    /** Every secret input sits under FLAG_SECURE on the window it is drawn in, dialogs included. */
    @Test
    fun everySecretFieldIsUnderFlagSecure() = withUiModel { _, model ->
        show(model)
        openSettings()

        // Keys: the row editor and the custom variable form.
        openPane(model, SettingsPaneId.Keys)
        waitForText("OPENAI_API_KEY")
        compose.onNodeWithText("Update").performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag(SECRET_FIELD_TAG).fetchSemanticsNodes().size == 2 }
        assertTrue(activitySecure())

        // Providers: the endpoint API key (the PKCE code field shares SecretTextField).
        openPane(model, SettingsPaneId.Providers)
        waitForText("Anthropic PKCE")
        assertEquals(1, compose.onAllNodesWithTag(SECRET_FIELD_TAG).fetchSemanticsNodes().size)
        assertTrue(activitySecure())

        // Vault: the unlock dialog and the Add Item dialog are their own windows.
        openPane(model, SettingsPaneId.Vault)
        waitForText("Bitwarden")
        compose.onNodeWithText("Unlock…").performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag(SECRET_FIELD_TAG).fetchSemanticsNodes().isNotEmpty() }
        val unlock = ShadowDialog.getLatestDialog()
        assertNotNull(unlock)
        assertTrue("the unlock dialog's window holds FLAG_SECURE", SecureWindows.isSecure(unlock.window!!))
        compose.onNodeWithText("Cancel").performClick()
        compose.waitForIdle()

        compose.onNodeWithText("Add Item…").performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag(SECRET_FIELD_TAG).fetchSemanticsNodes().size == 2 }
        val add = ShadowDialog.getLatestDialog()
        assertTrue("the Add Item dialog's window holds FLAG_SECURE", SecureWindows.isSecure(add.window!!))
        assertTrue(add.window!!.attributes.flags and WindowManager.LayoutParams.FLAG_SECURE != 0)
    }

    private fun setPlainContent(content: @androidx.compose.runtime.Composable () -> Unit) {
        compose.runOnUiThread {
            val activity = compose.activity
            activity.setContentView(ComposeView(activity).apply { setContent { AngelosTheme { content() } } })
        }
    }

    /** A secret field holds FLAG_SECURE on its activity window by itself, and releases it when it goes. */
    @Test
    fun aSecretFieldSecuresTheActivityWindowAndReleasesIt() {
        var shown by mutableStateOf(true)
        setPlainContent { if (shown) SecretTextField("", {}, "Secret") }
        compose.waitUntil(5_000) { compose.onAllNodesWithTag(SECRET_FIELD_TAG).fetchSemanticsNodes().isNotEmpty() }
        assertTrue(activitySecure())

        compose.runOnUiThread { shown = false }
        compose.waitForIdle()
        assertFalse(activitySecure())
    }

    /**
     * A dialog that shows secrets is FLAG_SECURE on its own window, and holds the activity behind it
     * secure too while it shows (agy android 3), releasing that hold when it goes.
     */
    @Test
    fun secretDialogsSecureTheirWindowAndTheActivityWhileShown() {
        var shown by mutableStateOf(true)
        setPlainContent {
            if (shown) {
                SecretDialog(onDismissRequest = {}) {
                    androidx.compose.material3.Surface { androidx.compose.material3.Text("Secret form") }
                }
            }
        }
        compose.waitUntil(5_000) { compose.onAllNodesWithText("Secret form").fetchSemanticsNodes().isNotEmpty() }
        val dialog = ShadowDialog.getLatestDialog()
        assertTrue("the dialog's window holds FLAG_SECURE", SecureWindows.isSecure(dialog.window!!))
        assertTrue("the activity behind it is secure while it shows", activitySecure())

        compose.runOnUiThread { shown = false }
        compose.waitForIdle()
        assertFalse("the activity hold is released with the dialog", activitySecure())
    }

    @Test
    fun aCopiedSecretIsMarkedSensitive() = withUiModel { _, model ->
        val clip = sensitiveClip("OPENAI_API_KEY", "sk-1")
        assertTrue(clip.description.extras.getBoolean(ClipDescription.EXTRA_IS_SENSITIVE))

        show(model)
        openSettings()
        openPane(model, SettingsPaneId.Keys)
        waitForText("OPENAI_API_KEY")
        compose.onNodeWithText("Reveal").performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag(REVEALED_SECRET_TAG).fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText("Copy").performClick()

        val clipboard = compose.activity.getSystemService(ClipboardManager::class.java)
        val copied = clipboard.primaryClip!!
        assertEquals("sk-ui-secret-1234", copied.getItemAt(0).text.toString())
        assertTrue("the copy is marked sensitive", copied.description.extras.getBoolean(ClipDescription.EXTRA_IS_SENSITIVE))
    }

    /** Drafts clear when the pane leaves the screen and when Settings closes (the UI's two triggers). */
    @Test
    fun leavingThePaneAndClosingSettingsClearDrafts() = withUiModel { _, model ->
        show(model)
        openSettings()
        openPane(model, SettingsPaneId.Keys)
        waitForText("Secret value")
        compose.onNodeWithText("Secret value").performTextInput("sk-typed")
        compose.waitUntil(5_000) { compose.runOnIdle { model.settings.providers.state.value.customEnvValue == "sk-typed" } }
        openPane(model, SettingsPaneId.General)
        assertEquals("leaving the pane clears it", "", model.settings.providers.state.value.customEnvValue)

        openPane(model, SettingsPaneId.Keys)
        waitForText("Secret value")
        compose.onNodeWithText("Secret value").performTextInput("sk-typed-2")
        compose.waitUntil(5_000) { compose.runOnIdle { model.settings.providers.state.value.customEnvValue == "sk-typed-2" } }
        compose.onNode(hasText(text(R.string.destination_chats)) and hasClickAction()).performClick()
        compose.waitForIdle()
        assertEquals("closing Settings clears it", "", model.settings.providers.state.value.customEnvValue)
        assertFalse(model.settings.shell.value.shown)
    }

    /** OAuth sign-in opens in a Custom Tab (the user's browser), never a WebView, and only for http(s). */
    @Test
    fun signInOpensInACustomTab() = withUiModel { fake, model ->
        val browser = CustomTabBrowser(compose.activity)
        assertFalse(browser.open("javascript:alert(1)"))

        show(model)
        openSettings()
        openPane(model, SettingsPaneId.Providers)
        waitForText("Nous Portal")
        compose.onAllNodesWithText("Sign In").onFirst().performClick()
        compose.waitUntil(5_000) { compose.runOnIdle { model.settings.providers.state.value.activeOAuth != null } }

        val started = shadowOf(compose.activity).nextStartedActivity
        assertNotNull("the sign-in page was opened", started)
        assertEquals(Intent.ACTION_VIEW, started.action)
        assertEquals("https://auth.example.com/device/nous", started.dataString)
        assertTrue("it is a Custom Tab", started.hasExtra(CustomTabsIntent.EXTRA_SESSION))
        assertTrue(fake.oauthStarted.contains("nous"))
        waitForText("Verification code: ABCD-1234")
    }

    /**
     * "Hide Nous Research models" is this device's own choice, on General (it moved from the top of
     * Models & Keys): off until chosen, it changes only what the pickers list, so the Nous Portal
     * sign-in, the keys and the secure window stay exactly as they were.
     */
    @Test
    fun hideNousModelsIsADeviceSwitchThatLeavesCredentialsAlone() = withUiModel { _, model ->
        show(model)
        openSettings()
        openPane(model, SettingsPaneId.General)

        val switch = compose.onNodeWithTag(HIDE_NOUS_SWITCH_TAG)
        switch.performScrollTo().assertIsDisplayed().assertIsOff()
        compose.onNodeWithText(text(R.string.settings_hide_nous_models)).assertIsDisplayed()
        assertFalse(model.hideNousModels.value)
        assertFalse("General holds no secret", activitySecure())

        switch.performClick()
        compose.waitForIdle()
        switch.assertIsOn()
        assertTrue("the choice is kept on the device", model.hideNousModels.value)

        // Credential management is as it was: the sign-in is still listed and the page still secure.
        openPane(model, SettingsPaneId.Providers)
        waitForText("Nous Portal")
        compose.onNodeWithText("Anthropic PKCE").assertIsDisplayed()
        assertTrue(activitySecure())
        assertEquals("it belongs to General alone", 0, compose.onAllNodesWithTag(HIDE_NOUS_SWITCH_TAG).fetchSemanticsNodes().size)

        openPane(model, SettingsPaneId.General)
        switch.performScrollTo().assertIsOn().performClick()
        compose.waitForIdle()
        switch.assertIsOff()
        assertFalse(model.hideNousModels.value)
    }

    /**
     * The main page names the focused gateway on the Gateways row, and the gateway profile the
     * scoped groups act on in their headers (`· gateway / profile`).
     */
    @Test
    fun theGatewaysRowAndTheScopedHeadersNameTheFocusedGatewayAndProfile() = withUiModel(
        extra = listOf(uiGateway("g2", "Lab", isActive = false)),
    ) { _, model ->
        show(model)
        openSettings()
        val scope = compose.activity.getString(R.string.settings_group_scope, "Home", "default")
        compose.waitUntil(5_000) {
            compose.onAllNodes(hasTestTag(settingsGroupTag(SettingsGroupId.AGENT)) and hasText(scope, substring = true))
                .fetchSemanticsNodes().isNotEmpty()
        }
        // Automation's pages (Webhooks, …) read the gateway profile beside the device's relay.
        for (group in listOf(SettingsGroupId.AUTOMATION, SettingsGroupId.TOOLS_AND_ACCOUNT)) {
            compose.onNodeWithTag(settingsGroupTag(group)).performScrollTo().assert(hasText(scope, substring = true))
        }
        // Groups whose rows are this device's own name no profile.
        for ((group, title) in listOf(
            SettingsGroupId.CONNECTION to R.string.settings_group_connection,
            SettingsGroupId.THIS_DEVICE to R.string.settings_group_this_device,
        )) {
            compose.onNodeWithTag(settingsGroupTag(group)).performScrollTo().assertTextEquals(text(title))
        }
        compose.onNodeWithTag(settingsRowTag(SettingsPage.Gateways)).performScrollTo()
            .assert(hasText("Home"))
            .assertIsSelected()

        // It opens Gateways, which lists both (beside the main page on this wide window).
        compose.onNodeWithTag(settingsRowTag(SettingsPage.Gateways)).performClick()
        waitForText("Lab")
        assertEquals(SettingsPage.Gateways, model.settings.shell.value.page)
    }

    /**
     * Memory & curator has the Command Center's Refresh, under the scope bar: it reads the
     * curator again (its last run moves on the gateway's own schedule).
     */
    @Test
    fun theCuratorPaneRefreshesItsStatus() = withUiModel { fake, model ->
        show(model)
        openSettings()
        openPane(model, SettingsPaneId.Curator)
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("settings-curator-state").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("settings-curator-state").assertTextEquals("Active")
        assertEquals(1, fake.curatorReads)

        fake.curatorPaused = true
        compose.onNode(hasContentDescription("Refresh") and hasAnyAncestor(hasTestTag(SETTINGS_SUB_PAGE_TAG))).performClick()
        compose.waitUntil(5_000) { fake.curatorReads == 2 }
        compose.waitUntil(5_000) {
            compose.onAllNodes(hasTestTag("settings-curator-state") and hasText("Paused")).fetchSemanticsNodes().isNotEmpty()
        }
    }

    private fun uiGateway(id: String, name: String, isActive: Boolean) = GatewayConfig(
        id = id, name = name, endpoint = "ws://127.0.0.1:1/api/ws", authToken = null, operatorName = "Ana",
        isActive = isActive, mode = "remote", sshHost = null, sshUser = null, sshPort = null, sshKeyPath = null,
        sshKeyId = null, sshRemotePort = null, credentialKind = "session_token", runsOnThisMac = false,
        hasAuthToken = false, tokenUnreadableReason = null, pinnedCaPem = null,
    )

    private fun withUiModel(extra: List<GatewayConfig> = emptyList(), block: (SettingsUiFakeGateway, AppModel) -> Unit) {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            manager.addGateway(uiGateway("g1", "Home", isActive = true))
            extra.forEach(manager::addGateway)
            HermesClient(manager).use { core ->
                val gateway = SettingsUiFakeGateway(core)
                val model = AppModel(manager, gateway, hostResolver = { emptyArray() })
                try {
                    block(gateway, model)
                } finally {
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    /** The settings routes the panes read, in memory. */
    class SettingsUiFakeGateway(delegate: HermesClientInterface) : HermesClientInterface by delegate {
        private lateinit var listener: GatewayListener
        val oauthStarted = mutableListOf<String>()

        override fun setListener(listener: GatewayListener) {
            this.listener = listener
        }

        override suspend fun connect(gatewayId: String) {
            listener.onConnectionState(gatewayId, ConnectionStatus.Connected)
        }

        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> =
            listOf(ProfileSessions(ProfileSummary("default", null, true, null, null), emptyList(), null))

        override suspend fun envList(gatewayId: String, profile: String?): List<EnvVarEntry> = listOf(
            EnvVarEntry(
                key = "OPENAI_API_KEY", isSet = true, redactedValue = "sk-u...1234", description = "OpenAI API key",
                url = null, category = "llm_provider", isPassword = true, tools = emptyList(), advanced = false,
                channelManaged = false, provider = "openai", providerLabel = "OpenAI", providerProfiles = emptyList(),
                providerPrimary = true, custom = false,
            ),
        )

        override suspend fun envReveal(gatewayId: String, key: String, profile: String?): String = "sk-ui-secret-1234"

        @Volatile var curatorReads = 0

        @Volatile var curatorPaused = false

        override suspend fun curatorStatus(gatewayId: String, profile: String?): CuratorStatus {
            curatorReads++
            return CuratorStatus(true, curatorPaused, 6.0, null, 2.0, 30.0, 90.0)
        }

        override suspend fun oauthProviders(gatewayId: String, profile: String?): List<OAuthProviderInfo> = listOf(
            OAuthProviderInfo(
                id = "nous", name = "Nous Portal", flow = "device_code", cliCommand = "hermes auth nous", disconnectable = true,
                status = OAuthProviderStatus(loggedIn = false, hasRefreshToken = false, freeTier = false),
            ),
            OAuthProviderInfo(
                id = "claude-pkce", name = "Anthropic PKCE", flow = "pkce", cliCommand = "hermes auth claude", disconnectable = true,
                status = OAuthProviderStatus(loggedIn = false, hasRefreshToken = false, freeTier = false),
            ),
        )

        override suspend fun oauthStart(gatewayId: String, providerId: String, profile: String?): OAuthStartSession {
            oauthStarted += providerId
            return OAuthStartSession("sess-$providerId", "device_code", "ABCD-1234", "https://auth.example.com/device/$providerId", null, 300uL, 60uL)
        }

        override suspend fun oauthPoll(gatewayId: String, providerId: String, sessionId: String, profile: String?) =
            OAuthPollState("pending", null)

        override suspend fun oauthCancel(gatewayId: String, sessionId: String, profile: String?) = Unit

        override suspend fun nousHandoff(gatewayId: String, profile: String?): String = "{}"

        override suspend fun customEndpointsList(gatewayId: String, profile: String?): List<CustomEndpoint> = emptyList()

        override suspend fun vaultList(gatewayId: String, profile: String?): List<VaultItem> = listOf(
            VaultItem("v_1", "login", "GitHub", "https://github.com", "2026-11-01T12:00:00Z", "octocat", "username", true, emptyList(), "local"),
        )

        override suspend fun vaultSources(gatewayId: String, profile: String?): List<VaultSource> = listOf(
            VaultSource("bitwarden", "Bitwarden", enabled = true, needsUnlock = true, unlocked = false, installed = true),
        )
    }
}
