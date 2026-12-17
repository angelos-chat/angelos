package tech.route.angelos.android.model

import tech.route.angelos.android.core.CustomEndpointUpsertRequest
import tech.route.angelos.android.core.HermesException
import kotlinx.coroutines.delay
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/**
 * JVM port of the Providers & OAuth, Custom Endpoints and Keys & Env cases of
 * `Batch8ModelsProvidersTests.swift`. Its Models / auxiliary / fallback / MoA cases belong to the
 * Models pane, which is Phase A11 Pass 2, and are not ported here (see the class list in the
 * phase report).
 */
class Batch8ProvidersKeysTests {
    @get:Rule
    val directory = TemporaryFolder()

    @Test
    fun oauthOpensSafeBrowserPollsAndConfirmsDisconnect() = settingsWithModel(directory) { fake, model ->
        val settings = model.settings
        val providers = settings.providers
        val opened = mutableListOf<String>()
        settings.browser = ExternalBrowser { opened += it; true }
        assertFalse(settings.openValidatedExternalUrl("javascript:alert(1)"))
        assertFalse(settings.openValidatedExternalUrl("file:///etc/passwd"))
        assertTrue(opened.isEmpty())

        settings.selectScope(ProfileScope("g1", "default"))
        providers.loadProviders(force = true)
        val nous = providers.state.value.oauthProviders?.value?.first { it.id == "nous" }!!
        assertFalse(nous.status.loggedIn)

        providers.startOAuthSignIn(nous, pollIntervalOverrideMs = 20)
        assertEquals("the sign-in opens in the browser", listOf("https://auth.example.com/device/nous"), opened)
        assertEquals("ABCD-1234", providers.state.value.activeOAuth?.session?.userCode)

        settingsEventually("nous sign-in followed until it settles") {
            providers.state.value.oauthProviders?.value?.first { it.id == "nous" }?.status?.loggedIn == true
        }
        assertNull(providers.state.value.activeOAuth)
        assertEquals("Signed in to Nous Portal.", providers.state.value.notice)
        assertEquals(true, providers.nousFreeTier)

        val signedIn = providers.state.value.oauthProviders?.value?.first { it.id == "nous" }!!
        providers.requestDisconnectOAuth(signedIn)
        assertEquals("nous", providers.state.value.pendingOAuthDisconnect?.id)
        assertTrue("nothing is disconnected before the user confirms", fake.calls("oauthDisconnect").isEmpty())
        // Cancel writes nothing.
        providers.cancelDisconnectOAuth()
        assertNull(providers.state.value.pendingOAuthDisconnect)
        assertTrue(fake.calls("oauthDisconnect").isEmpty())

        providers.requestDisconnectOAuth(signedIn)
        val pending = providers.state.value.pendingOAuthDisconnect!!
        providers.cancelDisconnectOAuth() // the dialog clears it as it closes
        assertTrue(providers.confirmDisconnectOAuth(pending))
        assertEquals(listOf("oauthDisconnect g1/default nous"), fake.calls("oauthDisconnect"))
        assertEquals(false, providers.state.value.oauthProviders?.value?.first { it.id == "nous" }?.status?.loggedIn)
    }

    /** Decision 1: a CLI-managed provider is never disconnected from the app; the command is shown. */
    @Test
    fun cliManagedDisconnectShowsTheCommandInsteadOfCallingTheGateway() = settingsWithModel(directory) { fake, model ->
        val providers = model.settings.providers
        model.settings.selectScope(ProfileScope("g1", "default"))
        providers.loadProviders(force = true)
        val external = providers.state.value.oauthProviders?.value?.first { it.id == "anthropic" }!!
        assertFalse(external.disconnectable)

        providers.requestDisconnectOAuth(external)
        assertNull("no confirmation for a disconnect the app can't make", providers.state.value.pendingOAuthDisconnect)
        val manual = providers.state.value.manualOAuthDisconnect!!
        assertEquals("claude logout", manual.command)
        assertEquals("Disconnect via Claude CLI", manual.hint)

        // Even a confirm call routed by mistake does not reach the gateway.
        assertFalse(providers.confirmDisconnectOAuth(external))
        providers.dismissManualDisconnect()
        assertNull(providers.state.value.manualOAuthDisconnect)
        assertTrue(fake.calls("oauthDisconnect").isEmpty())
    }

