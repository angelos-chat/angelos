package tech.route.angelos.android.model

import tech.route.angelos.android.core.CommandEntry
import tech.route.angelos.android.core.CreateSessionOptions
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.ModelOptions
import tech.route.angelos.android.core.ModelProvider
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.MutationOutcome
import tech.route.angelos.android.core.PendingSubmission
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.PromptAttachment
import tech.route.angelos.android.core.SessionEvent
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SessionSummary
import tech.route.angelos.android.core.SubmitReceipt
import tech.route.angelos.android.core.TranscriptMessage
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
 * The composer's controls as macOS `PromptInputBar.swift` has them: the model picker (model,
 * reasoning, fast, the guarded-model confirmation, `/model`), the approval mode, the profile of a
 * new chat, Steer, and the queue behind a running turn.
 */
class ComposerParityTests {
    @get:Rule
    val directory = TemporaryFolder()

    // MARK: - Model picker (`ModelPill`, `ModelPickerView`)

    @Test
    fun pickerListsTheGatewaysModelsAndSetsModelEffortAndFastThroughTheClient() = withModel { gateway, model ->
        val session = open(model, "s1")
        val chat = model.chat
        chat.openModelPicker(session).join()
        assertEquals(listOf("modelOptions g1 s1 default"), gateway.calls("modelOptions"))
        val picker = requireNotNull(chat.modelPicker.value)
        assertEquals(session.ref, picker.ref)
        assertFalse(picker.loading)
        assertNull(picker.loadError)
        val options = requireNotNull(chat.modelOptions.value["g1"])
        assertEquals(listOf("anthropic", "openai", "locked"), options.providers.map { it.slug })

        // Grouped by provider as macOS lists them; a search keeps the providers with a match.
        assertEquals(
            listOf("anthropic" to listOf("claude-opus"), "openai" to listOf("o3-pro")),
            options.matching("O").map { (provider, models) -> provider.slug to models },
        )
        assertEquals(3, options.matching("").size)

        chat.chooseModel(session, "claude-opus", "anthropic").join()
        assertEquals(listOf("setModel s1 claude-opus anthropic confirmed=false"), gateway.calls("setModel"))
        assertEquals("claude-opus", session.marks.value.info.model)
        assertEquals("anthropic", session.marks.value.info.provider)
        assertNull("an applied model closes the picker", chat.modelPicker.value)

        chat.openModelPicker(session).join()
        chat.chooseReasoning(session, "high").join()
        assertEquals(listOf("setReasoning s1 high"), gateway.calls("setReasoning"))
        assertEquals("high", session.marks.value.info.reasoningEffort)
        chat.chooseFast(session, true).join()
        assertEquals(listOf("setFast s1 true"), gateway.calls("setFast"))
        assertEquals(true, session.marks.value.info.fast)
        assertEquals("effort and fast leave the picker open", session.ref, chat.modelPicker.value?.ref)

        // A refused change shows on the sheet, not as the app-wide error.
        gateway.fail["setFast"] = HermesException.Refused("session_busy", "busy")
        chat.chooseFast(session, false).join()
        assertEquals("The session is busy with a turn. Try again when it finishes.", chat.modelPicker.value?.error)
        assertNull(chat.lastError.value)
        assertEquals(true, session.marks.value.info.fast)

        // Session info from the gateway refreshes what the pill shows.
        gateway.emit(session.ref, SessionEvent.Info(emptySessionInfo.copy(model = "gpt-5", reasoningEffort = "low")))
        eventually { session.marks.value.info.model == "gpt-5" }
        assertEquals("low", session.marks.value.info.reasoningEffort)
    }

