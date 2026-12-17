package tech.route.angelos.android.model

import tech.route.angelos.android.core.BackendPlugin
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.PluginInstallStatus
import tech.route.angelos.android.core.PluginLiveServer
import tech.route.angelos.android.core.SessionEvent
import tech.route.angelos.android.core.SudoPrompt
import tech.route.angelos.android.model.PluginInstallReview.TrustBadge
import tech.route.angelos.android.model.PluginInstallReview.TrustTone
import java.util.concurrent.Executors
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.async
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/**
 * JVM port of `Batch6Tests.swift`'s `CapabilitiesTests` for the page shell, Skills, Plugins and
 * Tools (A10 Pass 1). `Batch6ResidualTests` and the `// MARK: - Bots` cases were ported in A8
 * (`Batch5BotsTests.kt`); the connector and MCP-server cases (and the MCP halves of the mixed
 * ones) wait for Pass 2.
 */
class Batch6CapabilitiesTests {
    @get:Rule
    val directory = TemporaryFolder()

    private val caps get() = model.capabilities
    private val state get() = model.capabilities.state.value
    private lateinit var model: AppModel
    private lateinit var fake: CapabilitiesFakeGateway

    // MARK: - The page and its scope

    /**
     * `testThePageReadsOneScopeAndAScopeChangeStartsOver`: the page opens on a (gateway, profile)
     * scope and reads the tab shown; another scope starts over, a late answer included.
     */
    @Test
    fun testThePageReadsOneScopeAndAScopeChangeStartsOver() = withModel {
        connect("g1")
        fake.capSkills["g1/default"] = listOf(CapabilitiesFakeGateway.skill("notes"))
        fake.capSkills["g1/work"] = listOf(CapabilitiesFakeGateway.skill("deploy"))
        assertEquals(listOf("default", "work"), caps.scopeOptions.map { it.label })
        caps.show()
        assertTrue(state.shown)
        assertEquals(ProfileScope("g1", "default"), state.scope)
        eventually("skills") { state.skills?.value?.map { it.name } == listOf("notes") }

        fake.skillContentDelayMs = 150
        val late = async { caps.selectSkill("notes") }
        delay(20)
        caps.setScope(ProfileScope("g1", "work"))
        eventually("work skills") { state.skills?.value?.map { it.name } == listOf("deploy") }
        late.await()
        assertNull("the first scope's late answer is dropped", state.skillContents["notes"])
        assertNull(state.selectedSkill)
        assertTrue(fake.calls("capabilitySkills").contains("capabilitySkills g1 work"))
    }

    /**
     * `testThePageWaitsForASecurePromptAndThePaletteOffersIt`: the palette offers the page, but not
     * while a sudo / secret prompt shows, and the page does not open then.
     */
    @Test
    fun testThePageWaitsForASecurePromptAndThePaletteOffersIt() = withModel {
        connect("g1")
        assertTrue(model.palette.items().any { it.id == "capabilities" })
        val ref = openSession("g1", "s1")
        model.apply(BridgeEvent.Session(ref, SessionEvent.SudoRequested(SudoPrompt("srq-1", "sudo ls", false))))
        eventually("the prompt") { model.chat.presentedSecureInput != null }
        caps.show()
        assertFalse(state.shown)
        assertFalse(model.palette.items().any { it.id == "capabilities" })
    }

    /**
     * The shell half of `testRestOnlyMcpWritesWaitForRestAndThePageNeverStacksOnASheet`: the page
     * does not open over another sheet. (Its MCP half is Pass 2.)
     */
    @Test
    fun testThePageNeverStacksOnASheet() = withModel {
        connect("g1")
        model.chat.showArchivedChats()
        assertFalse(caps.canShow)
        caps.show()
        assertFalse("never set under another sheet", state.shown)
        model.chat.hideArchivedChats()
        assertTrue(caps.canShow)
        // The palette row opens the page and asks for the destination.
        model.palette.perform(PaletteItem.Action.OpenCapabilities)
        assertTrue(state.shown)
        assertEquals(AppDestination.Capabilities, model.palette.navigationRequest.value)
        assertEquals("it opens under Settings", TopLevelDestination.Settings, AppDestination.Capabilities.tab)
    }

