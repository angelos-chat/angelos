package tech.route.angelos.android.model

import tech.route.angelos.android.core.CreateSessionOptions
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.ModelOptions
import tech.route.angelos.android.core.ModelProvider
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.MutationOutcome
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.SessionEvent
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SessionSummary
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.Executors
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/**
 * Settings ▸ Models & Keys ▸ "Hide Nous Research models": a device-local choice, off by default,
 * that keeps the one provider whose catalogue slug is `nous` (`ModelOptionProvider.slug`) out of the
 * model pickers. It never reaches the gateway: the active model, the gateway's config and the keys
 * stay as they are, and every other provider's models stay listed, whatever their names say.
 */
class HideNousModelsTest {
    @get:Rule
    val directory = TemporaryFolder()

    private val nous = ModelProvider("nous", "Nous Portal", listOf("hermes-4-70b", "hermes-4-405b"), true, true, null)

    /** A model whose name says "nous" under another provider: only the provider's slug counts. */
    private val openRouter = ModelProvider(
        "openrouter", "OpenRouter",
        listOf("nousresearch/hermes-3-llama-3.1-405b", "anthropic/claude-opus"), false, true, null,
    )

    /** A custom endpoint named like Nous Research, but not the `nous` provider. */
    private val lookalike = ModelProvider("nous-labs", "Nous Research", listOf("labs-1"), false, true, null)
    private val anthropic = ModelProvider("anthropic", "Anthropic", listOf("claude-opus", "claude-haiku"), false, true, null)

    private val options = ModelOptions("hermes-4-70b", "nous", listOf(nous, openRouter, lookalike, anthropic))

    // MARK: - What the pickers list

    @Test
    fun nothingIsHiddenUntilTheOwnerAsks() {
        assertEquals(listOf("nous", "openrouter", "nous-labs", "anthropic"), options.matching("").map { it.first.slug })
        assertEquals(listOf("nous", "openrouter", "nous-labs", "anthropic"), options.matching("", hideNous = false).map { it.first.slug })
    }

    @Test
    fun hidingDropsOnlyTheProviderWhoseSlugIsNousAndKeepsEveryOtherChoice() {
        val shown = options.matching("", hideNous = true)
        assertEquals(listOf("openrouter", "nous-labs", "anthropic"), shown.map { it.first.slug })
        // The other providers keep all of their models, the ones that say "nous" in a name included.
        assertEquals(
            listOf(
                listOf("nousresearch/hermes-3-llama-3.1-405b", "anthropic/claude-opus"),
                listOf("labs-1"),
                listOf("claude-opus", "claude-haiku"),
            ),
            shown.map { it.second },
        )
        assertEquals(NOUS_PROVIDER_SLUG, "nous")
    }

    @Test
    fun theBotEditorsSuggestionsFollowTheSameRule() {
        assertEquals(
            listOf(
                "hermes-4-70b", "hermes-4-405b", "nousresearch/hermes-3-llama-3.1-405b", "anthropic/claude-opus",
                "labs-1", "claude-opus", "claude-haiku",
            ),
            options.modelNames(hideNous = false),
        )
        assertEquals(
            listOf("nousresearch/hermes-3-llama-3.1-405b", "anthropic/claude-opus", "labs-1", "claude-opus", "claude-haiku"),
            options.modelNames(hideNous = true),
        )
        // The same name offered by two providers is listed once, and survives while one of them is shown.
        val shared = ModelOptions(null, null, listOf(nous.copy(models = listOf("gpt-x")), anthropic.copy(models = listOf("gpt-x"))))
        assertEquals(listOf("gpt-x"), shared.modelNames(hideNous = false))
        assertEquals(listOf("gpt-x"), shared.modelNames(hideNous = true))
    }