    @Test
    fun aFailedModelListShowsOnTheSheet() = withModel { gateway, model ->
        val session = open(model, "s1")
        gateway.fail["modelOptions"] = HermesException.Unavailable("model.options is not served")
        model.chat.openModelPicker(session).join()
        val picker = requireNotNull(model.chat.modelPicker.value)
        assertFalse(picker.loading)
        assertEquals("model.options is not served", picker.loadError)
        assertNull("the sheet shows it, the banner does not", model.chat.lastError.value)

        gateway.fail.remove("modelOptions")
        gateway.fail["setModel"] = HermesException.Rpc(-32000, "no such model")
        model.chat.openModelPicker(session).join()
        model.chat.chooseModel(session, "claude-opus", "anthropic").join()
        assertEquals("Gateway error -32000: no such model", model.chat.modelPicker.value?.error)
        assertEquals(session.ref, model.chat.modelPicker.value?.ref)
    }

    @Test
    fun aGuardedModelAsksFirstAndCancellingSendsNothing() = withModel { gateway, model ->
        val session = open(model, "s1")
        val chat = model.chat
        chat.openModelPicker(session).join()
        chat.chooseModel(session, "o3-pro", "openai").join()
        val asked = requireNotNull(chat.modelConfirmation.value)
        assertEquals(ModelConfirmation(session.ref, "o3-pro", "openai", "o3-pro costs $150 per million tokens."), asked)
        assertNull("the alert replaces the picker", chat.modelPicker.value)
        assertEquals(null, session.marks.value.info.model)

        chat.dismissModelConfirmation()
        assertNull(chat.modelConfirmation.value)
        delay(20)
        assertEquals(listOf("setModel s1 o3-pro openai confirmed=false"), gateway.calls("setModel"))
        assertEquals(null, session.marks.value.info.model)

        chat.chooseModel(session, "o3-pro", "openai").join()
        chat.confirmModelSwitch(requireNotNull(chat.modelConfirmation.value)).join()
        assertEquals("setModel s1 o3-pro openai confirmed=true", gateway.calls("setModel").last())
        assertNull(chat.modelConfirmation.value)
        assertEquals("o3-pro", session.marks.value.info.model)

        // The gateway can ask in an event too (`model.confirmation_required`).
        gateway.emit(session.ref, SessionEvent.ModelConfirmationRequired("o3-pro", "openai", null))
        eventually { chat.modelConfirmation.value != null }
        assertEquals("Switch to o3-pro?", chat.modelConfirmation.value?.message)
    }

    @Test
    fun slashModelOpensTheSamePicker() = withModel { gateway, model ->
        val session = open(model, "s1")
        submit(model, session, "/model")
        eventually { model.chat.modelPicker.value?.loading == false }
        assertEquals(session.ref, model.chat.modelPicker.value?.ref)
        assertEquals(listOf("modelOptions g1 s1 default"), gateway.calls("modelOptions"))
        assertTrue("nothing about it in the chat", notices(session).none { it.contains("/model") })
        assertEquals("", session.draft.value)
        assertEquals(listOf<String>(), gateway.calls("slashExec"))
        // macOS points at the composer's profile menu; a chat with messages keeps its profile here.
        submit(model, session, "/profile")
        assertEquals("This chat stays in the “default” profile. Start a new chat to choose another.", notices(session).last())
    }

    // MARK: - New chat: profile and draft model (`DraftModelPill`, `profileMenu`)

