package tech.route.angelos.android.model

import tech.route.angelos.android.core.SettingsGroupId
import tech.route.angelos.android.core.SettingsPageId
import tech.route.angelos.android.core.SettingsScope
import tech.route.angelos.android.core.settingsPageIds
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/** The Settings shell (`HermesAppModel+Settings.swift`): scope options, scope selection and its race guard. */
class SettingsShellTests {
    @get:Rule
    val directory = TemporaryFolder()

    @Test
    fun scopeOptionsListEachConnectedProfileFocusedGatewayFirst() = settingsWithModel(
        directory,
        gateways = listOf(settingsTestGateway("g2", isActive = false), settingsTestGateway("g1")),
        profiles = mapOf("g1" to listOf("default", "work")),
    ) { fake, model ->
        val settings = model.settings
        assertEquals(
            listOf("g1/default", "g1/work", "g2/default"),
            settings.scopeOptions.map { it.id },
        )
        assertEquals(listOf("G1 · default", "G1 · work", "G2 · default"), settings.scopeOptions.map { it.label })

        // No scope yet: the first option is picked.
        assertNull(settings.scope)
        assertEquals(ProfileScope("g1", "default"), settings.ensureScope())

        // A scope that drops is replaced on the next read, never on a write.
        settings.selectScope(ProfileScope("g2", "default"))
        fake.dropConnection("g2")
        settingsEventually("g2 dropped") { !model.chat.isConnected("g2") }
        assertNull(settings.writeScope())
        assertEquals(ProfileScope("g2", "default"), settings.scope)
        assertEquals(ProfileScope("g1", "default"), settings.ensureScope())
    }

    @Test
    fun selectingTheSameScopeKeepsInFlightAnswersAndAnotherDropsThem() = settingsWithModel(
        directory,
        profiles = mapOf("g1" to listOf("default", "work")),
    ) { _, model ->
        val settings = model.settings
        val scope = ProfileScope("g1", "default")
        settings.selectScope(scope)
        val generation = settings.tasks.generation
        assertTrue(settings.stillScoped(scope, generation))

        settings.selectScope(scope)
        assertTrue("re-selecting the same scope is not a switch", settings.stillScoped(scope, generation))

        settings.openPane(SettingsPaneId.Keys, ProfileScope("g1", "work"))
        assertFalse(settings.stillScoped(scope, generation))
        assertEquals(SettingsPaneId.Keys, settings.shell.value.selectedPane)
        assertEquals(ProfileScope("g1", "work"), settings.scope)
    }

    @Test
    fun panesAreGroupedAndOnlyGatewayPanesAreScoped() {
        assertEquals(8, SettingsPaneId.configPanes.size)
        assertEquals(
            listOf("model", "chat", "workspace", "safety", "browser", "memory", "voice", "advanced"),
            SettingsPaneId.configPanes.map { it.configSectionId },
        )
        assertEquals(
            "the device's own panes read no gateway profile; the relay is this device's",
            setOf(
                SettingsPaneId.Gateways, SettingsPaneId.SshHostKeys, SettingsPaneId.General, SettingsPaneId.Notifications,
                SettingsPaneId.Permissions, SettingsPaneId.TrustedSites, SettingsPaneId.Storage, SettingsPaneId.BotRelay,
                SettingsPaneId.About,
            ),
            SettingsPaneId.entries.filterNot { it.isScoped }.toSet(),
        )
        assertEquals(
            setOf(SettingsPaneId.Providers, SettingsPaneId.Keys, SettingsPaneId.Vault),
            SettingsPaneId.entries.filter { it.holdsSecrets }.toSet(),
        )
    }