    @Test
    fun aSearchNeverBringsAHiddenProvidersModelsBack() {
        assertEquals(
            listOf("nous" to listOf("hermes-4-70b", "hermes-4-405b"), "openrouter" to listOf("nousresearch/hermes-3-llama-3.1-405b")),
            options.matching("hermes").map { it.first.slug to it.second },
        )
        assertEquals(
            listOf("openrouter" to listOf("nousresearch/hermes-3-llama-3.1-405b")),
            options.matching("hermes", hideNous = true).map { it.first.slug to it.second },
        )
        assertTrue(options.matching("hermes-4", hideNous = true).isEmpty())
    }

    @Test
    fun theHiddenCountSaysHowMuchWasLeftOutSoAnEmptyPickerCanExplainItself() {
        assertEquals(2, options.hiddenNousModelCount())
        val onlyNous = ModelOptions("hermes-4-70b", "nous", listOf(nous))
        assertTrue("no choice remains", onlyNous.matching("", hideNous = true).isEmpty())
        assertEquals("but the picker can tell why", 2, onlyNous.hiddenNousModelCount())
        assertEquals(0, ModelOptions(null, null, listOf(openRouter, anthropic)).hiddenNousModelCount())
    }

    @Test
    fun theCurrentModelIsKnownToBeHiddenByItsProviderNotByItsName() {
        val info = emptySessionInfo.copy(model = "hermes-4-70b", provider = "nous")
        assertTrue(options.hidesCurrent(info, hideNous = true))
        assertFalse("showing Nous hides nothing", options.hidesCurrent(info, hideNous = false))

        val named = emptySessionInfo.copy(model = "nousresearch/hermes-3-llama-3.1-405b", provider = "openrouter")
        assertFalse(options.hidesCurrent(named, hideNous = true))
        // A session that has not reported a provider falls back on the gateway's current one.
        assertTrue(options.hidesCurrent(emptySessionInfo, hideNous = true))
        assertFalse(ModelOptions(null, "anthropic", listOf(anthropic)).hidesCurrent(emptySessionInfo, hideNous = true))
        assertFalse(null.hidesCurrent(emptySessionInfo, hideNous = true))
    }

    // MARK: - The choice itself

    @Test
    fun theChoiceIsOffByDefaultKeptOnTheDeviceAndFollowedByTheChat() = withModel { _, model, preferences ->
        assertFalse(preferences.hideNousModels.value)
        assertFalse(model.hideNousModels.value)
        assertFalse(model.chat.hideNousModels.value)

        model.setHideNousModels(true)
        assertTrue(preferences.hideNousModels.value)
        assertTrue(model.hideNousModels.value)
        assertTrue("the pickers read the same value", model.chat.hideNousModels.value)

        model.setHideNousModels(false)
        assertFalse(preferences.hideNousModels.value)
        assertFalse(model.chat.hideNousModels.value)
    }

    @Test
    fun hidingNeverTouchesTheActiveModelTheGatewayOrAnotherProvidersChoices() = withModel { gateway, model, _ ->
        val session = open(model, "s1")
        gateway.emit(session.ref, SessionEvent.Info(emptySessionInfo.copy(model = "hermes-4-70b", provider = "nous")))
        eventually { session.marks.value.info.model == "hermes-4-70b" }
        val before = gateway.callLog.toList()

        model.setHideNousModels(true)
        model.chat.openModelPicker(session).join()

        // The picker lists what is left; the model the chat runs on is the same one.
        val listed = requireNotNull(model.chat.modelOptions.value["g1"]).matching("", hideNous = model.hideNousModels.value)
        assertEquals(listOf("openrouter", "nous-labs", "anthropic"), listed.map { it.first.slug })
        assertEquals("hermes-4-70b", session.marks.value.info.model)
        assertEquals("nous", session.marks.value.info.provider)
        assertTrue("hiding is not a model switch", gateway.callLog.none { it.startsWith("setModel") })
        assertEquals(before + "modelOptions g1 s1 default", gateway.callLog.toList())

        // A choice from another provider still switches, and only then does the model change.
        model.chat.chooseModel(session, "claude-opus", "anthropic").join()
        assertEquals(listOf("setModel s1 claude-opus anthropic"), gateway.callLog.filter { it.startsWith("setModel") })
        assertEquals("claude-opus", session.marks.value.info.model)
        assertEquals("anthropic", session.marks.value.info.provider)
        assertNull(model.chat.modelPicker.value)
    }