    @Test
    fun aNewChatTakesItsProfileAndPicksBeforeTheFirstMessageThenLocksIt() = withModel { gateway, model ->
        eventually { model.stateFor("g1") == ConnectionState.Connected && model.chat.recent.value["g1"]?.rawGroups?.isNotEmpty() == true }
        val chat = model.chat
        assertEquals(listOf("default", "work"), chat.newChatProfiles("g1").map { it.name })
        chat.newSession("g1", profile = "default", cwd = "/srv/api", select = true).join()
        val first = requireNotNull(chat.selected.value)
        assertTrue(first.isLocalDraft)
        assertTrue(gateway.calls("createSession").isEmpty())
        eventually { first.transcript.value.newChat }

        // Picks on a local draft stay local (no session.create yet).
        chat.openModelPicker(first).join()
        assertEquals("modelOptions g1 - default", gateway.calls("modelOptions").last())
        chat.chooseModel(first, "claude-opus", "anthropic").join()
        chat.chooseReasoning(first, "high").join()
        chat.chooseFast(first, true).join()
        chat.editDraft(first, "Plan the release").join()

        // Switching profile on a local draft updates it in place with zero createSession calls.
        chat.chooseNewChatProfile(first, "work").join()
        assertTrue(gateway.calls("createSession").isEmpty())
        assertEquals(first, chat.selected.value)
        assertEquals("work", first.profile)
        assertEquals("the draft stays intact", "Plan the release", first.draft.value)
        assertTrue(first.transcript.value.newChat)

        // The first message creates the session with all stored picks and locks the profile.
        chat.send(first).join()
        eventually { gateway.submitted.isNotEmpty() }
        assertEquals(
            listOf("createSession g1 work model=claude-opus provider=anthropic reasoning=high fast=true cwd=/srv/api"),
            gateway.calls("createSession"),
        )
        assertEquals(SessionRef("g1", "new1"), first.ref)
        assertFalse(first.isLocalDraft)
        assertEquals(SessionRef("g1", "new1") to "Plan the release", gateway.submitted.single())
        eventually { !first.transcript.value.newChat }
        chat.chooseNewChatProfile(first, "default").join()
        assertEquals(1, gateway.calls("createSession").size)
        assertEquals("work", first.profile)
    }

    @Test
    fun aChatOpenedFromTheListIsNotANewChat() = withModel { gateway, model ->
        val session = open(model, "s1")
        assertFalse(session.transcript.value.newChat)
        model.chat.chooseNewChatProfile(session, "work").join()
        assertTrue(gateway.calls("createSession").isEmpty())
    }

    // MARK: - Approval mode (`ApprovalModePill`)

    @Test
    fun approvalModeChangesAndOffAsksFirst() = withModel { gateway, model ->
        val session = open(model, "s1")
        val chat = model.chat
        assertEquals("manual", approvalModeOf(session.marks.value.info))
        assertEquals(listOf("manual", "smart", "off"), APPROVAL_MODES)

        chat.chooseApprovalMode(session, "smart").join()
        assertEquals(listOf("setApprovalMode s1 smart"), gateway.calls("setApprovalMode"))
        assertEquals("smart", approvalModeOf(session.marks.value.info))

        chat.chooseApprovalMode(session, "off").join()
        assertEquals(ApprovalModeChange(session.ref, "off"), chat.approvalModeConfirmation.value)
        assertEquals("nothing is sent before the yes", 1, gateway.calls("setApprovalMode").size)
        chat.dismissApprovalModeConfirmation()
        assertNull(chat.approvalModeConfirmation.value)
        assertEquals("smart", approvalModeOf(session.marks.value.info))

        chat.chooseApprovalMode(session, "off").join()
        chat.confirmApprovalMode(requireNotNull(chat.approvalModeConfirmation.value)).join()
        assertEquals("setApprovalMode s1 off", gateway.calls("setApprovalMode").last())
        assertNull(chat.approvalModeConfirmation.value)
        assertEquals("off", approvalModeOf(session.marks.value.info))

        // Leaving "off" needs no confirmation.
        chat.chooseApprovalMode(session, "manual").join()
        assertEquals("setApprovalMode s1 manual", gateway.calls("setApprovalMode").last())
        // `yolo` stands for "off" when the gateway names no mode.
        assertEquals("off", approvalModeOf(emptySessionInfo.copy(yolo = true)))
    }

    // MARK: - Steer and the queue (`PromptInputBar.swift:144-177`, `QueuePanel`)