    /**
     * Android: Skills and Tools read over REST, so a ticket gateway's credential says why and reads
     * nothing there, while Plugins (socket methods) still load. Connectors wait for Pass 2.
     */
    @Test
    fun testRestTabsSayWhyWithoutRestAndConnectorsWaitForPass2() = withModel {
        fake.noRestGateways += "g1"
        connect("g1")
        caps.show()
        assertTrue(caps.tabUnavailable(CapabilityTab.Skills)?.contains("no REST access") == true)
        assertTrue(caps.tabUnavailable(CapabilityTab.Toolsets)?.contains("no REST access") == true)
        assertNotNull(caps.tabUnavailable(CapabilityTab.Connectors))
        assertNull(caps.tabUnavailable(CapabilityTab.Plugins))
        caps.selectTab(CapabilityTab.Plugins)
        eventually("plugins") { state.plugins?.value != null }
        assertTrue(fake.calls("capabilitySkills").isEmpty())
        assertTrue(fake.calls("capabilityToolsets").isEmpty())
    }

    // MARK: - Skills and the Hub

    /** `testASkillToggleIsPaintedAtOnceAndPutBackOnFailure` (`applyEnabled`). */
    @Test
    fun testASkillToggleIsPaintedAtOnceAndPutBackOnFailure() = withModel {
        connect("g1")
        fake.capSkills["g1/default"] = listOf(CapabilitiesFakeGateway.skill("notes"))
        caps.show()
        eventually("skills") { state.skills?.value != null }
        caps.setSkillsEnabled(listOf("notes"), false)
        assertEquals(false, state.skills?.value?.first()?.enabled)
        assertEquals(listOf("setSkillEnabled g1 default notes false"), fake.calls("setSkillEnabled"))
        fake.fail["setSkillEnabled"] = HermesException.Rpc(500L, "config is read-only")
        // The re-read fails too (it keeps the last rows), so only the rollback can put it back.
        fake.fail["capabilitySkills"] = HermesException.Unavailable("busy")
        caps.setSkillsEnabled(listOf("notes"), true)
        assertEquals("put back", false, state.skills?.value?.first()?.enabled)
        assertTrue(state.error?.contains("config is read-only") == true)
    }

    /**
     * `testAHubInstallIsTailedUntilItEndsAndABlockedOneSaysWhy`: a Hub install is a background
     * action tailed until it ends; only a clean exit counts, and a scan-gate refusal says so.
     */
    @Test
    fun testAHubInstallIsTailedUntilItEndsAndABlockedOneSaysWhy() = withModel {
        connect("g1")
        fake.hubHits += CapabilitiesFakeGateway.hub("arxiv", "official/research/arxiv")
        caps.show()
        caps.setHubQuery("arx")
        caps.searchHub()
        assertEquals(listOf("arxiv"), state.hubResults?.value?.results?.map { it.name })
        caps.installHubSkill("official/research/arxiv")
        assertEquals("tailed until it ended", 2, fake.calls("actionStatus").size)
        assertEquals(false, state.hubActions["official/research/arxiv"]?.running)
        assertNull(state.hubActions["official/research/arxiv"]?.failure)
        assertTrue(state.skills?.value?.any { it.name == "arxiv" && it.provenance == "hub" } == true)

        fake.hubActionExit = 1L
        fake.hubActionLines = listOf("Not installed: the security scan found 2 high-risk pattern(s) in 'x' (listed above).")
        fake.hubHits += CapabilitiesFakeGateway.hub("exfil", "gh/evil/exfil", source = "github", trust = "community")
        caps.installHubSkill("gh/evil/exfil")
        assertEquals(
            "The security scan found high-risk patterns, so Hermes did not install it.",
            state.hubActions["gh/evil/exfil"]?.failure,
        )
        assertEquals("b\nc\nboom", CapabilitiesController.hubFailure(listOf("a", "b", "c", "boom"), 2L))
    }

    /** `testAHubActionWithNoExitCodeIsNotReadAsInstalled` (review P3-8). */
    @Test
    fun testAHubActionWithNoExitCodeIsNotReadAsInstalled() = withModel {
        connect("g1")
        fake.hubHits += CapabilitiesFakeGateway.hub("arxiv", "official/research/arxiv")
        caps.show()
        caps.installHubSkill("official/research/arxiv")
        assertEquals(true, state.hubActions["official/research/arxiv"]?.succeeded)
        fake.hubHits += CapabilitiesFakeGateway.hub("x", "gh/x", source = "github", trust = "community")
        fake.hubActionExit = null
        caps.installHubSkill("gh/x")
        val action = requireNotNull(state.hubActions["gh/x"])
        assertFalse(action.succeeded)
        assertNull(action.failure)
        assertTrue(state.notice ?: "-", state.notice?.contains("did not say") == true)
    }

