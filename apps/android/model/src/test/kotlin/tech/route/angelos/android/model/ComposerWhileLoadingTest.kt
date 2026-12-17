package tech.route.angelos.android.model

import tech.route.angelos.android.core.BotChatOpen
import tech.route.angelos.android.core.BotRoster
import tech.route.angelos.android.core.BotSession
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.ModelOptions
import tech.route.angelos.android.core.ModelProvider
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.MutationOutcome
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.PromptAttachment
import tech.route.angelos.android.core.RosterBot
import tech.route.angelos.android.core.SessionInfoUpdate
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SessionSummary
import tech.route.angelos.android.core.SubmitReceipt
import tech.route.angelos.android.core.TranscriptMessage
import java.util.concurrent.Executors
import kotlinx.coroutines.CompletableDeferred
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
 * §3o.C: while a chat's live history loads, the composer stays usable. Typing works; Send's place
 * shows the loading mark and nothing is sent; the model, effort and approval picks are held on the
 * device, shown at once, and applied (in the core's order) once the history is in, before Send
 * comes back. The fake holds the history read (`resumeGate`) and the bot open (`botOpenGate`).
 */
class ComposerWhileLoadingTest {
    @get:Rule
    val directory = TemporaryFolder()

    private val ref = SessionRef("g1", "s1")

    @Test
    fun typingWorksAndTheLoadingMarkStandsInSendsPlaceUntilTheHistoryIsIn() = withModel { gateway, model ->
        val session = openHeld(model, gateway)
        model.chat.editDraft(session, "Ship it").join()
        assertEquals("typing works during the load", "Ship it", session.draft.value)
        val loading = session.transcript.value
        assertTrue("the loading mark, not Send", loading.sendLoading(connected = true))
        assertFalse(loading.sendReady)
        model.chat.send(session).join()
        assertTrue("nothing is sent or queued", gateway.calls("submitPrompt").isEmpty())

        gateway.resumeGate!!.complete(Unit)
        eventually { session.transcript.value.historyReady }
        val live = session.transcript.value
        assertFalse("Send is back", live.sendLoading(connected = true))
        assertTrue(live.sendReady)
        model.chat.send(session).join()
        assertEquals(listOf("submitPrompt s1 Ship it"), gateway.calls("submitPrompt"))
    }

    @Test
    fun picksMadeDuringTheLoadShowAtOnceAndGoOnceTheHistoryIsInWithoutBeingOverwritten() = withModel { gateway, model ->
        gateway.resumeInfo = emptySessionInfo.copy(model = "gpt-5", provider = "openai", reasoningEffort = "medium", fast = false, approvalMode = "manual")
        val session = openHeld(model, gateway)
        model.chat.openModelPicker(session).join()
        model.chat.chooseModel(session, "claude-opus", "anthropic").join()
        assertNull("the pick closes the picker, as an applied one does", model.chat.modelPicker.value)
        model.chat.chooseReasoning(session, "high").join()
        model.chat.chooseFast(session, true).join()
        model.chat.chooseApprovalMode(session, "smart").join()
        val held = shown(session)
        assertEquals("claude-opus", held.model)
        assertEquals("anthropic", held.provider)
        assertEquals("high", held.reasoningEffort)
        assertEquals(true, held.fast)
        assertEquals("smart", approvalModeOf(held))
        assertTrue("no config.set before the history is in", settings(gateway).isEmpty())

        // The history lands saying gpt-5 / medium / manual: the picks stay on screen, Send waits.
        gateway.setModelGate = CompletableDeferred()
        gateway.resumeGate!!.complete(Unit)
        eventually { gateway.calls("setModel").isNotEmpty() }
        val landed = session.transcript.value
        assertTrue(landed.historyReady)
        assertEquals("gpt-5", session.marks.value.info.model)
        assertEquals("claude-opus", shown(session).model)
        assertEquals("high", shown(session).reasoningEffort)
        assertEquals("smart", approvalModeOf(shown(session)))
        assertFalse("Send waits for the picks", landed.sendReady)
        assertTrue(landed.sendLoading(connected = true))
        model.chat.send(session).join()
        assertTrue(gateway.calls("submitPrompt").isEmpty())

        gateway.setModelGate!!.complete(Unit)
        eventually { session.transcript.value.sendReady }
        assertEquals(
            "each pick once, after the history read, in the core's order",
            listOf(
                "resumeSession s1",
                "setModel s1 claude-opus anthropic confirmed=false",
                "setReasoning s1 high",
                "setFast s1 true",
                "setApprovalMode s1 smart",
            ),
            gateway.callLog.filter { it.startsWith("resumeSession") || it.startsWith("set") },
        )
        val info = session.marks.value.info
        assertEquals("claude-opus", info.model)
        assertEquals("high", info.reasoningEffort)
        assertEquals(true, info.fast)
        assertEquals("smart", approvalModeOf(info))
        assertFalse(session.transcript.value.sendLoading(connected = true))
    }

    @Test
    fun aPickUnderABotsPlaceholderGoesToTheChatTheGatewayNames() = withModel { gateway, model ->
        connect(model, gateway, listOf(profile("default"), botProfile("scout")))
        gateway.botOpenGate = CompletableDeferred()
        val opening = model.chat.launchOpenBotChat(bot(model, "scout"))
        eventually { model.chat.selected.value?.isBotPlaceholder == true }
        val placeholder = requireNotNull(model.chat.selected.value)
        assertTrue(placeholder.transcript.value.sendLoading(connected = true))
        model.chat.editDraft(placeholder, "Hi there").join()
        model.chat.openModelPicker(placeholder).join()
        assertEquals("the bot's own models: there is no chat yet", listOf("modelOptions g1 - scout"), gateway.calls("modelOptions"))
        model.chat.chooseModel(placeholder, "claude-opus", "anthropic").join()
        // "Never ask" still asks first; the yes is held.
        model.chat.chooseApprovalMode(placeholder, "off").join()
        val ask = requireNotNull(model.chat.approvalModeConfirmation.value)
        model.chat.confirmApprovalMode(ask).join()
        assertEquals("claude-opus", shown(placeholder).model)
        assertEquals("off", approvalModeOf(shown(placeholder)))
        assertTrue(settings(gateway).isEmpty())

        gateway.botOpenGate!!.complete(Unit)
        opening.join()
        val session = requireNotNull(model.chat.selected.value)
        assertEquals("botchat-scout", session.ref.sessionId)
        eventually { session.transcript.value.sendReady }
        assertEquals(
            listOf("setModel botchat-scout claude-opus anthropic confirmed=false", "setApprovalMode botchat-scout off"),
            settings(gateway),
        )
        assertEquals("claude-opus", session.marks.value.info.model)
        assertEquals("off", approvalModeOf(session.marks.value.info))
        assertEquals("what was typed moves too", "Hi there", session.draft.value)
    }

    @Test
    fun aCopyOfAnOlderChatHandsItsPicksToTheBotsNewerChat() = withModel(cache = InMemoryChatCacheStore()) { gateway, model ->
        connect(model, gateway, listOf(profile("default"), botProfile("scout", canonical = "chat-old")))
        gateway.botChats["g1/scout"] = "chat-new"
        val old = SessionRef("g1", "chat-old")
        model.chat.chatCache.saveTranscript(old, "scout") { "Bot Chat" to listOf(ChatMessage(ChatMessage.Role.User, "Saved")) }
        model.chat.chatCache.flush()?.join()
        gateway.botOpenGate = CompletableDeferred()
        val opening = model.chat.launchOpenBotChat(bot(model, "scout"))
        eventually { model.chat.selected.value?.transcript?.value?.cached == true }
        val copy = requireNotNull(model.chat.selected.value)
        assertEquals(old, copy.ref)
        model.chat.chooseReasoning(copy, "low").join()
        assertEquals("low", shown(copy).reasoningEffort)

        gateway.botOpenGate!!.complete(Unit)
        opening.join()
        val session = requireNotNull(model.chat.selected.value)
        assertEquals(SessionRef("g1", "chat-new"), session.ref)
        eventually { session.transcript.value.sendReady }
        assertEquals("the same bot, so the same profile: the pick follows", listOf("setReasoning chat-new low"), settings(gateway))
    }

    @Test
    fun picksNeverGoToAChatOfAnotherProfileAndWaitForRetry() = withModel { gateway, model ->
        connect(model, gateway, listOf(profile("default"), botProfile("scout", canonical = "s1")))
        gateway.botChats["g1/scout"] = "s1"
        // The bot's chat is open here under another profile: the tap shows the placeholder.
        model.chat.openSession("g1", "s1", "default").join()
        eventually { model.chat.sessions.value[ref]?.transcript?.value?.historyReady == true }
        gateway.botOpenGate = CompletableDeferred()
        val opening = model.chat.launchOpenBotChat(bot(model, "scout"))
        eventually { model.chat.selected.value?.isBotPlaceholder == true }
        val placeholder = requireNotNull(model.chat.selected.value)
        model.chat.chooseModel(placeholder, "claude-opus", "anthropic").join()
        gateway.botOpenGate!!.complete(Unit)
        opening.join()

        assertTrue("the profile guard: nothing went to the other profile's chat", settings(gateway).isEmpty())
        assertTrue(placeholder.transcript.value.loadError.orEmpty().contains("different profile"))
        assertEquals("kept for Retry", "claude-opus", shown(placeholder).model)
        assertFalse("a failed read keeps its unavailable Send", placeholder.transcript.value.sendLoading(connected = true))
        assertNull(model.chat.sessions.value[ref]?.transcript?.value?.heldPicks?.model)
    }

    @Test
    fun aFailedReadKeepsThePicksAndRetryAppliesThem() = withModel { gateway, model ->
        gateway.resumeFailure = HermesException.Rpc(500L, "boom")
        val session = openHeld(model, gateway)
        model.chat.chooseModel(session, "claude-opus", "anthropic").join()
        gateway.resumeGate!!.complete(Unit)
        eventually { session.transcript.value.loadError != null }
        val failed = session.transcript.value
        assertEquals("kept", "claude-opus", shown(session).model)
        assertFalse("a failed read: Send stays unavailable, not the loading mark", failed.sendLoading(connected = true))
        assertFalse(failed.sendReady)
        assertTrue(settings(gateway).isEmpty())
        // Picks may still change while it waits for Retry.
        model.chat.chooseReasoning(session, "high").join()
        assertTrue(settings(gateway).isEmpty())

        gateway.resumeFailure = null
        gateway.resumeGate = null
        model.chat.retry(session).join()
        eventually { session.transcript.value.sendReady }
        assertEquals(listOf("setModel s1 claude-opus anthropic confirmed=false", "setReasoning s1 high"), settings(gateway))
    }

    @Test
    fun aPickTheGatewayRefusesSaysSoAndThePillShowsTheGatewaysValueAgain() = withModel { gateway, model ->
        gateway.resumeInfo = emptySessionInfo.copy(model = "gpt-5", provider = "openai", reasoningEffort = "medium")
        gateway.fail["setReasoning"] = HermesException.Refused("session_busy", "busy")
        val session = openHeld(model, gateway)
        model.chat.chooseReasoning(session, "high").join()
        gateway.resumeGate!!.complete(Unit)
        eventually { session.transcript.value.sendReady }
        assertEquals(listOf("setReasoning s1 high"), settings(gateway))
        assertEquals("the picker's error", "The session is busy with a turn. Try again when it finishes.", model.chat.lastError.value)
        assertEquals("the gateway's value", "medium", shown(session).reasoningEffort)
    }

    @Test
    fun aGuardedModelPickedDuringTheLoadAsksAsThePickerDoes() = withModel { gateway, model ->
        gateway.resumeInfo = emptySessionInfo.copy(model = "gpt-5", provider = "openai")
        val session = openHeld(model, gateway)
        model.chat.chooseModel(session, "o3-pro", "openai").join()
        assertEquals("o3-pro", shown(session).model)
        gateway.resumeGate!!.complete(Unit)
        eventually { model.chat.modelConfirmation.value != null }
        eventually { session.transcript.value.sendReady }
        assertEquals("until the yes, the gateway's model", "gpt-5", shown(session).model)
        val ask = requireNotNull(model.chat.modelConfirmation.value)
        assertEquals(ModelConfirmation(session.ref, "o3-pro", "openai", "o3-pro costs $150 per million tokens."), ask)
        model.chat.confirmModelSwitch(ask).join()
        assertEquals(
            listOf("setModel s1 o3-pro openai confirmed=false", "setModel s1 o3-pro openai confirmed=true"),
            gateway.calls("setModel"),
        )
        assertEquals("o3-pro", shown(session).model)
    }

    @Test
    fun closingTheChatDropsItsPicks() = withModel { gateway, model ->
        val session = openHeld(model, gateway)
        model.chat.chooseModel(session, "claude-opus", "anthropic").join()
        model.chat.closeSession(ref)
        gateway.resumeGate!!.complete(Unit)
        delay(100)
        assertTrue(settings(gateway).isEmpty())
        assertNull(model.chat.sessions.value[ref])
    }

    @Test
    fun aLiveChatStillSendsItsPicksAtOnce() = withModel { gateway, model ->
        connect(model, gateway)
        model.chat.openSession("g1", "s1", "default").join()
        val session = requireNotNull(model.chat.sessions.value[ref])
        eventually { session.transcript.value.sendReady }
        model.chat.chooseReasoning(session, "high").join()
        assertEquals(listOf("setReasoning s1 high"), settings(gateway))
        assertTrue(heldPicksEmpty(session))
    }

    // MARK: - Helpers

    private fun shown(session: ChatSession): SessionInfoUpdate = session.transcript.value.shownInfo(session.marks.value.info)

    private fun heldPicksEmpty(session: ChatSession) = tech.route.angelos.android.core.heldPicksIsEmpty(session.transcript.value.heldPicks)

    private fun settings(gateway: LoadingGateway): List<String> = gateway.callLog.filter { it.startsWith("set") }

    /** Opens chat `s1` with its history read held, and returns it while it loads. */
    private suspend fun openHeld(model: AppModel, gateway: LoadingGateway): ChatSession {
        connect(model, gateway)
        gateway.resumeGate = CompletableDeferred()
        model.chat.openSession("g1", "s1", "default")
        eventually { model.chat.sessions.value[ref]?.transcript?.value?.loading == true }
        return requireNotNull(model.chat.sessions.value[ref])
    }

    private suspend fun connect(model: AppModel, gateway: LoadingGateway, roster: List<ProfileSummary>? = null) {
        if (roster != null) gateway.roster = BotRoster(profiles = roster, botModeProtocol = true, installId = null)
        model.addGateway(remoteGateway("g1", "ws://127.0.0.1:1/api/ws").copy(name = "G1", isActive = false))
        eventually { model.stateFor("g1") == ConnectionState.Connected }
        if (roster != null) eventually { model.chat.bots.value.rosters["g1"]?.value != null }
    }

    private fun bot(model: AppModel, name: String): RosterBot = requireNotNull(model.chat.bot("g1::$name"))

    private fun profile(name: String) = ProfileSummary(
        name = name, displayName = null, isDefault = name == "default", model = null, provider = null,
        description = null, path = null, hasAvatar = false, previousNames = emptyList(), canonicalSession = null,
        lastSession = null, botMeta = null, uiMetaJson = null, botMetaRevision = null,
    )

    private fun botProfile(name: String, canonical: String? = null) = profile(name).copy(
        canonicalSession = canonical?.let {
            BotSession(id = it, resolvedId = it, title = "Bot Chat", rootTitle = "Bot Chat", preview = null,
                lastActive = null, messageCount = 1u, liveMessageCount = 1u)
        },
        botMetaRevision = 0L,
    )

    private suspend fun eventually(timeoutMs: Long = 3_000L, condition: () -> Boolean) {
        repeat((timeoutMs / 10L).toInt()) {
            if (condition()) return
            delay(10)
        }
        assertTrue("Condition was not met within ${timeoutMs}ms", condition())
    }

    private fun withModel(
        cache: ChatCacheStore = NoChatCacheStore,
        block: suspend kotlinx.coroutines.CoroutineScope.(LoadingGateway, AppModel) -> Unit,
    ) {
        Executors.newSingleThreadExecutor().asCoroutineDispatcher().use { dispatcher ->
            runBlocking(dispatcher) {
                val manager = MultiGatewayManager(directory.newFolder().absolutePath)
                val core = HermesClient(manager)
                val gateway = LoadingGateway(core)
                val model = AppModel(manager, gateway, mainDispatcher = dispatcher, ioDispatcher = dispatcher, chatCacheStore = cache)
                try {
                    withTimeout(15_000) { block(gateway, model) }
                } finally {
                    model.close()
                    core.close()
                    manager.close()
                }
            }
        }
    }

    /**
     * The gateway's handlers as the session owner serves them: `session.resume` answers the
     * history with the session's own info, `config.set` changes one setting and answers its
     * mutation (a guarded model asks first), `bot.open` names the bot's chat.
     */
    class LoadingGateway(core: HermesClientInterface) : HermesClientInterface by core {
        private lateinit var listener: GatewayListener
        val callLog = mutableListOf<String>()
        val fail = mutableMapOf<String, Exception>()
        val botChats = mutableMapOf<String, String>()
        var roster: BotRoster? = null
        var resumeGate: CompletableDeferred<Unit>? = null
        var resumeFailure: Exception? = null
        var resumeInfo: SessionInfoUpdate = emptySessionInfo
        var botOpenGate: CompletableDeferred<Unit>? = null
        var setModelGate: CompletableDeferred<Unit>? = null

        fun calls(prefix: String): List<String> = callLog.filter { it == prefix || it.startsWith("$prefix ") }

        private fun record(call: String) {
            callLog += call
            fail[call.substringBefore(' ')]?.let { throw it }
        }

        override fun setListener(listener: GatewayListener) {
            this.listener = listener
        }

        override fun hasRestAccess(gatewayId: String): Boolean = true

        override suspend fun connect(gatewayId: String) = record("connect $gatewayId")

        override suspend fun closeSession(gatewayId: String, sessionId: String) = record("closeSession $sessionId")

        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> = listOf(
            ProfileSessions(
                ProfileSummary("default", null, true, null, null),
                sessions = listOf(SessionSummary("s1", "default", "S1", 4u, null, 1u, false, null, null, "gui")),
                error = null,
            ),
        )

        override suspend fun resumeSession(gatewayId: String, sessionId: String, profile: String?, includeMessages: Boolean): SessionSnapshot {
            record("resumeSession $sessionId")
            resumeGate?.await()
            resumeFailure?.let { throw it }
            val row = TranscriptMessage("user", "History", null, null, null, null, null, 1L, null)
            return snapshot(sessionId, profile ?: "default", listOf(row)).copy(info = resumeInfo.copy(title = "S1"))
        }

        override suspend fun submitPrompt(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            text: String,
            attachments: List<PromptAttachment>,
        ): SubmitReceipt {
            record("submitPrompt $sessionId $text")
            return SubmitReceipt("adm-1", "started", "sub-1", 1)
        }

        override suspend fun modelOptions(gatewayId: String, sessionId: String?, profile: String?): ModelOptions {
            record("modelOptions $gatewayId ${sessionId ?: "-"} ${profile ?: "-"}")
            return ModelOptions(
                "gpt-5", "openai",
                listOf(
                    ModelProvider("anthropic", "Anthropic", listOf("claude-opus"), false, true, null),
                    ModelProvider("openai", "OpenAI", listOf("gpt-5", "o3-pro"), true, true, null),
                ),
            )
        }

        override suspend fun setModel(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            model: String,
            provider: String?,
            confirmed: Boolean,
        ): MutationOutcome {
            record("setModel $sessionId $model ${provider ?: "-"} confirmed=$confirmed")
            setModelGate?.await()
            return if (model == "o3-pro" && !confirmed) {
                MutationOutcome("confirmation_required", "o3-pro costs $150 per million tokens.", null)
            } else {
                MutationOutcome("applied", null, 2)
            }
        }

        override suspend fun setReasoning(gatewayId: String, sessionId: String, profile: String?, effort: String): MutationOutcome {
            record("setReasoning $sessionId $effort")
            return MutationOutcome("applied", null, 3)
        }

        override suspend fun setFast(gatewayId: String, sessionId: String, profile: String?, enabled: Boolean) =
            record("setFast $sessionId $enabled")

        override suspend fun setApprovalMode(gatewayId: String, sessionId: String?, profile: String?, mode: String) =
            record("setApprovalMode ${sessionId ?: "-"} $mode")

        override suspend fun botRoster(gatewayId: String): BotRoster {
            record("botRoster $gatewayId")
            return roster ?: BotRoster(profiles = listOf(ProfileSummary("default", null, true, null, null)), botModeProtocol = true, installId = null)
        }

        override suspend fun botRuntimeProblem(gatewayId: String, profile: String): String? = null

        override suspend fun openBotChat(gatewayId: String, profile: String, canonicalSessionId: String?, create: Boolean): BotChatOpen? {
            record("openBotChat $gatewayId $profile pointer=${canonicalSessionId ?: "-"} create=$create")
            botOpenGate?.await()
            botChats["$gatewayId/$profile"]?.let { existing ->
                return BotChatOpen(existing, existing, created = false, titled = true, adopted = false, snapshot = null, messageCount = 2u)
            }
            if (!create) return null
            val id = "botchat-$profile"
            val made = snapshot(id, profile, emptyList()).copy(info = emptySessionInfo.copy(title = "Bot Chat"))
            return BotChatOpen(id, id, created = true, titled = true, adopted = false, snapshot = made, messageCount = 0u)
        }

        private fun snapshot(id: String, profile: String, messages: List<TranscriptMessage>) = SessionSnapshot(
            sessionId = id, storedSessionId = id, profile = profile, running = false, revision = 1L, executionGeneration = 1L,
            messageCount = messages.size.toUInt(), messages = messages, pending = emptyList(), info = emptySessionInfo,
        )
    }
}