    /** The main page is the core's one tree (the settings sketch's), every row of it built. */
    @Test
    fun theMainPageIsTheCoresTreeForThePagesAndroidHasBuilt() {
        val shape = SettingsHome.groups.map { group -> group.id to group.pages.map { it.id } }
        assertEquals(
            listOf(
                SettingsGroupId.CONNECTION to listOf(SettingsPageId.GATEWAYS, SettingsPageId.SSH_HOST_KEYS),
                SettingsGroupId.THIS_DEVICE to listOf(
                    SettingsPageId.GENERAL, SettingsPageId.NOTIFICATIONS, SettingsPageId.PERMISSIONS,
                    SettingsPageId.TRUSTED_SITES, SettingsPageId.STORAGE,
                ),
                SettingsGroupId.AGENT to listOf(
                    SettingsPageId.MODELS, SettingsPageId.PROVIDERS_AND_KEYS, SettingsPageId.CONFIGURATION,
                    SettingsPageId.PROFILES, SettingsPageId.MEMORY_AND_CURATOR, SettingsPageId.DELEGATION,
                ),
                SettingsGroupId.AUTOMATION to listOf(
                    SettingsPageId.SCHEDULED_JOBS, SettingsPageId.MESSAGING, SettingsPageId.WEBHOOKS, SettingsPageId.BOT_RELAY,
                ),
                SettingsGroupId.TOOLS_AND_ACCOUNT to listOf(
                    SettingsPageId.CAPABILITIES, SettingsPageId.STATUS_AND_USAGE, SettingsPageId.VAULT, SettingsPageId.BILLING,
                ),
                SettingsGroupId.ABOUT to listOf(SettingsPageId.ABOUT),
            ),
            shape,
        )
        assertEquals(listOf(true, true, true, true, true, false), SettingsHome.groups.map { it.hasHeader })
        // Automation's Scheduled jobs, Messaging and Webhooks read the gateway profile, so its header names it.
        assertEquals(
            listOf(SettingsGroupId.AGENT, SettingsGroupId.AUTOMATION, SettingsGroupId.TOOLS_AND_ACCOUNT),
            SettingsHome.groups.filter { it.scope == SettingsScope.GATEWAY }.map { it.id },
        )
        // Every row opens exactly one thing: a sub-page, or Capabilities and Command Center's screens.
        val rows = shape.flatMap { it.second }
        assertEquals(SettingsPage.entries.size + 2, rows.size)
        for (id in rows) {
            val page = SettingsPage.of(id)
            val destination = SettingsHome.destination(id)
            assertTrue("$id opens one thing", (page == null) != (destination == null))
        }
        assertEquals(SettingsPage.entries.toSet(), rows.mapNotNull { SettingsPage.of(it) }.toSet())
        assertEquals(AppDestination.Capabilities, SettingsHome.destination(SettingsPageId.CAPABILITIES))
        assertEquals(AppDestination.CommandCenter, SettingsHome.destination(SettingsPageId.STATUS_AND_USAGE))
        assertEquals(emptySet<SettingsPageId>(), settingsPageIds().toSet() - rows.toSet())
    }