    // MARK: - Harness

    private suspend fun open(model: AppModel, sessionId: String): ChatSession {
        eventually { model.stateFor("g1") == ConnectionState.Connected }
        model.chat.openSession("g1", sessionId, "default").join()
        val ref = SessionRef("g1", sessionId)
        eventually { model.chat.sessions.value[ref]?.transcript?.value?.loading == false }
        return model.chat.sessions.value.getValue(ref)
    }

    private suspend fun eventually(condition: () -> Boolean) {
        repeat(400) {
            if (condition()) return
            delay(5)
        }
        assertTrue("Condition was not met before timeout", condition())
    }

    private fun withModel(block: suspend (ModelGateway, AppModel, InMemoryPreferences) -> Unit) {
        Executors.newSingleThreadExecutor().asCoroutineDispatcher().use { dispatcher ->
            runBlocking(dispatcher) {
                val manager = MultiGatewayManager(directory.root.absolutePath)
                manager.addGateway(remoteGateway("g1", "ws://127.0.0.1:1/api/ws"))
                val core = HermesClient(manager)
                val gateway = ModelGateway(core, options)
                val preferences = InMemoryPreferences()
                val model = AppModel(
                    manager, gateway, preferences = preferences, mainDispatcher = dispatcher, ioDispatcher = dispatcher,
                )
                try {
                    withTimeout(10_000) { block(gateway, model, preferences) }
                } finally {
                    model.close()
                    core.close()
                    manager.close()
                }
            }
        }
    }

    /** Records the calls a model switch makes; every other call goes to the real client. */
    private class ModelGateway(
        core: HermesClientInterface,
        private val options: ModelOptions,
    ) : HermesClientInterface by core {
        private lateinit var listener: GatewayListener
        val callLog = CopyOnWriteArrayList<String>()

        fun emit(ref: SessionRef, event: SessionEvent) = listener.onSessionEvent(ref.gatewayId, ref.sessionId, event)

        override fun setListener(listener: GatewayListener) {
            this.listener = listener
        }

        override fun hasRestAccess(gatewayId: String): Boolean = true

        override suspend fun connect(gatewayId: String) = Unit

        override suspend fun closeSession(gatewayId: String, sessionId: String) = Unit

        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> = listOf(
            ProfileSessions(
                ProfileSummary("default", null, true, null, null),
                sessions = listOf(SessionSummary("s1", "default", "S1", 4u, null, 1u, false, null, null, "gui")),
                error = null,
            ),
        )

        override suspend fun createSession(gatewayId: String, profile: String?, options: CreateSessionOptions): SessionSnapshot =
            snapshot("new1", profile ?: "default")

        override suspend fun resumeSession(gatewayId: String, sessionId: String, profile: String?, includeMessages: Boolean): SessionSnapshot =
            snapshot(sessionId, profile ?: "default")

        override suspend fun modelOptions(gatewayId: String, sessionId: String?, profile: String?): ModelOptions {
            callLog += "modelOptions $gatewayId ${sessionId ?: "-"} ${profile ?: "-"}"
            return options
        }

        override suspend fun setModel(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            model: String,
            provider: String?,
            confirmed: Boolean,
        ): MutationOutcome {
            callLog += "setModel $sessionId $model ${provider ?: "-"}"
            return MutationOutcome("applied", null, 2)
        }

        private fun snapshot(id: String, profile: String) =
            SessionSnapshot(id, id, profile, false, 1, 1, 0u, emptyList(), emptyList(), emptySessionInfo)
    }
}