    @Test
    fun envSecretsStayTransientNeverPersistedAndStaleScopeLoadIsDropped() = settingsWithModel(directory) { fake, model ->
        val settings = model.settings
        val providers = settings.providers
        settings.selectScope(ProfileScope("g1", "default"))
        settings.openPane(SettingsPaneId.Keys)
        providers.loadKeys(force = true)

        // A masked preview is refused.
        assertFalse(providers.saveEnvVar("OPENAI_API_KEY", "«redacted:sk-s...9999»"))
        assertNotNull(providers.state.value.error)

        // The revealed value lives only in memory: not on disk (the gateway registry), not in toString().
        providers.revealEnvSecret("OPENAI_API_KEY")
        assertEquals("sk-seed-openai-secret-9999", providers.state.value.revealedSecrets["OPENAI_API_KEY"])
        val onDisk = directory.root.walkTopDown().filter { it.isFile }.map { it.readBytes().toString(Charsets.ISO_8859_1) }
        assertTrue(onDisk.none { it.contains("sk-seed-openai-secret-9999") })
        assertFalse(providers.state.value.toString().contains("sk-seed-openai-secret-9999"))

        // Leaving Keys clears revealed values.
        settings.openPane(SettingsPaneId.ConfigModel)
        assertTrue(providers.state.value.revealedSecrets.isEmpty())

        // A slow `default` read that lands after a switch to `work` is dropped.
        fake.envDelayMs = 120
        val first = model.chat.onModel { providers.loadKeys(force = true) }
        delay(15)
        fake.envDelayMs = 0
        settings.selectScope(ProfileScope("g1", "work"))
        first.join()
        assertNull(providers.state.value.envEntries)
        assertTrue(providers.state.value.revealedSecrets.isEmpty())

        providers.loadKeys(force = true)
        val openai = providers.state.value.envEntries?.value?.first()!!
        providers.requestDeleteEnvVar(openai)
        assertTrue("nothing is removed before the user confirms", fake.calls("envDelete").isEmpty())
        providers.cancelDeleteEnvVar()
        assertTrue(providers.confirmDeleteEnvVar(openai))
        // `work` is not a connected scope here, so the load above fell back to `default`.
        assertEquals(listOf("envDelete g1/default OPENAI_API_KEY"), fake.calls("envDelete"))
    }

    /** Android: a revealed value re-masks on its own after the reveal timeout. */
    @Test
    fun revealTimesOutAndReMasks() = settingsWithModel(directory) { _, model ->
        val providers = model.settings.providers
        providers.revealTimeoutMs = 60
        model.settings.selectScope(ProfileScope("g1", "default"))
        providers.loadKeys(force = true)

        providers.revealEnvSecret("OPENAI_API_KEY")
        assertEquals("sk-seed-openai-secret-9999", providers.state.value.revealedSecrets["OPENAI_API_KEY"])
        settingsEventually("the value re-masks", timeoutMs = 2_000) { providers.state.value.revealedSecrets.isEmpty() }

        // Hide re-masks at once, and a late timeout from an earlier reveal does not hide a new one early.
        providers.revealTimeoutMs = 10_000
        providers.revealEnvSecret("OPENAI_API_KEY")
        providers.hideEnvSecret("OPENAI_API_KEY")
        assertTrue(providers.state.value.revealedSecrets.isEmpty())
    }

    @Test
    fun customEndpointValidateUpsertActivateAndDeleteConfirmation() = settingsWithModel(directory) { fake, model ->
        val providers = model.settings.providers
        model.settings.selectScope(ProfileScope("g1", "default"))
        providers.loadProviders(force = true)

        val request = CustomEndpointUpsertRequest(
            id = "vllm-box", name = "Local vLLM", baseUrl = "http://127.0.0.1:8000/v1", model = "qwen3-32b",
            apiKey = "sk-custom-vllm-secret", apiMode = "chat_completions", contextLength = 32768uL,
            discoverModels = true, makeDefault = false, models = listOf("qwen3-32b"), modelDetails = emptyList(),
        )
        assertEquals(true, providers.validateCustomEndpoint(request)?.ok)
        assertTrue(providers.saveCustomEndpoint(request))
        assertTrue(providers.activateCustomEndpoint("vllm-box"))
        // (The Swift case also checks the Models pane's main model; that pane is Pass 2.)
        assertEquals("Activated custom:vllm-box (qwen3-32b).", providers.state.value.notice)
        assertTrue(fake.calls.none { it.contains("sk-custom-vllm-secret") })

        val endpoint = providers.state.value.customEndpoints?.value?.first { it.id == "vllm-box" }!!
        assertTrue(endpoint.isCurrent)
        providers.requestDeleteCustomEndpoint(endpoint)
        assertTrue("nothing is deleted before the user confirms", fake.calls("customEndpointDelete").isEmpty())
        providers.cancelDeleteCustomEndpoint()
        assertTrue(providers.confirmDeleteCustomEndpoint(endpoint))
        assertEquals(true, providers.state.value.customEndpoints?.value?.isEmpty())
    }