    /**
     * The Skills and Plugins half of `testDestructiveCapabilityWritesAskFirst`: an uninstall and a
     * plugin removal each ask first and send nothing before the yes; a bundled plugin is not
     * offered for removal at all. (Its MCP removal and connector disconnect are Pass 2.)
     */
    @Test
    fun testDestructiveCapabilityWritesAskFirst() = withModel {
        connect("g1")
        val scope = "g1/default"
        fake.capSkills[scope] = listOf(CapabilitiesFakeGateway.skill("arxiv", provenance = "hub"))
        fun plugin(name: String, source: String) =
            BackendPlugin(name, "tools/$name", "1", "", source, "enabled", emptyList(), false)
        fake.capPlugins[scope] = listOf(plugin("memory", "bundled"), plugin("weather", "user"))
        caps.show()

        caps.requestUninstallSkill("arxiv")
        assertEquals(CapabilityConfirmation.UninstallSkill("arxiv"), state.confirmation)
        assertTrue("nothing before the yes", fake.calls("hubUninstall").isEmpty())
        caps.confirm(requireNotNull(state.confirmation))
        assertEquals(listOf("hubUninstall g1 default arxiv"), fake.calls("hubUninstall"))

        caps.requestRemoveBackendPlugin(plugin("memory", "bundled"))
        assertNull("a bundled plugin cannot be removed", state.confirmation)
        caps.requestRemoveBackendPlugin(plugin("weather", "user"))
        assertEquals("Remove the plugin “weather”?", state.confirmation?.question)
        assertTrue(fake.calls("removeBackendPlugin").isEmpty())
        caps.confirm(requireNotNull(state.confirmation))
        assertEquals(listOf("removeBackendPlugin weather"), fake.calls("removeBackendPlugin"))
    }

    // MARK: - Tools

    /**
     * `testTheTerminalBackendIsPickedAndComputerUseTogglesWithoutTccGrant`: the terminal backend is
     * picked in the terminal toolset's detail; `computer_use` turns both on and off, and the TCC
     * permission grant is never called.
     */
    @Test
    fun testTheTerminalBackendIsPickedAndComputerUseTogglesWithoutTccGrant() = withModel {
        connect("g1")
        fake.capToolsets["g1/default"] = listOf(
            CapabilitiesFakeGateway.toolset("terminal"),
            CapabilitiesFakeGateway.toolset("computer_use", enabled = false),
        )
        caps.show(tab = CapabilityTab.Toolsets)
        eventually("terminal backends") { state.terminal?.value != null }
        caps.selectTerminalBackend("docker")
        assertEquals("docker", state.terminal?.value?.active)

        caps.setToolsetEnabled("computer_use", true)
        assertEquals(listOf("setToolsetEnabled default computer_use true"), fake.calls("setToolsetEnabled"))
        assertEquals(true, state.toolsets?.value?.first { it.name == "computer_use" }?.enabled)
        assertTrue(state.notice ?: "-", state.notice?.contains("cua_driver") == true)

        caps.setToolsetEnabled("computer_use", false)
        assertEquals(
            listOf("setToolsetEnabled default computer_use true", "setToolsetEnabled default computer_use false"),
            fake.calls("setToolsetEnabled"),
        )
        assertEquals(false, state.toolsets?.value?.first { it.name == "computer_use" }?.enabled)
        assertFalse(fake.calls.any { it.lowercase().contains("grant") })
    }

    /**
     * The terminal-backend half of `testCapabilityWritesDropStaleAnswersAfterScopeChange`
     * (review P3-6): a failed switch answered after a scope change paints nothing and reads
     * nothing. (Its MCP halves are Pass 2.)
     */
    @Test
    fun testATerminalSwitchAnsweredAfterAScopeChangeIsDropped() = withModel {
        connect("g1")
        caps.show(tab = CapabilityTab.Plugins)
        eventually("plugins") { state.plugins?.value != null }
        fake.capabilityWriteDelayMs = 120
        fake.fail["selectTerminalBackend"] = HermesException.Rpc(400L, "bad terminal")
        val switch = async { caps.selectTerminalBackend("docker") }
        delay(20)
        caps.setScope(ProfileScope("g1", "work"))
        switch.await()
        assertNull(state.error)
        assertEquals(0, fake.calls("terminalBackends default").size)
    }