    @Test
    fun steerSendsTheDraftIntoTheRunningTurn() = withModel { gateway, model ->
        val session = open(model, "s1")
        val chat = model.chat
        gateway.emit(session.ref, SessionEvent.MessageStart("turn"))
        eventually { session.marks.value.isRunning }
        chat.editDraft(session, "  use the cache  ").join()
        chat.steerDraft(session).join()
        assertEquals(listOf("steer s1 use the cache"), gateway.calls("steer"))
        assertEquals("", session.draft.value)
        assertEquals("Steering: use the cache", notices(session).last())
        assertTrue("a steer is not a prompt", gateway.submitted.isEmpty())

        // A turn that does not take it gives the words back to queue instead.
        gateway.steerStatus = "rejected"
        chat.editDraft(session, "try the other branch").join()
        chat.steerDraft(session).join()
        assertEquals("The turn did not take the steer.", notices(session).last())
        assertEquals("try the other branch", session.draft.value)

        // Nothing to steer without a running turn.
        gateway.emit(session.ref, SessionEvent.MessageComplete(null, "complete", null, null, null, null, null))
        eventually { !session.marks.value.isRunning }
        chat.steerDraft(session).join()
        assertEquals(2, gateway.calls("steer").size)
    }

    @Test
    fun aSendDuringATurnIsQueuedAndItsBubbleWaitsForItsTurn() = withModel { gateway, model ->
        val session = open(model, "s1")
        val chat = model.chat
        gateway.emit(session.ref, SessionEvent.MessageStart("turn"))
        eventually { session.marks.value.isRunning }
        gateway.receipt = SubmitReceipt("a1", "queued", "sub", 1)
        chat.editDraft(session, "next step").join()
        chat.send(session).join()
        assertEquals(listOf(session.ref to "next step"), gateway.submitted)
        assertEquals("", session.draft.value)
        assertEquals("Queued — runs after the current turn.", notices(session).last())
        assertFalse("its bubble waits: the running reply comes first", userMessages(session).contains("next step"))
        assertFalse("a queued prompt does not hold the composer", session.transcript.value.sending)

        gateway.emit(session.ref, SessionEvent.QueueUpdated(listOf(
            PendingSubmission("a0", "started", "first", null, emptyList()),
            PendingSubmission("a1", "queued", "next step", null, listOf("steer", "replace")),
        )))
        eventually { session.transcript.value.queued.isNotEmpty() }
        assertEquals(listOf("a1"), session.transcript.value.queued.map { it.admissionId })

        gateway.emit(session.ref, SessionEvent.MessageComplete("done", "complete", null, null, null, null, null))
        gateway.emit(session.ref, SessionEvent.QueueUpdated(listOf(PendingSubmission("a1", "started", "next step", null, emptyList()))))
        eventually { userMessages(session).lastOrNull() == "next step" }
        assertTrue(session.transcript.value.queued.isEmpty())
        val rows = session.transcript.value.entries
        assertTrue("the bubble follows the reply it waited for",
            rows.indexOfLast { it is ChatMessage && it.role == ChatMessage.Role.Assistant } <
                rows.indexOfLast { it is ChatMessage && it.role == ChatMessage.Role.User })
    }

