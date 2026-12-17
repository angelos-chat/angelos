package tech.route.angelos.android.ui

import androidx.activity.ComponentDialog
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertHeightIsAtLeast
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.assertTouchHeightIsEqualTo
import androidx.compose.ui.test.assertTouchWidthIsEqualTo
import androidx.compose.ui.test.assertWidthIsAtLeast
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasStateDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.unit.dp
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.R
import tech.route.angelos.android.core.BackendPlugin
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HubSkill
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.PluginInspection
import tech.route.angelos.android.core.PluginInstallOutcome
import tech.route.angelos.android.core.PluginInstallRequest
import tech.route.angelos.android.core.PluginInstallStatus
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.SettingsPageId
import tech.route.angelos.android.core.SkillContent
import tech.route.angelos.android.core.SkillRow
import tech.route.angelos.android.core.ToolsetRow
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.CapabilityTab
import tech.route.angelos.android.model.PaletteItem
import java.util.concurrent.CopyOnWriteArrayList
import kotlinx.coroutines.CompletableDeferred
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import org.robolectric.shadows.ShadowDialog

/**
 * A10 Pass 1, instrumented (Robolectric): the Capabilities destination in the real app shell, and
 * its accept criterion that the plugin install cannot be left mid-install (§6.7 "back blocked
 * while it installs"), against a fake gateway whose install waits until the test lets it answer.
 */