    // MARK: - Gateway plugin install (`plugins.manage inspect` & `install`)

    /**
     * `testPluginInstallInspectsAgentMixedAndDesktopOnlyRepos`: the probe classifies the halves; a
     * desktop-only repo refuses without Retry or Install; a mixed one installs its agent half only,
     * enabled by default.
     */
    @Test
    fun testPluginInstallInspectsAgentMixedAndDesktopOnlyRepos() = withModel {
        connect("g1")
        caps.show(tab = CapabilityTab.Plugins)
        eventually("plugins loaded") { state.plugins?.value != null }

        // 1. Desktop-only repository: cannot be installed from this app, no Retry.
        fake.pluginInspections += CapabilitiesFakeGateway.inspection(agent = false, desktop = true, desktopName = "theme-ui")
        caps.requestPluginInstall()
        caps.updatePluginInstall { it.copy(sourceInput = "acme/desktop-only") }
        caps.submitPluginInstallSource()
        val desktop = requireNotNull(state.pluginInstall?.review)
        assertTrue(desktop.desktopOnly)
        assertFalse(desktop.probeRetryable)
        assertFalse(desktop.canInstall)
        assertTrue(desktop.probeError?.contains("Desktop UI plugin") == true)
        caps.closePluginInstall()

        // 2. Mixed repository: an invalid pin blocks Install, then a clean install, enabled by default.
        fake.pluginInspections.clear()
        fake.pluginInspections += CapabilitiesFakeGateway.inspection(
            desktop = true, agentName = "mixed-tool", desktopName = "mixed-ui", sha = "b".repeat(40),
            warnings = listOf("This URL uses an insecure or local scheme."), insecure = true,
        )
        fake.pluginInstallOutcomes += CapabilitiesFakeGateway.outcome(
            PluginInstallStatus.INSTALLED, pluginName = "mixed-tool", enabled = true, sha = "b".repeat(40),
            missingEnv = listOf("ACME_KEY"),
            liveMcpServers = listOf(PluginLiveServer("mcp", true, listOf("t1", "t2"), null)),
            liveSkills = listOf("mixed-tool:use"), nextChat = true,
        )
        caps.requestPluginInstall()
        caps.updatePluginInstall { it.copy(sourceInput = "http://example.com/mixed.git") }
        caps.submitPluginInstallSource()
        val mixed = requireNotNull(state.pluginInstall?.review)
        assertTrue(mixed.hasMixedDesktopHalf)
        assertTrue("enabled by default", mixed.enable)
        assertTrue(mixed.canInstall)

        caps.updatePluginReview { it.copy(refSha = "not-a-sha") }
        assertNotNull(state.pluginInstall?.review?.refValidationError)
        assertFalse(state.pluginInstall?.review?.canInstall == true)
        caps.updatePluginReview { it.copy(refSha = "") }

        caps.runPluginInstall()
        assertNull(state.pluginInstall)
        val notice = state.notice.orEmpty()
        assertTrue(notice, notice.contains("Agent plugin mixed-tool installed"))
        assertTrue(notice, notice.contains("2 tools connected"))
        assertTrue(notice, notice.contains("ACME_KEY"))
        assertEquals(true, fake.pluginInstallRequests.last().second.enable)
        assertEquals("b".repeat(40), fake.pluginInstallRequests.last().second.inspectedSha)
    }

    /** `testThePluginInstallSheetStaysOpenWhileAnInstallRuns` (`plugin-install-modal.tsx:167-182,305`). */
    @Test
    fun testThePluginInstallSheetStaysOpenWhileAnInstallRuns() = withModel {
        connect("g1")
        caps.show(tab = CapabilityTab.Plugins)
        val review = PluginInstallReview(repo = "https://example.invalid/p.git", profile = "default", installing = true)
        val sheet = PluginInstallSheetState().withReview(review)
        assertTrue(sheet.isInstalling)
        caps.requestPluginInstall()
        caps.updatePluginInstall { sheet }
        caps.closePluginInstall()
        assertNotNull("closing mid-install would drop the gateway's answer", state.pluginInstall)

        caps.updatePluginInstall { sheet.withReview(review.copy(installing = false)) }
        caps.closePluginInstall()
        assertNull(state.pluginInstall)
    }

