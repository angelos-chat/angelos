package tech.route.angelos.android.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.test.isSelected
import org.junit.Assert.assertFalse
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.isToggleable
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotSelected
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasStateDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performTextReplacement
import tech.route.angelos.android.HermesApplication
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.R
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.SettingsPageId
import tech.route.angelos.android.core.SshAnswers
import tech.route.angelos.android.core.SshConnectOutcome
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.AppDestination
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.ConnectionState
import tech.route.angelos.android.model.InMemoryPreferences
import tech.route.angelos.android.model.SettingsHome
import tech.route.angelos.android.model.SettingsPage
import tech.route.angelos.android.model.SettingsPaneId
import tech.route.angelos.android.model.ThemeMode
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * The shell at each width class: two destinations (Chats and Settings), Capabilities and Command
 * Center under Settings ▸ Tools with Back to Settings, and Settings' main page and sub-pages.
 */
@RunWith(RobolectricTestRunner::class)
class AngelosAppTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    @get:Rule
    val directory = TemporaryFolder()

    private fun text(id: Int) = compose.activity.getString(id)

    /** `DestinationScaffold`'s title. */
    private val titleTag = "destination-title"

    /** A navigation bar or rail item. */
    private val isTab = SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.Tab)

    private fun tab(id: Int) = compose.onNode(hasText(text(id)) and isTab)

    private fun back() {
        compose.runOnUiThread { compose.activity.onBackPressedDispatcher.onBackPressed() }
        compose.waitForIdle()
    }

    private fun waitForShell() {
        compose.waitUntil(timeoutMillis = 10_000) {
            compose.onAllNodesWithText(text(R.string.destination_chats)).fetchSemanticsNodes().isNotEmpty()
        }
    }

    private fun everyDestinationIsReachable() {
        waitForShell()
        tab(R.string.destination_chats).assertIsSelected()
        compose.onNode(hasText(text(R.string.empty_chats))).assertIsDisplayed()
        // Capabilities and Command Center are no longer in the bar or the rail.
        for (moved in listOf(R.string.destination_capabilities, R.string.destination_command_center)) {
            compose.onAllNodes(hasText(text(moved)) and hasClickAction()).assertCountEquals(0)
        }

        compose.onAllNodesWithTag("chat-tab-bots").assertCountEquals(0)
        compose.onNodeWithTag("chat-tab-projects").performClick().assertIsSelected()

        val settings = tab(R.string.destination_settings)
        settings.performClick().assertIsSelected()
        compose.onAllNodes(isTab).assertCountEquals(4)
        // The main page: the core's groups, each with the rows Android has built.
        for (group in SettingsHome.groups) {
            if (group.hasHeader) compose.onNodeWithTag(settingsGroupTag(group.id)).performScrollTo().assertIsDisplayed()
            for (info in group.pages) compose.onNodeWithTag(settingsRowTag(info.id)).performScrollTo().assertIsDisplayed()
        }

        // Settings ▸ Capabilities, and its back arrow to Settings.
        compose.onNodeWithTag(settingsRowTag(SettingsPageId.CAPABILITIES)).performScrollTo().performClick()
        compose.onNodeWithTag(titleTag).assertTextEquals(text(R.string.destination_capabilities))
        compose.onNode(hasText(text(R.string.empty_capabilities))).assertIsDisplayed()
        settings.assertIsSelected()
        compose.onNodeWithContentDescription(text(R.string.navigation_back_to_settings)).performClick()

        // Settings ▸ Status & usage opens the Command Center, and system Back returns to Settings.
        compose.onNodeWithTag(settingsRowTag(SettingsPageId.STATUS_AND_USAGE)).performScrollTo().assertIsDisplayed().performClick()
        compose.onNodeWithTag(titleTag).assertTextEquals(text(R.string.destination_command_center))
        compose.onNode(hasText(text(R.string.empty_command_center))).assertIsDisplayed()
        settings.assertIsSelected()
        back()
        compose.onNodeWithTag(settingsRowTag(SettingsPageId.CAPABILITIES)).performScrollTo().assertIsDisplayed()
        settings.assertIsSelected()

        // Tapping a chat-list tab from Settings returns to Home on that tab.
        compose.onNodeWithTag("chat-tab-projects").performClick().assertIsSelected()
        compose.onNode(hasText(text(R.string.chat_empty_projects))).assertIsDisplayed()
    }

    @Test
    @Config(qualifiers = "w411dp-h891dp")
    fun onACompactWindowEveryDestinationIsReachable() = everyDestinationIsReachable()

    @Test
    @Config(qualifiers = "w700dp-h1000dp")
    fun onAMediumWindowEveryDestinationIsReachable() = everyDestinationIsReachable()

    @Test
    @Config(qualifiers = "w1000dp-h700dp")
    fun onAnExpandedWindowEveryDestinationIsReachable() = everyDestinationIsReachable()

    @Test
    @Config(qualifiers = "w1400dp-h900dp")
    fun onALargeWindowEveryDestinationIsReachable() = everyDestinationIsReachable()

    @Test
    @Config(qualifiers = "w411dp-h891dp")
    fun backReturnsToChatsFromAnotherDestination() {
        waitForShell()
        compose.onNodeWithTag("chat-tab-projects").performClick()
        compose.onNode(hasText(text(R.string.chat_empty_projects))).assertIsDisplayed()
        tab(R.string.destination_settings).performClick()
        compose.waitUntil(5_000) {
            compose.onAllNodes(hasText(text(R.string.destination_settings)) and isTab and isSelected()).fetchSemanticsNodes().isNotEmpty()
        }
        compose.mainClock.advanceTimeBy(1_000)

        back()

        compose.onNodeWithTag("chat-tab-chats").assertIsNotSelected()
        compose.onNodeWithTag("chat-tab-projects").assertIsSelected()
        compose.onNode(hasText(text(R.string.chat_empty_projects))).assertIsDisplayed()
    }

    @Test
    @Config(qualifiers = "w411dp-h891dp")
    fun switchingToChatListTabFromSettingsClearsSearchAndStaleChat() {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            manager.addGateway(
                tech.route.angelos.android.core.GatewayConfig(
                    id = "g1", name = "Home", endpoint = "ws://127.0.0.1:1/api/ws", authToken = null,
                    operatorName = "Ana", isActive = true, mode = "remote", sshHost = null, sshUser = null,
                    sshPort = null, sshKeyPath = null, sshRemotePort = null, credentialKind = "session_token",
                    runsOnThisMac = false,
                ),
            )
            HermesClient(manager).use { core ->
                val client = object : HermesClientInterface by core {
                    override suspend fun connect(gatewayId: String) = Unit
                    override suspend fun createSession(
                        gatewayId: String,
                        profile: String?,
                        options: tech.route.angelos.android.core.CreateSessionOptions,
                    ) = tech.route.angelos.android.core.SessionSnapshot(
                        "s1", "s1", "default", false, 1, 1, 0u, emptyList(), emptyList(),
                        tech.route.angelos.android.core.SessionInfoUpdate(null, null, null, null, null, null, null, null, null, null, null, null),
                    )
                }
                val model = AppModel(manager, client, preferences = InMemoryPreferences(), hostResolver = { emptyArray() })
                try {
                    compose.runOnUiThread {
                        val activity = compose.activity
                        activity.setContentView(ComposeView(activity).apply { setContent { AngelosTheme { AngelosApp(model) } } })
                    }
                    compose.waitUntil(5_000) { compose.onAllNodesWithTag("chat-tab-chats").fetchSemanticsNodes().isNotEmpty() }
                    compose.runOnUiThread { model.chat.search("needle") }
                    compose.waitUntil(5_000) { model.chat.searchQuery.value == "needle" }

                    // Open a chat, then jump straight to Settings via hardware shortcut so selected stays non-null.
                    compose.runOnUiThread { model.chat.newSession("g1") }
                    compose.waitUntil(5_000) { model.chat.selected.value != null }
                    compose.runOnUiThread { model.palette.perform(tech.route.angelos.android.model.HardwareShortcut.Settings) }
                    compose.waitUntil(5_000) {
                        compose.onAllNodes(hasText(text(R.string.destination_settings)) and isTab and isSelected())
                            .fetchSemanticsNodes().isNotEmpty()
                    }

                    // Tapping Projects from Settings must return to Home on Projects with search cleared and no stale chat.
                    compose.onNodeWithTag("chat-tab-projects").performClick()
                    compose.waitUntil(5_000) { model.chat.selected.value == null && model.chat.searchQuery.value.isEmpty() }
                    compose.onNodeWithTag("chat-tab-projects").assertIsSelected()
                    compose.onAllNodesWithTag("chat-composer").assertCountEquals(0)
                    compose.onAllNodesWithTag("chat-search-field").assertCountEquals(0)
                } finally {
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    /** On a phone a sub-page takes the main page's place, titled and with a back arrow; Back steps up. */
    @Test
    @Config(qualifiers = "w411dp-h891dp")
    fun onAPhoneEachRowOpensItsSubPageAndBackReturnsToTheMainPage() {
        waitForShell()
        tab(R.string.destination_settings).performClick()
        compose.onNodeWithTag(settingsRowTag(SettingsPage.Gateways)).assert(hasText(text(R.string.settings_gateway_none)))
        for (page in SettingsPage.entries) {
            compose.onNodeWithTag(settingsRowTag(page)).performScrollTo().performClick()
            compose.onNodeWithTag(titleTag).assertTextEquals(text(page.id.title))
            compose.onNodeWithTag(SETTINGS_SUB_PAGE_TAG).assertIsDisplayed()
            compose.onAllNodesWithTag(SETTINGS_MAIN_PAGE_TAG).assertCountEquals(0)
            back()
            compose.onNodeWithTag(SETTINGS_MAIN_PAGE_TAG).assertIsDisplayed()
        }

        // The Gateways row opens Gateways; its arrow returns to the main page.
        compose.onNodeWithTag(settingsRowTag(SettingsPage.Gateways)).performScrollTo().performClick()
        compose.onNodeWithTag(titleTag).assertTextEquals(text(R.string.settings_page_gateways))
        compose.onNodeWithText("No gateways configured").assertIsDisplayed()
        compose.onNodeWithContentDescription(text(R.string.navigation_back_to_settings)).performClick()
        compose.onNodeWithTag(SETTINGS_MAIN_PAGE_TAG).assertIsDisplayed()

        // Back from the main page leaves Settings.
        back()
        tab(R.string.destination_chats).assertIsSelected()
    }

    /** "Open Settings at X" for every pane, old or moved: its sub-page, with that section open. */
    @Test
    @Config(qualifiers = "w411dp-h891dp")
    fun everyOldPaneOpensOnItsSubPage() {
        waitForShell()
        val model = runBlocking { (compose.activity.application as HermesApplication).appModel.await() }
        tab(R.string.destination_settings).performClick()
        val expanded = text(R.string.chat_section_expanded)
        for (pane in SettingsPaneId.entries) {
            compose.runOnUiThread { model.settings.openPane(pane) }
            compose.waitForIdle()
            compose.onNodeWithTag(titleTag).assertTextEquals(text(pane.page.id.title))
            when {
                pane.page == SettingsPage.Gateways -> compose.onNodeWithText("No gateways configured").assertIsDisplayed()
                pane.page == SettingsPage.General -> compose.onNodeWithText("Default operator name").assertIsDisplayed()
                pane.page.folds ->
                    compose.onNodeWithTag(settingsSectionTag(pane)).performScrollTo().assertIsDisplayed().assert(hasStateDescription(expanded))
                // A page of one pane shows it whole, with no section header.
                else -> {
                    compose.onNodeWithTag(SETTINGS_SUB_PAGE_TAG).assertIsDisplayed()
                    compose.onAllNodesWithTag(settingsSectionTag(pane)).assertCountEquals(0)
                }
            }
        }
    }

    /** On a wide window the main page stays on the left with the sub-page beside it. */
    @Test
    @Config(qualifiers = "w1000dp-h700dp")
    fun onAWideWindowTheListAndTheSubPageSitSideBySide() {
        waitForShell()
        tab(R.string.destination_settings).performClick()
        for (page in listOf(SettingsPage.Configuration, SettingsPage.Vault, SettingsPage.General)) {
            compose.onNodeWithTag(settingsRowTag(page)).performScrollTo().performClick().assertIsSelected()
            val list = compose.onNodeWithTag(SETTINGS_MAIN_PAGE_TAG).assertIsDisplayed().fetchSemanticsNode().boundsInRoot
            val detail = compose.onNodeWithTag(SETTINGS_SUB_PAGE_TAG).assertIsDisplayed().fetchSemanticsNode().boundsInRoot
            assertTrue("the list sits before the sub-page", list.right <= detail.left + 1f)
            assertEquals("they share the top", list.top, detail.top, 1f)
            // The window's title stays Settings; the selected row names the sub-page.
            compose.onNodeWithTag(titleTag).assertTextEquals(text(R.string.destination_settings))
        }
        compose.onNodeWithTag(settingsRowTag(SettingsPage.Configuration)).performScrollTo().performClick()
        for (pane in SettingsPaneId.configPanes) {
            compose.onNodeWithTag(settingsSectionTag(pane)).performScrollTo().assertIsDisplayed()
        }
    }

    /** A stack saved when Capabilities and Command Center were tabs restores under Settings. */
    @Test
    fun anOldSavedBackStackRestoresUnderSettingsWithoutACrash() {
        assertEquals(
            listOf(AppDestination.Chats, AppDestination.Settings, AppDestination.CommandCenter),
            backStackSaver.restore(listOf("Chats", "CommandCenter")),
        )
        assertEquals(
            listOf(AppDestination.Chats, AppDestination.Settings, AppDestination.Capabilities),
            backStackSaver.restore(listOf("Chats", "Capabilities")),
        )
        assertEquals(listOf(AppDestination.Chats), backStackSaver.restore(listOf("Chats", "Retired")))
    }

    /**
     * Adding a gateway really saves one, so this runs over its own model and registry: the app's
     * shared one reaches the core's secret store, whose handle an earlier test in this JVM may
     * have released.
     */
    @Test
    @Config(qualifiers = "w1000dp-h700dp")
    fun settingsCanAddGatewayAndConfigureGeneral() = MultiGatewayManager(directory.root.absolutePath).use { manager ->
        HermesClient(manager).use { core ->
            val client = object : HermesClientInterface by core {
                override suspend fun connect(gatewayId: String) = Unit
            }
            val model = AppModel(manager, client, preferences = InMemoryPreferences(), hostResolver = { emptyArray() })
            try {
                compose.runOnUiThread {
                    val activity = compose.activity
                    activity.setContentView(ComposeView(activity).apply { setContent { AngelosTheme { AngelosApp(model) } } })
                }
                addAGatewayAndConfigureGeneral(model)
            } finally {
                compose.runOnUiThread { model.close() }
            }
        }
    }

    @Test
    fun firstRunAndCommandPaletteOpenTheSameP2pEditor() {
        waitForShell()
        val addGateway = text(R.string.gateway_add)
        val p2p = compose.onNodeWithText(text(R.string.gateway_tab_p2p))
        compose.onNodeWithText(addGateway).performClick()
        compose.onNodeWithTag(GATEWAY_EDITOR_TAG).assertIsDisplayed()
        p2p.assertIsSelected()
        compose.onNodeWithContentDescription(text(R.string.gateway_close)).performClick()

        val model = runBlocking { (compose.activity.application as HermesApplication).appModel.await() }
        compose.runOnUiThread { model.chat.presentCommandPalette() }
        compose.onNodeWithTag("command-palette-search").performTextInput("gateway p2p")
        compose.onNode(hasText(addGateway) and hasAnyAncestor(hasTestTag("command-palette"))).performClick()
        compose.onNodeWithTag("command-palette").assertDoesNotExist()
        compose.onNodeWithTag(GATEWAY_EDITOR_TAG).assertIsDisplayed()
        p2p.assertIsSelected()
    }

    /**
     * agy android 2: SSH host-key and passphrase prompts are mounted at the shell, so an interactive
     * SSH connect started away from Settings ▸ Gateways (first-run Chats, the palette) shows them.
     */
    @Test
    @Config(qualifiers = "w411dp-h891dp")
    fun sshHostKeyPromptAppearsOnChatsOutsideSettings() =
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            manager.addGateway(
                GatewayConfig(
                    id = "g-ssh", name = "Box", endpoint = "", authToken = null, operatorName = "Ana",
                    isActive = true, mode = "ssh", sshHost = "box.example.com", sshUser = "alice",
                    sshPort = null, sshKeyPath = null, sshRemotePort = null, credentialKind = "session_token",
                ),
            )
            HermesClient(manager).use { core ->
                val client = object : HermesClientInterface by core {
                    override suspend fun connect(gatewayId: String) = Unit
                    override suspend fun connectSsh(gatewayId: String, answers: SshAnswers): SshConnectOutcome = when {
                        answers.acceptedFingerprint == null && answers.passphrase == null ->
                            SshConnectOutcome.HostKeyUnknown("ssh-ed25519", "SHA256:test-fingerprint")
                        answers.passphrase == null -> SshConnectOutcome.PassphraseRequired("key-1")
                        else -> SshConnectOutcome.Connected
                    }
                    override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> =
                        listOf(ProfileSessions(ProfileSummary("default", null, true, null, null), emptyList(), null))
                }
                val model = AppModel(manager, client, preferences = InMemoryPreferences(), hostResolver = { emptyArray() })
                try {
                    compose.runOnUiThread {
                        val activity = compose.activity
                        activity.setContentView(ComposeView(activity).apply {
                            setContent {
                                CompositionLocalProvider(LocalSkeletonMotion provides false) {
                                    AngelosTheme { AngelosApp(model) }
                                }
                            }
                        })
                    }
                    // A connecting gateway shows indeterminate progress, which never lets an
                    // auto-advancing clock go idle: drive frames by hand.
                    compose.mainClock.autoAdvance = false
                    awaitWithPausedClock {
                        compose.onAllNodesWithText(text(R.string.destination_chats)).fetchSemanticsNodes().isNotEmpty()
                    }
                    tab(R.string.destination_chats).assertIsSelected()
                    compose.runOnUiThread { model.connect("g-ssh", interactive = true) }

                    awaitWithPausedClock {
                        compose.onAllNodesWithText("Verify “Box”'s host key").fetchSemanticsNodes().isNotEmpty()
                    }
                    compose.onNodeWithText("SHA256:test-fingerprint", substring = true).assertExists()
                    // Cancel leaves the gateway disconnected and closes the prompt. (The passphrase
                    // prompt is not driven here: under Robolectric any M3 AlertDialog that holds a
                    // text field never goes idle, with or without FLAG_SECURE.)
                    compose.onNodeWithText("Cancel").performClick()
                    awaitWithPausedClock {
                        compose.onAllNodesWithText("Verify “Box”'s host key").fetchSemanticsNodes().isEmpty()
                    }
                    assertTrue(model.sshPrompts.value.isEmpty())
                    assertEquals(ConnectionState.Disconnected, model.connections.value["g-ssh"])
                } finally {
                    compose.runOnUiThread { model.close() }
                }
            }
        }

    @Test
    @Config(qualifiers = "ar-rSA-ldrtl-w411dp-h891dp")
    fun sshHostKeyPromptDialogsUseArabicStrings() {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            manager.addGateway(
                GatewayConfig(
                    id = "g-ssh", name = "Box", endpoint = "", authToken = null, operatorName = "Ana",
                    isActive = true, mode = "ssh", sshHost = "box.example.com", sshUser = "alice",
                    sshPort = null, sshKeyPath = null, sshRemotePort = null, credentialKind = "session_token",
                ),
            )
            var changed = false
            HermesClient(manager).use { core ->
                val client = object : HermesClientInterface by core {
                    override suspend fun connect(gatewayId: String) = Unit
                    override suspend fun connectSsh(gatewayId: String, answers: SshAnswers): SshConnectOutcome =
                        if (changed) SshConnectOutcome.HostKeyChanged("ssh-ed25519", "SHA256:new-fp")
                        else SshConnectOutcome.HostKeyUnknown("ssh-ed25519", "SHA256:init-fp")
                    override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> =
                        listOf(ProfileSessions(ProfileSummary("default", null, true, null, null), emptyList(), null))
                }
                val model = AppModel(manager, client, preferences = InMemoryPreferences(), hostResolver = { emptyArray() })
                try {
                    compose.runOnUiThread {
                        val activity = compose.activity
                        activity.setContentView(ComposeView(activity).apply {
                            setContent {
                                CompositionLocalProvider(LocalSkeletonMotion provides false) {
                                    AngelosTheme { AngelosApp(model) }
                                }
                            }
                        })
                    }
                    compose.mainClock.autoAdvance = false
                    awaitWithPausedClock {
                        compose.onAllNodesWithText(text(R.string.destination_chats)).fetchSemanticsNodes().isNotEmpty()
                    }
                    compose.runOnUiThread { model.connect("g-ssh", interactive = true) }
                    awaitWithPausedClock {
                        compose.onAllNodesWithText("تحقّق من مفتاح مضيف «Box»").fetchSemanticsNodes().isNotEmpty()
                    }
                    compose.onNodeWithText("قبول واتصال").assertExists()
                    compose.focusWindowOf(compose.onNodeWithText("إلغاء"))
                    compose.onNodeWithText("إلغاء").performClick()
                    awaitWithPausedClock {
                        compose.onAllNodesWithText("تحقّق من مفتاح مضيف «Box»").fetchSemanticsNodes().isEmpty()
                    }

                    changed = true
                    compose.runOnUiThread { model.connect("g-ssh", interactive = true) }
                    awaitWithPausedClock {
                        compose.onAllNodesWithText("تغيّر مفتاح مضيف «Box»").fetchSemanticsNodes().isNotEmpty()
                    }
                    compose.onNodeWithText("نسيان وإعادة الاتصال").assertExists()
                    compose.focusWindowOf(compose.onNodeWithText("إلغاء"))
                    compose.onNodeWithText("إلغاء").performClick()
                    awaitWithPausedClock {
                        compose.onAllNodesWithText("تغيّر مفتاح مضيف «Box»").fetchSemanticsNodes().isEmpty()
                    }
                } finally {
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    private fun awaitWithPausedClock(condition: () -> Boolean) {
        repeat(400) {
            if (condition()) return
            compose.mainClock.advanceTimeBy(50)
        }
        assertTrue("condition not met with a paused clock", condition())
    }

    private fun addAGatewayAndConfigureGeneral(model: AppModel) {
        waitForShell()
        tab(R.string.destination_settings).performClick()
        compose.onNodeWithTag(settingsRowTag(SettingsPage.Gateways)).assert(hasText(text(R.string.settings_gateway_none)))
        compose.onNodeWithText("No gateways configured").assertIsDisplayed()

        compose.onNodeWithText(text(R.string.gateway_add)).performClick()
        compose.onNodeWithText(text(R.string.gateway_tab_p2p)).assertIsSelected()
        compose.onNodeWithText(text(R.string.gateway_tab_direct)).performClick().assertIsSelected()
        compose.onNodeWithText(text(R.string.gateway_credential_session_token)).performScrollTo().performClick()
        compose.onNodeWithText(text(R.string.gateway_name)).performTextInput("Home")
        val address = compose.onNodeWithText(text(R.string.gateway_address))
        val advanced = compose.onNode(
            hasText(text(R.string.settings_page_advanced)) and hasAnyAncestor(hasTestTag(GATEWAY_EDITOR_TAG)),
        )
        val apiPath = compose.onNodeWithText(text(R.string.gateway_api_path))
        val secure = compose.onNode(isToggleable() and hasText(text(R.string.gateway_secure_connection)))
        apiPath.assertDoesNotExist()
        address.performTextInput("ftp://host")
        compose.onNodeWithText(text(R.string.gateway_address_error)).assertIsDisplayed()

        address.performTextReplacement("localhost")
        advanced.performClick()
        secure.performScrollTo().assertIsOff()
        compose.onNodeWithText(compose.activity.getString(R.string.gateway_connects_to, "ws://localhost/api/ws"))
            .performScrollTo().assertIsDisplayed()

        address.performScrollTo().performTextReplacement("203.0.113.7")
        secure.performScrollTo().assertIsOn()
        compose.onNodeWithText(compose.activity.getString(R.string.gateway_connects_to, "wss://203.0.113.7/api/ws"))
            .performScrollTo().assertIsDisplayed()

        // A full URL sets the scheme and API path. Once touched in this session, the switch overrides the scheme.
        address.performScrollTo().performTextReplacement("https://203.0.113.7/custom/ws?token=abc")
        secure.performScrollTo().assertIsOn().performClick().assertIsOff()
        compose.onNodeWithTag(GATEWAY_INSECURE_WARNING_TAG).performScrollTo().assertIsDisplayed()
        address.performScrollTo().performTextReplacement("wss://203.0.113.7/custom/ws?token=abc")
        secure.performScrollTo().assertIsOff()
        compose.onNodeWithText(compose.activity.getString(R.string.gateway_connects_to, "ws://203.0.113.7/custom/ws?token=abc"))
            .performScrollTo().assertIsDisplayed()
        advanced.performScrollTo().performClick()
        compose.onNodeWithText("Operator name").performScrollTo().performTextInput("Ana")
        compose.onNodeWithText(text(R.string.gateway_add_action)).performClick()

        // The gateway is saved: the Gateways row names it, and the Gateways page beside it lists it.
        compose.waitUntil(timeoutMillis = 10_000) {
            compose.onAllNodes(hasTestTag(settingsRowTag(SettingsPage.Gateways)) and hasText("Home")).fetchSemanticsNodes().isNotEmpty()
        }
        compose.waitUntil(timeoutMillis = 5_000) { compose.onAllNodesWithText("Home").fetchSemanticsNodes().size == 2 }
        assertEquals("ws://203.0.113.7/custom/ws?token=abc", model.gateways.value.single().endpoint)

        compose.onNodeWithContentDescription("Edit").performClick()
        compose.onNodeWithText(text(R.string.gateway_tab_direct)).assertIsSelected()
        compose.onNodeWithText(text(R.string.gateway_tab_p2p)).assertIsNotEnabled()
        apiPath.performScrollTo().assertIsDisplayed()
        secure.performScrollTo().assertIsOff()
        compose.onNodeWithText(text(R.string.gateway_tab_ssh)).performClick().assertIsSelected()
        compose.onNodeWithText("API path on the gateway").performScrollTo().assertIsDisplayed()
        compose.onNodeWithContentDescription(text(R.string.gateway_close)).performClick()

        compose.onNodeWithTag(settingsRowTag(SettingsPage.General)).performScrollTo().performClick()
        // General holds this device's own choices; Hide Nous moved here from Models & Keys.
        for (label in listOf("Default operator name", "Use Wallpaper Colours")) {
            compose.onNodeWithText(label).performScrollTo().assertIsDisplayed()
        }
        compose.onNodeWithTag(HIDE_NOUS_SWITCH_TAG).performScrollTo().assertIsDisplayed()
        compose.onNodeWithTag("settings-theme-Dark").performScrollTo().performClick().assertIsSelected()
        compose.waitUntil(timeoutMillis = 5_000) { model.themeMode.value == ThemeMode.Dark }
        compose.onNodeWithTag(settingsRowTag(SettingsPage.General)).assert(hasText(text(R.string.settings_theme_dark)))
        model.setThemeMode(ThemeMode.System)
        // Notifications is a page of its own; Stay connected sits there.
        compose.onNodeWithTag(settingsRowTag(SettingsPage.Notifications)).performScrollTo().performClick()
        for (label in listOf(
            "Notifications for pending requests", "New replies", "Stay connected for notifications", "Play sound",
            "Show app icon badge count",
        )) {
            compose.onNodeWithText(label).performScrollTo().assertIsDisplayed()
        }
        // Stay connected is off until switched on, and switching it on keeps it.
        assertFalse(model.notificationPreferences.value.stayConnected)
        compose.onNodeWithTag("settings-stay-connected").performScrollTo()
        compose.onNode(isToggleable() and hasAnyAncestor(hasTestTag("settings-stay-connected"))).performClick()
        compose.waitUntil(timeoutMillis = 5_000) { model.notificationPreferences.value.stayConnected }
        model.setStayConnected(false)
    }
}