    /** Every pane lands in exactly one sub-page, in the order the sub-page shows them. */
    @Test
    fun everyPaneMapsToOneSubPage() {
        val expected = mapOf(
            SettingsPage.Gateways to listOf(SettingsPaneId.Gateways),
            SettingsPage.SshHostKeys to listOf(SettingsPaneId.SshHostKeys),
            SettingsPage.General to listOf(SettingsPaneId.General),
            SettingsPage.Notifications to listOf(SettingsPaneId.Notifications),
            SettingsPage.Permissions to listOf(SettingsPaneId.Permissions),
            SettingsPage.TrustedSites to listOf(SettingsPaneId.TrustedSites),
            SettingsPage.Storage to listOf(SettingsPaneId.Storage),
            SettingsPage.Models to listOf(SettingsPaneId.Models),
            SettingsPage.ProvidersAndKeys to listOf(SettingsPaneId.Providers, SettingsPaneId.Keys),
            SettingsPage.Configuration to listOf(
                SettingsPaneId.ConfigModel, SettingsPaneId.ConfigChat, SettingsPaneId.ConfigWorkspace,
                SettingsPaneId.ConfigSafety, SettingsPaneId.ConfigBrowser, SettingsPaneId.ConfigMemory,
                SettingsPaneId.ConfigVoice, SettingsPaneId.ConfigAdvanced,
            ),
            SettingsPage.Profiles to listOf(SettingsPaneId.Profiles),
            SettingsPage.MemoryAndCurator to listOf(SettingsPaneId.Curator),
            SettingsPage.Delegation to listOf(SettingsPaneId.Delegation),
            SettingsPage.ScheduledJobs to listOf(SettingsPaneId.Cron),
            SettingsPage.Messaging to listOf(SettingsPaneId.Messaging),
            SettingsPage.Webhooks to listOf(SettingsPaneId.Webhooks),
            SettingsPage.BotRelay to listOf(SettingsPaneId.BotRelay),
            SettingsPage.Vault to listOf(SettingsPaneId.Vault),
            SettingsPage.Billing to listOf(SettingsPaneId.Billing),
            SettingsPage.About to listOf(SettingsPaneId.About),
        )
        assertEquals(expected, SettingsPage.entries.associateWith { it.sections })
        assertEquals(SettingsPaneId.entries.toSet(), SettingsPage.entries.flatMap { it.sections }.toSet())
        assertEquals(SettingsPaneId.entries.size, SettingsPage.entries.sumOf { it.sections.size })
        for (pane in SettingsPaneId.entries) assertTrue("$pane is in its page", pane in pane.page.sections)
        assertEquals(listOf(SettingsPage.ProvidersAndKeys, SettingsPage.Configuration), SettingsPage.entries.filter { it.folds })
        // FLAG_SECURE: the core's secret pages Android has.
        assertEquals(
            listOf(
                SettingsPage.ProvidersAndKeys, SettingsPage.MemoryAndCurator, SettingsPage.Delegation, SettingsPage.Messaging,
                SettingsPage.Webhooks, SettingsPage.Vault, SettingsPage.Billing,
            ),
            SettingsPage.entries.filter { it.holdsSecrets },
        )
        for (pane in SettingsPaneId.entries.filter { it.holdsSecrets }) assertTrue("$pane", pane.page.holdsSecrets)
        assertEquals(
            listOf(
                SettingsPage.Models, SettingsPage.ProvidersAndKeys, SettingsPage.Configuration, SettingsPage.Profiles,
                SettingsPage.MemoryAndCurator, SettingsPage.Delegation, SettingsPage.ScheduledJobs, SettingsPage.Messaging,
                SettingsPage.Webhooks, SettingsPage.Vault, SettingsPage.Billing,
            ),
            SettingsPage.entries.filter { it.isScoped },
        )
    }

    /** The panes' old homes (Models & Keys, Agent, Advanced, General) are now their tree pages. */
    @Test
    fun oldPagesPanesMoveToTheirTreePages() {
        val moved = mapOf(
            // Models & Keys
            SettingsPaneId.ConfigModel to SettingsPage.Configuration,
            SettingsPaneId.Providers to SettingsPage.ProvidersAndKeys,
            SettingsPaneId.Keys to SettingsPage.ProvidersAndKeys,
            // Agent
            SettingsPaneId.ConfigChat to SettingsPage.Configuration,
            SettingsPaneId.ConfigVoice to SettingsPage.Configuration,
            // Advanced
            SettingsPaneId.ConfigAdvanced to SettingsPage.Configuration,
            SettingsPaneId.Vault to SettingsPage.Vault,
            SettingsPaneId.SshHostKeys to SettingsPage.SshHostKeys,
        )
        for ((pane, page) in moved) assertEquals("$pane", page, pane.page)
        assertEquals(SettingsPage.Gateways, SettingsPaneId.Gateways.page)
        assertEquals(SettingsPage.General, SettingsPaneId.General.page)
    }