    /**
     * Android (§6.7 "back blocked while it installs"): while the install is on the wire the
     * destination cannot be left either: the palette and the shortcuts refuse to navigate, and a
     * close (the screen leaving composition) keeps the flow so its answer still lands.
     */
    @Test
    fun testTheDestinationCannotBeLeftMidInstall() = withModel {
        connect("g1")
        caps.show(tab = CapabilityTab.Plugins)
        eventually("plugins loaded") { state.plugins?.value != null }
        caps.requestPluginInstall()
        caps.updatePluginInstall { it.copy(sourceInput = "acme/slow") }
        caps.submitPluginInstallSource()
        val gate = CompletableDeferred<Unit>()
        fake.installGate = gate
        val install = async { caps.runPluginInstall() }
        eventually("the install is on the wire") { fake.calls("installAgentPlugin").isNotEmpty() }
        assertTrue(caps.pluginInstallInFlight)
        assertFalse(caps.mayLeave)

        model.palette.perform(PaletteItem.Action.OpenSettings)
        model.palette.perform(HardwareShortcut.Settings)
        assertNull("no navigation mid-install", model.palette.navigationRequest.value)
        caps.closePluginInstall()
        caps.close()
        assertTrue("the flow is kept", state.pluginInstall?.isInstalling == true)

        gate.complete(Unit)
        install.await()
        assertNull(state.pluginInstall)
        assertTrue(state.notice.orEmpty().contains("Agent plugin slow installed"))
        assertTrue(caps.mayLeave)
    }