@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w411dp-h891dp")
class CapabilitiesUiTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    @get:Rule
    val directory = TemporaryFolder()

    @Test
    fun thePluginInstallCannotBeLeftMidInstall() = withApp { gateway, model ->
        compose.onNodeWithTag("capabilities-tab-Plugins").performClick()
        waitFor { compose.onAllNodesWithTag("plugin-switch-memory").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("plugin-install-open").performClick()
        compose.onNodeWithTag("plugin-install-dialog").assertIsDisplayed()
        compose.onNodeWithTag("plugin-install-source").performTextInput("acme/weather")
        compose.onNodeWithTag("plugin-install-review").performClick()
        waitFor { gateway.calls("inspectPlugin").isNotEmpty() }
        compose.onNodeWithTag("plugin-trust-badge").assertIsDisplayed()
        compose.onNodeWithTag("plugin-install-run").assertIsEnabled().performClick()
        waitFor { gateway.calls("installAgentPlugin").isNotEmpty() }
        compose.onNodeWithTag("plugin-install-progress").assertIsDisplayed()
        assertTrue(model.capabilities.pluginInstallInFlight)

        // Back (the dialog window's own dispatcher, as the system delivers it) is refused.
        compose.runOnUiThread { (ShadowDialog.getLatestDialog() as ComponentDialog).onBackPressedDispatcher.onBackPressed() }
        compose.waitForIdle()
        compose.onNodeWithTag("plugin-install-dialog").assertIsDisplayed()
        compose.onNodeWithTag("plugin-install-cancel").assertIsNotEnabled()

        // So is leaving the destination another way: the activity's Back, the palette, a shortcut.
        compose.runOnUiThread { compose.activity.onBackPressedDispatcher.onBackPressed() }
        compose.runOnUiThread { model.palette.perform(PaletteItem.Action.OpenSettings) }
        compose.waitForIdle()
        compose.onNodeWithTag("plugin-install-dialog").assertIsDisplayed()
        compose.onNodeWithTag("capabilities-screen").assertExists()
        assertTrue(model.capabilities.state.value.pluginInstall?.isInstalling == true)

        // The gateway answers: the flow closes on its own and says what was installed.
        gateway.installGate.complete(Unit)
        waitFor { compose.onAllNodesWithTag("plugin-install-dialog").fetchSemanticsNodes().isEmpty() }
        assertNull(model.capabilities.state.value.pluginInstall)
        compose.onNodeWithTag("capabilities-notice").assertIsDisplayed()
        waitFor { compose.onAllNodesWithTag("plugin-switch-weather").fetchSemanticsNodes().isNotEmpty() }

        // Now the destination can be left again.
        val settings = hasText(compose.activity.getString(R.string.destination_settings)) and hasClickAction()
        compose.onNode(settings).performClick()
        waitFor { compose.onAllNodesWithTag("capabilities-screen").fetchSemanticsNodes().isEmpty() }
    }

    /**
     * Capabilities left the bar for a Settings row: opened from the palette it sits under Settings,
     * whose tab is selected, and its back arrow returns to Settings' main page, whose row opens it again.
     */
    @Test
    fun opensUnderSettingsAndItsBackArrowReturnsThere() = withApp { _, model ->
        val settingsTab = hasText(compose.activity.getString(R.string.destination_settings)) and hasClickAction()
        compose.onNode(settingsTab).assertIsSelected()
        compose.onNodeWithContentDescription(compose.activity.getString(R.string.navigation_back_to_settings)).performClick()
        waitFor { compose.onAllNodesWithTag("capabilities-screen").fetchSemanticsNodes().isEmpty() }
        assertFalse("leaving the screen closes it", model.capabilities.state.value.shown)

        compose.onNodeWithTag(settingsRowTag(SettingsPageId.CAPABILITIES)).performScrollTo().assertIsDisplayed().performClick()
        waitFor { compose.onAllNodesWithTag("capabilities-screen").fetchSemanticsNodes().isNotEmpty() }
        assertTrue(model.capabilities.state.value.shown)
        compose.onNode(settingsTab).assertIsSelected()
    }

    @Test
    fun theTabsShowSkillsWithTheirSkillMdAndToolsWithTheTerminalBackend() = withApp { gateway, _ ->
        // Skills: the phone list, then the skill's SKILL.md full screen; Back returns to the list.
        waitFor { compose.onAllNodesWithTag("skill-row-notes").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("skill-switch-notes").performClick()
        waitFor { gateway.calls("setSkillEnabled").isNotEmpty() }
        assertEquals(listOf("setSkillEnabled notes false"), gateway.calls("setSkillEnabled"))
        compose.onNodeWithTag("skill-row-notes").performClick()
        waitFor { compose.onAllNodesWithTag("skill-md").fetchSemanticsNodes().isNotEmpty() }
        compose.runOnUiThread { compose.activity.onBackPressedDispatcher.onBackPressed() }
        waitFor { compose.onAllNodesWithTag("skills-list").fetchSemanticsNodes().isNotEmpty() }

        // Tools: `computer_use` turns on; the terminal toolset's detail picks the backend.
        compose.onNodeWithTag("capabilities-tab-Toolsets").performClick()
        waitFor { compose.onAllNodesWithTag("toolset-switch-computer_use").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("toolset-switch-computer_use").performClick()
        waitFor { gateway.calls("setToolsetEnabled").isNotEmpty() }
        assertEquals(listOf("setToolsetEnabled computer_use true"), gateway.calls("setToolsetEnabled"))
        compose.onNodeWithTag("toolset-row-terminal").performClick()
        // The backend is a selector like every other: it states the active one, its menu offers
        // the rest with what each still needs.
        waitFor { compose.onAllNodesWithTag("terminal-backend").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("terminal-backend").assert(hasText("Local")).performClick()
        compose.onNodeWithTag("terminal-backend-docker").assert(hasText("needs setup", substring = true)).performClick()
        waitFor { gateway.calls("selectTerminalBackend").isNotEmpty() }
        assertEquals(listOf("selectTerminalBackend docker"), gateway.calls("selectTerminalBackend"))
    }

    @Test
    @Config(qualifiers = "w320dp-h740dp")
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    fun onANarrowPhoneEveryTabLabelIsReadableInFull() = withApp { _, _ ->
        // Every tab is laid out (some may sit past the edge, a swipe away); none may clip its label.
        for (tab in CapabilityTab.entries) {
            val node = compose.onNodeWithTag("capabilities-tab-${tab.name}").fetchSemanticsNode()
            val layouts = mutableListOf<TextLayoutResult>()
            compose.runOnIdle { assertTrue(node.config[SemanticsActions.GetTextLayoutResult].action?.invoke(layouts) == true) }
            val layout = layouts.single()
            assertEquals(tab.title, layout.layoutInput.text.text)
            assertEquals("${tab.title} must stay on one line", 1, layout.lineCount)
            // The width the whole label needs on one line, against the width it was given.
            val needed = layout.multiParagraph.intrinsics.maxIntrinsicWidth
            assertTrue("${tab.title} needs ${needed}px but has ${layout.size.width}px", needed <= layout.size.width + 1f)
        }
    }

    @Test
    @Config(qualifiers = "w320dp-h740dp")
    fun theProfileSelectorShowsItsValueAndSwitchesProfile() = withApp(profiles = listOf("default", "work")) { _, model ->
        val field = compose.onNodeWithTag("capabilities-scope")
        field.assert(hasText("default")).assertWidthIsAtLeast(280.dp).performClick()
        compose.onNodeWithTag("capabilities-scope-work").assertIsDisplayed().performClick()
        waitFor { model.capabilities.state.value.scope?.profile == "work" }
        compose.onNodeWithTag("capabilities-scope").assert(hasText("work"))
        waitFor { compose.onAllNodesWithTag("capabilities-scope-work").fetchSemanticsNodes().isEmpty() }
    }

    @Test
    @Config(qualifiers = "w320dp-h740dp")
    fun bulkSkillActionsOpenFromALabelledOverflowButton() = withApp { gateway, _ ->
        waitFor { compose.onAllNodesWithTag("skill-row-notes").fetchSemanticsNodes().isNotEmpty() }
        // A 40dp icon button whose touch target is the full 48dp.
        compose.onNodeWithContentDescription("Bulk actions").assertIsDisplayed()
            .assertTouchWidthIsEqualTo(48.dp).assertTouchHeightIsEqualTo(48.dp).performClick()
        compose.onNodeWithText("Turn All On").assertIsDisplayed()
        compose.onNodeWithText("Turn Off Unused").assertIsDisplayed()
        compose.onNodeWithText("Turn All Off").assertIsDisplayed().performClick()
        waitFor { gateway.calls("setSkillEnabled").isNotEmpty() }
        assertEquals(listOf("setSkillEnabled notes false"), gateway.calls("setSkillEnabled"))
    }

    @Test
    @Config(qualifiers = "w320dp-h740dp")
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    fun theOfficialSkillsSectionOpensAndClosesAndLongNamesKeepTheirRoom() =
        withApp(official = listOf(hub(LONG_SKILL), hub("weather"))) { _, _ ->
            val list = compose.onNodeWithTag("skills-list")
            waitFor { compose.onAllNodesWithTag("hub-official-toggle").fetchSemanticsNodes().isNotEmpty() }
            list.performScrollToNode(hasTestTag("hub-official-toggle"))
            val toggle = compose.onNodeWithTag("hub-official-toggle")
            toggle.assert(hasStateDescription("Collapsed")).assertHeightIsAtLeast(48.dp)
            assertTrue(compose.onAllNodesWithTag("hub-install-weather").fetchSemanticsNodes().isEmpty())

            toggle.performClick()
            toggle.assert(hasStateDescription("Expanded"))
            list.performScrollToNode(hasTestTag("hub-install-weather"))
            compose.onNodeWithTag("hub-install-weather").assertIsDisplayed()
            list.performScrollToNode(hasTestTag("hub-install-$LONG_SKILL"))
            // The name gets most of the row; the one action beside it does not squeeze it to a sliver.
            val name = compose.onNodeWithText(LONG_SKILL, useUnmergedTree = true).fetchSemanticsNode().boundsInRoot
            val install = compose.onNodeWithTag("hub-install-$LONG_SKILL").assertIsDisplayed().fetchSemanticsNode().boundsInRoot
            assertTrue("name is only ${name.width / compose.density.density}dp wide", name.width >= 150 * compose.density.density)
            assertTrue(name.right <= install.left)

            list.performScrollToNode(hasTestTag("hub-official-toggle"))
            compose.onNodeWithTag("hub-official-toggle").performClick()
            waitFor { compose.onAllNodesWithTag("hub-install-weather").fetchSemanticsNodes().isEmpty() }
            compose.onNodeWithTag("hub-official-toggle").assert(hasStateDescription("Collapsed")).assertIsDisplayed()
        }

    @Test
    @Config(qualifiers = "w320dp-h740dp")
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    fun needsKeysStaysReadableBesideTheToggleOfALongToolName() = withApp { _, _ ->
        compose.onNodeWithTag("capabilities-tab-Toolsets").performClick()
        waitFor { compose.onAllNodesWithTag("toolset-switch-browser").fetchSemanticsNodes().isNotEmpty() }
        val badge = compose.onNodeWithText("Needs keys", useUnmergedTree = true).assertIsDisplayed().fetchSemanticsNode().boundsInRoot
        val toggle = compose.onNodeWithTag("toolset-switch-browser").fetchSemanticsNode().boundsInRoot
        assertTrue("the badge is ${badge.width / compose.density.density}dp wide", badge.width >= 40 * compose.density.density)
        assertTrue("badge $badge runs into the toggle $toggle", badge.right <= toggle.left)
    }

    @Test
    @Config(qualifiers = "w1280dp-h800dp")
    fun onATabletTheListAndItsDetailShowTogetherAndInstallIsADialog() = withApp { gateway, model ->
        waitFor { compose.onAllNodesWithTag("skill-row-notes").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("skill-row-notes").performClick()
        waitFor { compose.onAllNodesWithTag("skill-md").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("skills-list").assertIsDisplayed()

        compose.onNodeWithTag("capabilities-tab-Plugins").performClick()
        waitFor { compose.onAllNodesWithTag("plugin-install-open").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("plugin-install-open").performClick()
        compose.onNodeWithTag("plugin-install-dialog").assertIsDisplayed()
        // Not installing yet: Cancel closes it.
        compose.onNodeWithTag("plugin-install-cancel").assertIsEnabled().performClick()
        waitFor { model.capabilities.state.value.pluginInstall == null }
        assertTrue(gateway.calls("installAgentPlugin").isEmpty())
    }

    /** Waits for [condition] with the main looper idled first, so model state moves on too. */
    private fun waitFor(condition: () -> Boolean) = compose.waitUntil(5_000) { compose.runOnIdle(condition) }

    private fun hub(name: String) = HubSkill(
        name, "Does $name things for a reviewer who wants to read the whole description", "official",
        "official/$name", "builtin", null, emptyList(), null, false,
    )

    private fun withApp(
        profiles: List<String> = listOf("default"),
        official: List<HubSkill> = emptyList(),
        block: (CapabilitiesGateway, AppModel) -> Unit,
    ) {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            manager.addGateway(GatewayConfig(
                id = "g1", name = "Home", endpoint = "ws://127.0.0.1:1/api/ws", authToken = null,
                operatorName = "Ana", isActive = true, mode = "remote", sshHost = null, sshUser = null,
                sshPort = null, sshKeyPath = null, sshRemotePort = null, credentialKind = "session_token",
                runsOnThisMac = false,
            ))
            HermesClient(manager).use { core ->
                val gateway = CapabilitiesGateway(core, profiles, official)
                val model = AppModel(manager, gateway, hostResolver = { emptyArray() })
                try {
                    compose.runOnUiThread {
                        val activity = compose.activity
                        activity.setContentView(ComposeView(activity).apply {
                            setContent { AngelosTheme { AngelosApp(model) } }
                        })
                    }
                    waitFor { model.capabilities.canShow }
                    compose.runOnUiThread { model.palette.perform(PaletteItem.Action.OpenCapabilities) }
                    waitFor { compose.onAllNodesWithTag("capabilities-screen").fetchSemanticsNodes().isNotEmpty() }
                    assertTrue(model.capabilities.state.value.shown)
                    block(gateway, model)
                } finally {
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    class CapabilitiesGateway(
        core: HermesClientInterface,
        private val profiles: List<String> = listOf("default"),
        private val official: List<HubSkill> = emptyList(),
    ) : HermesClientInterface by core {
        private lateinit var listener: GatewayListener
        private val callLog = CopyOnWriteArrayList<String>()
        val installGate = CompletableDeferred<Unit>()
        private var plugins = listOf(plugin("memory", "bundled"))
        private var skills = listOf(SkillRow("notes", "Notes skill", "general", true, false, "agent", 0u))

        fun calls(prefix: String): List<String> = callLog.filter { it.startsWith("$prefix ") }

        override fun setListener(listener: GatewayListener) {
            this.listener = listener
        }

        override fun hasRestAccess(gatewayId: String): Boolean = true

        override suspend fun connect(gatewayId: String) {
            callLog += "connect $gatewayId"
        }

        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> =
            profiles.map { ProfileSessions(ProfileSummary(it, null, it == profiles.first(), null, null), emptyList(), null) }

        override suspend fun capabilitySkills(gatewayId: String, profile: String): List<SkillRow> = skills

        override suspend fun setSkillEnabled(gatewayId: String, profile: String, name: String, enabled: Boolean) {
            callLog += "setSkillEnabled $name $enabled"
            skills = skills.map { if (it.name == name) it.copy(enabled = enabled) else it }
        }

        override suspend fun skillContent(gatewayId: String, profile: String, name: String): SkillContent =
            SkillContent(name, "# $name\nUse it well.", "/s/$name/SKILL.md")

        override suspend fun hubOfficialSkills(gatewayId: String, profile: String): List<HubSkill> = official

        override suspend fun capabilityToolsets(gatewayId: String, profile: String): List<ToolsetRow> = listOf(
            ToolsetRow("terminal", "Terminal", "Run commands", "CLI", true, true, listOf("terminal_run")),
            ToolsetRow("computer_use", "Computer use", "", "CLI", false, true, listOf("computer_use_run")),
            ToolsetRow("browser", "Browser automation and screenshots", "Drive a headless browser", "CLI", true, false, listOf("browser_open")),
        )

        override suspend fun setToolsetEnabled(gatewayId: String, profile: String, name: String, enabled: Boolean) =
            tech.route.angelos.android.core.ToolsetToggleOutcome(enabled, null).also { callLog += "setToolsetEnabled $name $enabled" }

        override suspend fun terminalBackends(gatewayId: String, profile: String) = tech.route.angelos.android.core.TerminalBackends(
            "local",
            listOf(
                tech.route.angelos.android.core.TerminalBackend("local", "Local", "", true, "ready", null),
                tech.route.angelos.android.core.TerminalBackend("docker", "Docker", "", false, "needs_setup", "not set up"),
            ),
        )

        override suspend fun selectTerminalBackend(gatewayId: String, profile: String, backend: String) {
            callLog += "selectTerminalBackend $backend"
        }

        override suspend fun backendPlugins(gatewayId: String, profile: String): List<BackendPlugin> = plugins

        override suspend fun inspectPlugin(gatewayId: String, profile: String, identifier: String?, catalogName: String?): PluginInspection {
            callLog += "inspectPlugin $identifier"
            return PluginInspection(true, true, false, "weather", null, "a".repeat(40), emptyList(), false, null, false, false)
        }

        override suspend fun installAgentPlugin(gatewayId: String, profile: String, request: PluginInstallRequest): PluginInstallOutcome {
            callLog += "installAgentPlugin ${request.identifier}"
            installGate.await()
            plugins = plugins + plugin("weather", "git")
            return PluginInstallOutcome(
                PluginInstallStatus.INSTALLED, "weather", true, "a".repeat(40), null,
                emptyList(), emptyList(), emptyList(), emptyList(), emptyList(), emptyList(), false, false, null,
            )
        }

        private companion object {
            fun plugin(name: String, source: String) = BackendPlugin(name, "tools/$name", "1.0", "", source, "enabled", emptyList(), false)
        }
    }

    private companion object {
        const val LONG_SKILL = "github-pull-request-review-assistant-with-inline-suggestions"
    }
}