    @Test
    fun oauthEndsOnDeniedAndCancelNamesTheSessionProfile() = settingsWithModel(directory) { fake, model ->
        val providers = model.settings.providers
        model.settings.browser = ExternalBrowser { true }
        model.settings.selectScope(ProfileScope("g1", "default"))
        providers.loadProviders(force = true)
        val nous = providers.state.value.oauthProviders?.value?.first { it.id == "nous" }!!

        // `denied` ends the sign-in with a message instead of polling until the loop gives up.
        fake.oauthPollOutcome["nous"] = "denied"
        providers.startOAuthSignIn(nous, pollIntervalOverrideMs = 20)
        settingsEventually("denied sign-in ended") { providers.state.value.activeOAuth == null }
        assertEquals("Sign-in to Nous Portal did not finish: denied", providers.state.value.error)
        assertEquals(2, fake.calls("oauthPoll").size)
        assertNull(providers.state.value.notice)

        // Cancel names the profile the session started with; the fake refuses any other, as upstream does.
        fake.oauthPollOutcome.clear()
        providers.clearBanner()
        providers.startOAuthSignIn(nous, pollIntervalOverrideMs = 30_000)
        assertNotNull(providers.state.value.activeOAuth)
        providers.cancelActiveOAuth()
        assertEquals(listOf("oauthCancel g1/default sess-nous"), fake.calls("oauthCancel"))
        assertNull(providers.state.value.error)
        assertNull(providers.state.value.activeOAuth)
    }

    /** Android: the PKCE code leaves its draft on submit, on a failed submit, and on cancel. */
    @Test
    fun pkceCodeLeavesTheDraftOnSubmitAndCancel() = settingsWithModel(directory) { fake, model ->
        val providers = model.settings.providers
        model.settings.browser = ExternalBrowser { true }
        model.settings.selectScope(ProfileScope("g1", "default"))
        providers.loadProviders(force = true)
        val pkce = providers.state.value.oauthProviders?.value?.first { it.id == "claude-pkce" }!!

        providers.startOAuthSignIn(pkce, pollIntervalOverrideMs = 30_000)
        assertEquals("pkce", providers.state.value.activeOAuth?.session?.flow)
        providers.setPkceCode("bad")
        assertFalse(providers.submitPkceCode())
        assertEquals("", providers.state.value.pkceCode)
        assertEquals("Invalid code", providers.state.value.error)

        providers.setPkceCode("code-1")
        assertTrue(providers.submitPkceCode())
        assertEquals("", providers.state.value.pkceCode)
        assertNull(providers.state.value.activeOAuth)
        assertTrue(fake.calls.none { it.contains("code-1") })

        providers.startOAuthSignIn(pkce, pollIntervalOverrideMs = 30_000)
        providers.setPkceCode("code-2")
        providers.cancelActiveOAuth()
        assertEquals("", providers.state.value.pkceCode)
    }

    @Test
    fun customEndpointFormDefaultsToAutoDetectAndDropsTheKeyOnSubmit() = settingsWithModel(directory) { fake, model ->
        val providers = model.settings.providers
        model.settings.selectScope(ProfileScope("g1", "default"))
        providers.loadProviders(force = true)
        assertEquals("", providers.state.value.endpointDraft.apiMode)

        providers.updateEndpointDraft {
            it.copy(name = "Box", baseUrl = "https://llm.internal/v1", model = "m", apiKey = "sk-box-secret", apiMode = "codex_responses")
        }
        assertFalse("the draft never prints its key", providers.state.value.endpointDraft.toString().contains("sk-box-secret"))
        assertEquals(true, providers.validateCustomEndpoint(providers.state.value.endpointDraft.request)?.ok)
        assertTrue(providers.saveCustomEndpointDraft())
        assertEquals("codex_responses", providers.state.value.customEndpoints?.value?.first()?.apiMode)
        assertEquals(CustomEndpointDraft(), providers.state.value.endpointDraft)
        assertEquals(listOf(true), fake.upsertKeyPresence)

        // A failed save still drops the key from the draft (Owner Decision 3).
        fake.fail["customEndpointUpsert"] = HermesException.Rpc(500L, "boom")
        providers.updateEndpointDraft { it.copy(name = "Box", baseUrl = "https://llm.internal/v1", apiKey = "sk-box-secret") }
        assertFalse(providers.saveCustomEndpointDraft())
        assertEquals("", providers.state.value.endpointDraft.apiKey)
        assertEquals("Box", providers.state.value.endpointDraft.name)

        // Cancel drops the whole form.
        providers.updateEndpointDraft { it.copy(apiKey = "sk-box-secret") }
        providers.cancelEndpointDraft()
        assertEquals(CustomEndpointDraft(), providers.state.value.endpointDraft)
    }