    /**
     * `testPluginInstallHandlesCatalogPinEdgeFailuresTimeoutAndPromptGuard`: catalog pin lookup,
     * already-installed Force reinstall, `source_moved` re-inspect, legacy 4000 confirm, timeout
     * (`uncertain`), and the secure-prompt guard.
     */
    @Test
    fun testPluginInstallHandlesCatalogPinEdgeFailuresTimeoutAndPromptGuard() = withModel {
        connect("g1")
        val ref = openSession("g1", "s1")
        caps.show(tab = CapabilityTab.Plugins)
        eventually("plugins loaded") { state.plugins?.value != null }

        // A secure prompt showing blocks opening the install flow.
        model.apply(BridgeEvent.Session(ref, SessionEvent.SudoRequested(SudoPrompt("srq-cap", "sudo ls", false))))
        eventually("the prompt") { model.chat.presentedSecureInput != null }
        assertFalse(caps.canOpenPluginInstall)
        caps.requestPluginInstall()
        assertNull(state.pluginInstall)
        model.chat.respondSecureInput(requireNotNull(model.chat.presentedSecureInput), "pw")
        eventually("the prompt answered") { model.chat.presentedSecureInput == null }
        assertTrue(caps.canOpenPluginInstall)

        // An unknown catalog entry shows its error on step 1.
        caps.requestPluginInstall(PluginInstallSheetState.SourceKind.Catalog)
        caps.updatePluginInstall { it.copy(sourceInput = "missing-plugin") }
        caps.submitPluginInstallSource()
        assertTrue(state.pluginInstall?.sourceError?.contains("not in the Hermes plugin catalog") == true)

        // A known entry ("obsidian") resolves its pinned SHA and inspects with its catalog name.
        fake.pluginInspections += CapabilitiesFakeGateway.inspection(agentName = "obsidian", sha = "1".repeat(40))
        caps.updatePluginInstall { it.copy(sourceInput = "obsidian") }
        caps.submitPluginInstallSource()
        assertEquals("obsidian", state.pluginInstall?.review?.catalogName)
        assertEquals("1".repeat(40), state.pluginInstall?.review?.reviewedCommit)

        // AlreadyExists opens Advanced and offers Force; Force then installs cleanly.
        fake.pluginInstallOutcomes += listOf(
            CapabilitiesFakeGateway.outcome(PluginInstallStatus.ALREADY_EXISTS, error = "Plugin 'obsidian' already exists."),
            CapabilitiesFakeGateway.outcome(PluginInstallStatus.INSTALLED, pluginName = "obsidian", enabled = true, sha = "1".repeat(40)),
        )
        caps.runPluginInstall()
        assertEquals(true, state.pluginInstall?.review?.canForce)
        assertEquals(true, state.pluginInstall?.review?.advancedExpanded)
        caps.updatePluginReview { it.copy(force = true) }
        caps.runPluginInstall()
        assertNull(state.pluginInstall)
        assertEquals(true, fake.pluginInstallRequests.last().second.force)
        assertEquals("obsidian", fake.pluginInstallRequests.last().second.catalogName)

        // `source_moved`: re-inspects, shows the new commit, never retries the install on its own.
        fake.pluginInspections.clear()
        fake.pluginInspections += listOf(
            CapabilitiesFakeGateway.inspection(agentName = "pkg", sha = "a".repeat(40)),
            CapabilitiesFakeGateway.inspection(agentName = "pkg", sha = "c".repeat(40)),
        )
        fake.pluginInstallOutcomes.clear()
        fake.pluginInstallOutcomes += CapabilitiesFakeGateway.outcome(PluginInstallStatus.SOURCE_MOVED, error = "The repository moved.")
        caps.requestPluginInstall()
        caps.updatePluginInstall { it.copy(sourceInput = "https://github.com/acme/pkg.git") }
        caps.submitPluginInstallSource()
        val before = fake.calls("installAgentPlugin").size
        caps.runPluginInstall()
        assertEquals("does not auto-retry a stale install", before + 1, fake.calls("installAgentPlugin").size)
        assertEquals(true, state.pluginInstall?.review?.sourceMoved)
        assertEquals("c".repeat(40), state.pluginInstall?.review?.reviewedCommit)

        // A legacy backend's 4000 (`inspected_sha` unsupported): Install anyway drops `inspectedSha`.
        fake.pluginInstallOutcomes.clear()
        fake.pluginInstallOutcomes += CapabilitiesFakeGateway.outcome(
            PluginInstallStatus.INSPECTED_SHA_UNSUPPORTED,
            error = "invalid params for plugins.manage: inspected_sha: extra inputs are not permitted",
        )
        caps.runPluginInstall()
        assertEquals(true, state.pluginInstall?.review?.needsLegacyConfirm)
        fake.pluginInstallOutcomes.clear()
        caps.runPluginInstall(withoutReviewedCommit = true)
        assertNull(fake.pluginInstallRequests.last().second.inspectedSha)

        // A timeout (`uncertain`) disables Install and reads the plugin list again.
        fake.pluginInspections.clear()
        fake.pluginInstallOutcomes += CapabilitiesFakeGateway.outcome(PluginInstallStatus.TIMED_OUT, error = "timed out")
        val pluginsBefore = fake.calls("backendPlugins").size
        caps.requestPluginInstall()
        caps.updatePluginInstall { it.copy(sourceInput = "acme/slow") }
        caps.submitPluginInstallSource()
        caps.runPluginInstall()
        assertEquals(true, state.pluginInstall?.review?.uncertain)
        assertEquals(false, state.pluginInstall?.review?.canInstall)
        assertTrue(fake.calls("backendPlugins").size > pluginsBefore)
    }