    @Test
    fun aQueuedPromptCanBeSteeredInEditedOrRemoved() = withModel { gateway, model ->
        val session = open(model, "s1")
        val chat = model.chat
        gateway.emit(session.ref, SessionEvent.MessageStart("turn"))
        eventually { session.marks.value.isRunning }
        for ((id, text) in listOf("a1" to "check the logs", "a2" to "then deploy")) {
            gateway.receipt = SubmitReceipt(id, "queued", "sub", 1)
            chat.editDraft(session, text).join()
            chat.send(session).join()
        }
        gateway.emit(session.ref, SessionEvent.QueueUpdated(listOf(
            PendingSubmission("a0", "started", "first", null, emptyList()),
            PendingSubmission("a1", "queued", "check the logs", null, listOf("steer", "replace")),
            PendingSubmission("a2", "queued", "then deploy", null, listOf("replace")),
        )))
        eventually { session.transcript.value.queued.size == 2 }

        chat.steerQueued(session, "a1").join()
        assertEquals(listOf("steerQueued s1 a1"), gateway.calls("steerQueued"))
        assertEquals("Steering: check the logs", notices(session).last())

        chat.editQueued(session, "a2", "then deploy to staging").join()
        assertEquals(listOf("replaceQueued s1 a2 then deploy to staging"), gateway.calls("replaceQueued"))
        assertEquals("then deploy to staging", session.transcript.value.queued.last { it.admissionId == "a2" }.text)

        chat.removeQueued(session, "a2").join()
        assertEquals(listOf("cancelQueued s1 a2"), gateway.calls("cancelQueued"))
        assertTrue(session.transcript.value.queued.none { it.admissionId == "a2" })

        // Neither ever shows as a sent message.
        gateway.emit(session.ref, SessionEvent.QueueUpdated(listOf(PendingSubmission("a0", "started", "first", null, emptyList()))))
        gateway.emit(session.ref, SessionEvent.MessageComplete("done", "complete", null, null, null, null, null))
        eventually { !session.marks.value.isRunning }
        assertEquals(listOf("History"), userMessages(session))

        // A failure says so and keeps the row.
        gateway.emit(session.ref, SessionEvent.QueueUpdated(listOf(
            PendingSubmission("a0", "started", "first", null, emptyList()),
            PendingSubmission("a3", "queued", "later", null, emptyList()),
        )))
        eventually { session.transcript.value.queued.size == 1 }
        gateway.fail["cancelQueued"] = HermesException.Refused("not_found", "gone")
        chat.removeQueued(session, "a3").join()
        assertEquals("The gateway no longer has this session.", chat.lastError.value)
        assertEquals(listOf("a3"), session.transcript.value.queued.map { it.admissionId })
    }

    // MARK: - Harness

    private suspend fun open(model: AppModel, sessionId: String): ChatSession {
        eventually { model.stateFor("g1") == ConnectionState.Connected }
        model.chat.openSession("g1", sessionId, "default").join()
        val ref = SessionRef("g1", sessionId)
        eventually { model.chat.sessions.value[ref]?.transcript?.value?.loading == false }
        return model.chat.sessions.value.getValue(ref)
    }

    private suspend fun submit(model: AppModel, session: ChatSession, text: String) {
        model.chat.editDraft(session, text).join()
        model.chat.send(session).join()
    }

    private fun notices(session: ChatSession): List<String> =
        session.transcript.value.entries.filterIsInstance<Notice>().map { it.text }

    private fun userMessages(session: ChatSession): List<String> =
        session.transcript.value.entries.filterIsInstance<ChatMessage>()
            .filter { it.role == ChatMessage.Role.User }.map { it.text }

    private suspend fun eventually(condition: () -> Boolean) {
        repeat(400) {
            if (condition()) return
            delay(5)
        }
        assertTrue("Condition was not met before timeout", condition())
    }

    private fun withModel(block: suspend (ComposerGateway, AppModel) -> Unit) {
        Executors.newSingleThreadExecutor().asCoroutineDispatcher().use { dispatcher ->
            runBlocking(dispatcher) {
                val manager = MultiGatewayManager(directory.root.absolutePath)
                manager.addGateway(remoteGateway("g1", "ws://127.0.0.1:1/api/ws").copy(name = "G1"))
                val core = HermesClient(manager)
                val gateway = ComposerGateway(core)
                val model = AppModel(manager, gateway, mainDispatcher = dispatcher, ioDispatcher = dispatcher)
                try {
                    withTimeout(10_000) { block(gateway, model) }
                } finally {
                    model.close()
                    core.close()
                    manager.close()
                }
            }
        }
    }

    /** Records each call as `FakeGatewayClient` does on macOS. */
    class ComposerGateway(core: HermesClientInterface) : HermesClientInterface by core {
        private lateinit var listener: GatewayListener
        val callLog = mutableListOf<String>()
        val submitted = mutableListOf<Pair<SessionRef, String>>()
        val fail = mutableMapOf<String, Exception>()
        var steerStatus = "queued"
        var receipt = SubmitReceipt("admission", "started", "submission", 1)
        private var created = 0

        fun calls(prefix: String): List<String> = callLog.filter { it == prefix || it.startsWith("$prefix ") }