    /**
     * Secret hygiene (ANDROID-PLAN A11 Accept): every Providers and Keys draft clears on all five
     * triggers: submit, cancel, leaving the pane, a scope switch, and closing Settings.
     */
    @Test
    fun secretDraftsClearOnSubmitCancelPaneLeaveScopeSwitchAndClose() = settingsWithModel(
        directory,
        profiles = mapOf("g1" to listOf("default", "work")),
    ) { _, model ->
        val settings = model.settings
        val providers = settings.providers
        fun fillDrafts() {
            providers.updateEndpointDraft { it.copy(name = "Box", apiKey = "sk-endpoint") }
            providers.setPkceCode("code-1")
            providers.toggleEditingEnv("OPENAI_API_KEY")
            providers.setEditingEnvValue("sk-env")
            providers.setCustomEnvKey("MY_TOKEN")
            providers.setCustomEnvValue("sk-custom")
        }
        fun assertCleared(what: String) {
            val p = providers.state.value
            assertEquals(what, CustomEndpointDraft(), p.endpointDraft)
            assertEquals(what, "", p.pkceCode)
            assertNull(what, p.editingEnvKey)
            assertEquals(what, "", p.editingEnvValue)
            assertEquals(what, "", p.customEnvKey)
            assertEquals(what, "", p.customEnvValue)
            assertFalse(what, p.holdsSecrets)
        }
        settings.selectScope(ProfileScope("g1", "default"))

        // 1. Scope switch.
        fillDrafts()
        settings.selectScope(ProfileScope("g1", "work"))
        assertCleared("scope switch")

        // 2. Leaving a pane: Providers keeps its own drafts, Keys' go; then leaving Providers clears the rest.
        fillDrafts()
        settings.openPane(SettingsPaneId.Providers)
        assertEquals("the Providers pane keeps its own drafts", "sk-endpoint", providers.state.value.endpointDraft.apiKey)
        assertEquals("leaving Keys clears its drafts", "", providers.state.value.editingEnvValue)
        settings.openPane(SettingsPaneId.ConfigModel)
        assertCleared("pane leave")

        // 3. Closing Settings.
        fillDrafts()
        settings.handleClosed()
        assertCleared("Settings closed")

        // 4. Cancel, per form.
        fillDrafts()
        providers.cancelEndpointDraft()
        providers.cancelActiveOAuth()
        providers.cancelEditingEnv()
        providers.cancelCustomEnv()
        assertCleared("cancel")

        // 5. Submit, per form: each secret leaves its draft as it is submitted.
        settings.selectScope(ProfileScope("g1", "default"))
        providers.loadKeys(force = true)
        val entry = providers.state.value.envEntries?.value?.first()!!
        fillDrafts()
        providers.toggleEditingEnv(entry.key) // closes the row opened by fillDrafts
        providers.toggleEditingEnv(entry.key)
        providers.setEditingEnvValue("sk-env")
        assertTrue(providers.submitEditingEnv(entry))
        assertTrue(providers.submitCustomEnv())
        providers.submitPkceCode()
        assertTrue(providers.saveCustomEndpointDraft())
        assertCleared("submit")
    }

    /** The selected gateway is not connected: a write fails instead of moving to g1. */
    @Test
    fun writesNeverFollowAScopeSwitch() = settingsWithModel(directory) { fake, model ->
        model.settings.selectScope(ProfileScope("gone", "default"))
        assertFalse(model.settings.providers.saveEnvVar("OPENAI_API_KEY", "sk-new"))
        assertNull(model.settings.providers.validateCustomEndpoint(
            CustomEndpointUpsertRequest(null, "x", "https://x/v1", "m", "sk-x", "", null, true, false, emptyList(), emptyList()),
        ))
        assertEquals("gone", model.settings.scope?.gatewayId)
        assertTrue(fake.calls("envSet").isEmpty())
        assertTrue(fake.calls("customEndpointValidate").isEmpty())
    }
}