    /** "Open Settings at X" for any pane: its sub-page, with that section open. */
    @Test
    fun openPaneLandsOnItsSubPageWithThatSectionOpen() = settingsWithModel(directory) { _, model ->
        val settings = model.settings
        assertFalse("Settings opens at its main page", settings.shell.value.pageOpen)
        for (pane in SettingsPaneId.entries) {
            settings.openPane(pane)
            val shell = settings.shell.value
            assertEquals(pane.page, shell.page)
            assertEquals(pane, shell.selectedPane)
            assertEquals(pane, shell.openSection)
            assertTrue(shell.pageOpen)
        }
    }

    @Test
    fun aSubPageOpensAtItsSectionAlreadyOpenElseItsFirst() = settingsWithModel(directory) { _, model ->
        val settings = model.settings
        settings.openPage(SettingsPage.Configuration)
        assertEquals(SettingsPage.Configuration, settings.shell.value.page)
        assertEquals(SettingsPaneId.ConfigModel, settings.shell.value.openSection)

        settings.openPane(SettingsPaneId.ConfigVoice)
        settings.openPage(SettingsPage.Configuration)
        assertEquals(SettingsPaneId.ConfigVoice, settings.shell.value.openSection)

        // A page of one pane opens at it.
        settings.openPage(SettingsPage.Vault)
        assertEquals(SettingsPaneId.Vault, settings.shell.value.openSection)
        assertTrue(settings.shell.value.pageOpen)

        settings.openPage(SettingsPage.ProvidersAndKeys)
        assertEquals(SettingsPaneId.Providers, settings.shell.value.openSection)
    }

    /** Folding the open section, or Back to the main page, takes it off screen: its secret drafts go. */
    @Test
    fun foldingTheOpenSectionOrClosingThePageClearsItsDrafts() = settingsWithModel(directory) { _, model ->
        val settings = model.settings
        val providers = settings.providers
        settings.openPane(SettingsPaneId.Keys)
        providers.setCustomEnvValue("sk-typed")
        settings.toggleSection(SettingsPaneId.Keys)
        assertNull("nothing is open", settings.shell.value.openSection)
        assertEquals(SettingsPage.ProvidersAndKeys, settings.shell.value.page)
        assertEquals("", providers.state.value.customEnvValue)

        settings.toggleSection(SettingsPaneId.Keys)
        assertEquals(SettingsPaneId.Keys, settings.shell.value.openSection)
        providers.setCustomEnvValue("sk-typed-2")
        settings.toggleSection(SettingsPaneId.Providers)
        assertEquals("one section is open at a time", SettingsPaneId.Providers, settings.shell.value.openSection)
        assertEquals("", providers.state.value.customEnvValue)

        // A phone's Back to the main page.
        settings.openPane(SettingsPaneId.Keys)
        providers.setCustomEnvValue("sk-typed-3")
        settings.showMainPage()
        assertFalse(settings.shell.value.pageOpen)
        assertEquals("a wide window keeps showing the page beside the list", SettingsPage.ProvidersAndKeys, settings.shell.value.page)
        assertEquals("", providers.state.value.customEnvValue)

        settings.openPage(SettingsPage.ProvidersAndKeys)
        assertEquals("reopening shows the section that was open", SettingsPaneId.Keys, settings.shell.value.openSection)
    }

    @Test
    fun jsonFragmentsRoundTrip() {
        val raw = """{"b":[1,2.5,true,null,"x\"y\\z\nw"],"a":{"url":"http://h/v1"}}"""
        val parsed = SettingsJson.parse(raw)
        assertEquals("""{"a":{"url":"http://h/v1"},"b":[1,2.5,true,null,"x\"y\\z\nw"]}""", SettingsJson.write(parsed))
        assertNull(SettingsJson.parseOrNull("[not json"))
    }
}