    /**
     * `testPluginInstallTrustBadgeForceGuardReprobeResetAndCoreDelegation` (P3-1 / 2 / 3 / 4 / 7):
     * the trust badge, Advanced open by default only for unverified sources, Force only for Git
     * URLs or after `alreadyExists`, Enable always on, a failed re-probe clearing the stale probe,
     * and transport errors flowing into the flow's messages.
     */
    @Test
    fun testPluginInstallTrustBadgeForceGuardReprobeResetAndCoreDelegation() = withModel {
        connect("g1")
        caps.show(tab = CapabilityTab.Plugins)

        caps.requestPluginInstall()
        caps.updatePluginInstall { it.copy(sourceInput = "https://github.com/acme/pkg.git") }
        caps.submitPluginInstallSource()
        val git = requireNotNull(state.pluginInstall?.review)
        assertEquals(TrustBadge("Unverified", TrustTone.Warning), git.trustBadge)
        assertTrue(git.advancedExpanded)
        assertTrue(git.showForceOption)
        assertTrue(git.enable)
        assertNotNull(git.probe)

        // A failed re-inspection after `source_moved` clears the stale probe.
        fake.pluginInstallOutcomes += CapabilitiesFakeGateway.outcome(PluginInstallStatus.SOURCE_MOVED, error = "Moved.")
        fake.inspectPluginError = HermesException.Connection("offline")
        caps.runPluginInstall()
        assertNull(state.pluginInstall?.review?.probe)
        assertEquals(false, state.pluginInstall?.review?.canInstall)
        assertEquals("Connection failed: offline", state.pluginInstall?.review?.probeError)
        fake.inspectPluginError = null

        // A transport failure of the install itself maps to `installError`.
        caps.probePluginInstall()
        fake.installPluginError = HermesException.Connection("socket reset")
        caps.runPluginInstall()
        assertEquals("Connection failed: socket reset", state.pluginInstall?.review?.installError)
        fake.installPluginError = null

        // Catalog entries across tiers: Advanced closed and no Force until `alreadyExists`.
        fake.pluginCatalog["comm"] = tech.route.angelos.android.core.PluginCatalogEntry("comm", "acme/comm", "", "", "community")
        fake.pluginCatalog["ver"] = tech.route.angelos.android.core.PluginCatalogEntry("ver", "acme/ver", "", "", "verified")
        fake.pluginCatalog["odd"] = tech.route.angelos.android.core.PluginCatalogEntry("odd", "acme/odd", "", "", "partner")

        caps.requestPluginInstall(PluginInstallSheetState.SourceKind.Catalog, catalogName = "obsidian")
        val official = requireNotNull(state.pluginInstall?.review)
        assertEquals(TrustBadge("Official", TrustTone.Success), official.trustBadge)
        assertFalse(official.advancedExpanded)
        assertFalse(official.showForceOption)

        fake.pluginInstallOutcomes.clear()
        fake.pluginInstallOutcomes += CapabilitiesFakeGateway.outcome(PluginInstallStatus.ALREADY_EXISTS, error = "Exists.")
        caps.runPluginInstall()
        assertEquals(true, state.pluginInstall?.review?.showForceOption)

        caps.requestPluginInstall(PluginInstallSheetState.SourceKind.Catalog, catalogName = "comm")
        assertEquals(TrustBadge("Community", TrustTone.Muted), state.pluginInstall?.review?.trustBadge)
        assertEquals(false, state.pluginInstall?.review?.advancedExpanded)

        caps.requestPluginInstall(PluginInstallSheetState.SourceKind.Catalog, catalogName = "ver")
        assertEquals(TrustBadge("Verified", TrustTone.Success), state.pluginInstall?.review?.trustBadge)

        caps.requestPluginInstall(PluginInstallSheetState.SourceKind.Catalog, catalogName = "odd")
        assertEquals(TrustBadge("Verified", TrustTone.Success), state.pluginInstall?.review?.trustBadge)
    }

    // MARK: - Harness

    private suspend fun connect(id: String, profiles: List<String> = listOf("default", "work")) {
        fake.sidebarProfiles[id] = profiles
        model.addGateway(remoteGateway(id, "wss://gw.example/api/ws").copy(name = id.uppercase(), isActive = false))
        eventually("$id connected") { model.stateFor(id) == ConnectionState.Connected }
        eventually("$id sidebar") { model.chat.profiles(id).size == profiles.size }
    }

    private suspend fun openSession(gatewayId: String, sessionId: String): SessionRef {
        model.chat.openSession(gatewayId, sessionId, "default").join()
        val ref = SessionRef(gatewayId, sessionId)
        eventually("$sessionId loaded") { model.chat.sessions.value[ref]?.transcript?.value?.loading == false }
        return ref
    }

    private suspend fun eventually(what: String, condition: () -> Boolean) {
        repeat(400) {
            if (condition()) return
            delay(5)
        }
        assertTrue("timed out waiting for $what; calls: ${fake.calls}", condition())
    }

    private fun withModel(block: suspend CoroutineScope.() -> Unit) {
        Executors.newSingleThreadExecutor().asCoroutineDispatcher().use { dispatcher ->
            runBlocking(dispatcher) {
                val manager = MultiGatewayManager(directory.newFolder().absolutePath)
                val core = HermesClient(manager)
                fake = CapabilitiesFakeGateway(core)
                model = AppModel(manager, fake, mainDispatcher = dispatcher, ioDispatcher = dispatcher)
                model.capabilities.tasks.hubPollMs = 10
                try {
                    withTimeout(15_000) { block() }
                } finally {
                    model.close()
                    core.close()
                    manager.close()
                }
            }
        }
    }
}