        private fun record(call: String) {
            fail[call.substringBefore(' ')]?.let { throw it }
            callLog += call
        }

        fun emit(ref: SessionRef, event: SessionEvent) = listener.onSessionEvent(ref.gatewayId, ref.sessionId, event)

        override fun setListener(listener: GatewayListener) {
            this.listener = listener
        }

        override fun hasRestAccess(gatewayId: String): Boolean = true

        override suspend fun connect(gatewayId: String) = record("connect $gatewayId")

        override suspend fun closeSession(gatewayId: String, sessionId: String) = record("closeSession $sessionId")

        override suspend fun commandsCatalog(gatewayId: String, sessionId: String?, profile: String?): List<CommandEntry> =
            listOf(CommandEntry("/model", "Switch model", null, "hidden", null, null, emptyList(), true))

        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> = listOf(
            ProfileSessions(
                ProfileSummary("default", null, true, null, null),
                sessions = listOf(SessionSummary("s1", "default", "S1", 4u, null, 1u, false, null, null, "gui")),
                error = null,
            ),
            ProfileSessions(ProfileSummary("work", "Work", false, null, null), sessions = emptyList(), error = null),
        )

        override suspend fun createSession(gatewayId: String, profile: String?, options: CreateSessionOptions): SessionSnapshot {
            record(
                "createSession $gatewayId ${profile ?: "default"} model=${options.model ?: "-"} provider=${options.provider ?: "-"} " +
                    "reasoning=${options.reasoning ?: "-"} fast=${options.fast ?: "-"} cwd=${options.cwd ?: "-"}",
            )
            created++
            return snapshot("new$created", profile ?: "default")
        }

        override suspend fun resumeSession(gatewayId: String, sessionId: String, profile: String?, includeMessages: Boolean): SessionSnapshot {
            record("resumeSession $sessionId")
            val row = TranscriptMessage("user", "History", null, null, null, null, null, 1L, null)
            return snapshot(sessionId, profile ?: "default").copy(
                messages = listOf(row),
                messageCount = 1u,
                info = emptySessionInfo.copy(title = sessionId.uppercase()),
            )
        }

        override suspend fun submitPrompt(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            text: String,
            attachments: List<PromptAttachment>,
        ): SubmitReceipt {
            record("submitPrompt $sessionId $text")
            submitted += SessionRef(gatewayId, sessionId) to text
            return receipt
        }

        override suspend fun interrupt(gatewayId: String, sessionId: String, profile: String?) = record("interrupt $sessionId")

        override suspend fun steer(gatewayId: String, sessionId: String, profile: String?, text: String): String {
            record("steer $sessionId $text")
            return steerStatus
        }

        override suspend fun steerQueued(gatewayId: String, sessionId: String, profile: String?, admissionId: String) =
            record("steerQueued $sessionId $admissionId")

        override suspend fun cancelQueued(gatewayId: String, sessionId: String, profile: String?, admissionId: String) =
            record("cancelQueued $sessionId $admissionId")

        override suspend fun replaceQueued(gatewayId: String, sessionId: String, profile: String?, admissionId: String, text: String) =
            record("replaceQueued $sessionId $admissionId $text")

        override suspend fun modelOptions(gatewayId: String, sessionId: String?, profile: String?): ModelOptions {
            record("modelOptions $gatewayId ${sessionId ?: "-"} ${profile ?: "-"}")
            return ModelOptions(
                "gpt-5", "openai",
                listOf(
                    ModelProvider("anthropic", "Anthropic", listOf("claude-opus", "claude-haiku"), false, true, null),
                    ModelProvider("openai", "OpenAI", listOf("gpt-5", "o3-pro"), true, true, null),
                    ModelProvider("locked", "Locked", listOf("private-beta"), false, false, "Sign in to use these models."),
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

        private fun snapshot(id: String, profile: String) =
            SessionSnapshot(id, id, profile, false, 1, 1, 0u, emptyList(), emptyList(), emptySessionInfo)
    }
}
