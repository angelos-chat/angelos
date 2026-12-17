package tech.route.angelos.android.model

import tech.route.angelos.android.core.CommandEntry
import tech.route.angelos.android.core.CompressOutcome
import tech.route.angelos.android.core.CreateSessionOptions
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.MutationOutcome
import tech.route.angelos.android.core.ProcessStopOutcome
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.PromptAttachment
import tech.route.angelos.android.core.RewindOutcome
import tech.route.angelos.android.core.SessionEditOutcome
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SessionSummary
import tech.route.angelos.android.core.SlashOutcome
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
 * The command palette (`HermesAppModelTests`, `WorkspaceModelTests`), typed slash commands
 * (`SlashCommandTests`) and the keyboard shortcuts' dispatcher, on [AppModel] with a fake gateway.
 */
class PaletteAndSlashTests {
    @get:Rule
    val directory = TemporaryFolder()

    // MARK: - Palette (`HermesAppModelTests.swift:151-161`)

    @Test
    fun testPaletteOffersSessionsGatewaysAndActions() = withModel(gatewayIds = listOf("g1", "g2")) { gateway, model ->
        eventually { model.chat.recent.value["g2"]?.rawGroups?.isNotEmpty() == true && model.chat.commands.value["g1"] != null }
        val items = model.palette.items()
        val actions = items.map { it.action }
        assertTrue(PaletteItem.Action.NewSession(null) in actions)
        assertTrue(PaletteItem.Action.SwitchGateway in actions)
        assertTrue("the unfocused gateway can be focused", PaletteItem.Action.FocusGateway("g2") in actions)
        assertFalse(PaletteItem.Action.FocusGateway("g1") in actions)
        assertEquals(listOf("focus-g2"), PaletteItem.filter(items, "focus g2").map { it.id })

        assertTrue(PaletteItem.Action.OpenSession(SessionRef("g1", "s1"), "default", "S1") in actions)
        assertFalse(PaletteItem.Action.OpenSession(SessionRef("g2", "s1"), "default", "S1") in actions)
        model.chat.setShowAllGateways(true).join()
        assertEquals(
            setOf("g1", "g2"),
            model.palette.items().mapNotNull { (it.action as? PaletteItem.Action.OpenSession)?.ref?.gatewayId }.toSet(),
        )
        assertEquals(listOf("open-g2-s1"), PaletteItem.filter(model.palette.items(), "s1 G2 default").map { it.id })
        assertTrue(PaletteItem.Action.InsertCommand("/usage") in actions)
        assertFalse("hidden commands are not offered", PaletteItem.Action.InsertCommand("/model") in actions)
        assertTrue(PaletteItem.Action.OpenCapabilities in actions)
        assertTrue(PaletteItem.Action.OpenCommandCenter in actions)
        assertEquals(PaletteItem.Action.OpenSettings, items.last().action)
        assertTrue("no session is open, so no session actions", PaletteItem.Action.DeleteSession !in actions)

        // Command Center left the bar for Settings ▸ Tools; the palette still opens it there.
        model.palette.perform(PaletteItem.Action.OpenCommandCenter)
        assertEquals(AppDestination.CommandCenter, model.palette.navigationRequest.value)
        assertEquals(listOf(AppDestination.Chats, AppDestination.Settings, AppDestination.CommandCenter), AppDestination.backStackTo(AppDestination.CommandCenter))
        model.palette.clearNavigationRequest()

        model.chat.presentCommandPalette()
        model.palette.perform(PaletteItem.Action.SwitchGateway)
        assertTrue(model.chat.gatewaySwitcherPresented.value)
        assertFalse("running a row closes the palette", model.chat.commandPalettePresented.value)

        model.palette.focusGateway("g2")
        eventually { model.activeGateway.value?.id == "g2" && !model.chat.showAllGateways }
        assertEquals(
            listOf("g2"),
            model.palette.items().mapNotNull { (it.action as? PaletteItem.Action.OpenSession)?.ref?.gatewayId },
        )
        assertFalse(model.chat.gatewaySwitcherPresented.value)
        assertTrue(gateway.calls("closeSession").isEmpty())
    }

    @Test
    fun testPaletteListsChatsWithOneGateway() = withModel { _, model ->
        eventually { model.chat.recent.value["g1"]?.rawGroups?.isNotEmpty() == true }
        assertEquals(
            listOf("g1"),
            model.palette.items().mapNotNull { (it.action as? PaletteItem.Action.OpenSession)?.ref?.gatewayId },
        )
    }

    // Android: the palette opens the one add-gateway screen, as the empty states and Settings do.
    @Test
    fun testPaletteOpensTheAddGatewayScreen() = withModel { _, model ->
        val palette = model.palette
        val items = palette.items("Add Gateway")
        assertEquals(listOf("add-gateway"), PaletteItem.filter(items, "add gateway p2p").map { it.id })
        assertEquals(listOf("add-gateway"), PaletteItem.filter(items, "gateway ssh").map { it.id })

        model.chat.presentCommandPalette()
        palette.perform(PaletteItem.Action.AddGateway)
        assertTrue(palette.addGatewayRequested.value)
        assertFalse("running a row closes the palette", model.chat.commandPalettePresented.value)
        assertNull("the screen opens over any destination", palette.navigationRequest.value)
        palette.clearAddGatewayRequest()
        assertFalse(palette.addGatewayRequested.value)
    }

    // MARK: - `WorkspaceModelTests.swift:230-251`

    @Test
    fun testDestructiveActionsWaitForConfirmation() = withModel { gateway, model ->
        val ref = open(model, "s1")
        val target = requireNotNull(model.chat.focusedTarget)
        assertEquals("S1", target.title)
        model.palette.perform(PaletteItem.Action.DeleteSession)
        val pending = requireNotNull(model.chat.pendingConfirmation.value)
        assertTrue(pending.isDestructive)
        assertEquals("Delete “S1”?", pending.heading)
        assertTrue("nothing is deleted before the user confirms", gateway.calls("deleteSession").isEmpty())
        model.palette.perform(PaletteItem.Action.CompressSession)
        model.palette.perform(PaletteItem.Action.UndoTurn)
        assertTrue(gateway.calls("compressSession").isEmpty() && gateway.calls("undoTurns").isEmpty())

        model.chat.requestConfirmation(PendingConfirmation.Action.DeleteSession(target))
        model.chat.confirm(requireNotNull(model.chat.pendingConfirmation.value))
        assertNull(model.chat.pendingConfirmation.value)
        assertEquals(listOf("deleteSession s1"), gateway.calls("deleteSession"))
        assertNull(model.chat.sessions.value[ref])
        assertNull("a deleted session's chat closes", model.chat.selected.value)
        assertEquals("Deleted “S1”.", model.chat.lastNotice.value)
    }

    // MARK: - `WorkspaceModelTests.swift:475-481`, on the confirmations the palette itself asks for

    @Test
    fun testReturnConfirmsOnlyNonDestructiveActions() = withModel { _, model ->
        open(model, "s1")
        fun asked(action: PaletteItem.Action): PendingConfirmation {
            model.chat.dismissConfirmation()
            model.palette.perform(action)
            return requireNotNull(model.chat.pendingConfirmation.value)
        }
        assertFalse(asked(PaletteItem.Action.DeleteSession).returnConfirms)
        assertFalse(asked(PaletteItem.Action.UndoTurn).returnConfirms)
        assertTrue(asked(PaletteItem.Action.CompressSession).returnConfirms)
        val scope = ProfileScope("g1", "default")
        assertFalse(PendingConfirmation(PendingConfirmation.Action.DeleteProject(scope, "p", "P")).returnConfirms)
    }

    // MARK: - `SlashCommandTests.swift`

    @Test
    fun testTheAppsOwnCommandsRunItsActionsNotSlashExec() = withModel { gateway, model ->
        val ref = open(model, "s1")
        val session = model.chat.sessions.value.getValue(ref)
        submit(model, session, "/undo 2")
        assertTrue("undoTurns s1 2" in gateway.callLog)
        submit(model, session, "/retry")
        assertTrue("the rewound turn's text goes again", ref to "the undone message" in gateway.submitted)
        submit(model, session, "/compact keep the plan")
        assertTrue("compressSession s1 focus=keep the plan" in gateway.callLog)
        submit(model, session, "/title New name")
        assertTrue("renameSession s1 New name" in gateway.callLog)
        submit(model, session, "/yolo")
        assertTrue("setApprovalMode off" in gateway.callLog)
        assertEquals("off", session.marks.value.info.approvalMode)
        submit(model, session, "/reasoning high")
        assertTrue("setReasoning high" in gateway.callLog)
        submit(model, session, "/reasoning loud")
        assertTrue(notices(session).last().startsWith("“loud” is not a reasoning level."))
        // `/model` opens the composer's model picker (`ComposerParityTests` covers the picker).
        submit(model, session, "/model")
        assertEquals(ref, model.chat.modelPicker.value?.ref)
        model.chat.dismissModelPicker()
        submit(model, session, "/clear")
        assertTrue("/clear is /new: opens a local draft", model.chat.selected.value?.isLocalDraft == true)
        assertTrue("draft opens without createSession", gateway.calls("createSession").isEmpty())
        assertEquals(listOf<String>(), gateway.calls("slashExec"))
        assertEquals("a command's text is not left in the composer", "", session.draft.value)
    }

    @Test
    fun testGatewayCommandsRunThereAndTheirAnswersAreActedOn() = withModel { gateway, model ->
        val ref = open(model, "s1")
        val session = model.chat.sessions.value.getValue(ref)
        submit(model, session, "/usage")
        assertEquals(listOf("slashExec /usage"), gateway.calls("slashExec"))
        // macOS shows `/usage` as its own report card; here it is the gateway's text as a notice.
        assertEquals("done", notices(session).last())

        // A skill comes back as a prompt for this client to send; the chat shows the invocation.
        gateway.slashOutcome = SlashOutcome("skill", null, "EXPANDED SKILL BODY", null, null, false, null, "/my-skill do it")
        submit(model, session, "/my-skill do it")
        assertTrue(ref to "EXPANDED SKILL BODY" in gateway.submitted)
        assertEquals("/my-skill do it", userMessages(session).last())

        // The gateway's hint for a command it will not run from a client is kept.
        gateway.fail["slashExec"] = HermesException.Refused("unsupported_command", "Run it in a terminal.")
        submit(model, session, "/tools")
        assertEquals("/tools can't run from this app. Run it in a terminal.", notices(session).last())
    }

    @Test
    fun testCommandsWithNoSurfaceHereSaySoAndSendNothing() = withModel { gateway, model ->
        val ref = open(model, "s1")
        val session = model.chat.sessions.value.getValue(ref)
        submit(model, session, "/toolsets")
        assertEquals("/toolsets is only available in the terminal interface.", notices(session).last())
        submit(model, session, "/skin")
        assertEquals("/skin isn't available in this app yet.", notices(session).last())
        submit(model, session, "/skills install x")
        assertTrue(notices(session).last().startsWith("/skills install is not available in this app."))
        assertEquals(listOf<String>(), gateway.calls("slashExec"))
        assertTrue(gateway.submitted.isEmpty())
    }

    // Android: the actions with no Swift case of their own in `SlashCommandTests`.
    @Test
    fun slashActionsForTheRailPaletteStopSteerQueueAndHelp() = withModel { gateway, model ->
        val ref = open(model, "s1")
        val session = model.chat.sessions.value.getValue(ref)
        submit(model, session, "/palette")
        assertTrue(model.chat.commandPalettePresented.value)
        model.chat.presentCommandPalette(false)
        submit(model, session, "/resume")
        assertTrue("/resume is the session picker: the palette", model.chat.commandPalettePresented.value)

        submit(model, session, "/agents")
        assertEquals(RailPane.Activity, model.chat.rail.railPreferences.value.railPane)
        assertTrue(model.chat.rail.railPreferences.value.inspectorVisible)
        submit(model, session, "/rollback")
        assertEquals(RailPane.Rollback, model.chat.rail.railPreferences.value.railPane)

        submit(model, session, "/help")
        assertTrue(notices(session).last().startsWith("Commands:\n"))
        assertTrue(notices(session).last().contains("/undo: "))

        submit(model, session, "/queue")
        assertEquals("0 prompts are queued.", notices(session).last())
        submit(model, session, "/steer")
        assertEquals("Usage: /steer <message>", notices(session).last())
        submit(model, session, "/steer look at the tests")
        assertEquals("with no turn running, the words go as the next prompt", ref to "look at the tests", gateway.submitted.last())
        submit(model, session, "/undo zero")
        assertEquals("Usage: /undo [N], where N is how many of your messages to remove.", notices(session).last())
        submit(model, session, "/btw")
        assertTrue(notices(session).last().startsWith("Usage: /btw <question>"))
        submit(model, session, "/btw what changed?")
        assertEquals("btw t1 — answering from a conversation snapshot", notices(session).last())
        submit(model, session, "/stop")
        assertTrue("processStopAll s1" in gateway.callLog)
        submit(model, session, "/branch")
        assertTrue("branchSession s1" in gateway.callLog)
        assertEquals(listOf<String>(), gateway.calls("slashExec"))
    }

    @Test
    fun slashCommandsRunWhileATurnIsRunning() = withModel { gateway, model ->
        val ref = open(model, "s1")
        val session = model.chat.sessions.value.getValue(ref)
        gateway.emit(ref, tech.route.angelos.android.core.SessionEvent.MessageStart("turn"))
        eventually { session.marks.value.isRunning }
        submit(model, session, "/steer use the cache")
        assertTrue("steer s1 use the cache" in gateway.callLog)
        assertEquals("Steering: use the cache", notices(session).last())
        // A plain prompt during a turn goes to the gateway, which queues it behind the turn.
        model.chat.editDraft(session, "plain text waits").join()
        model.chat.send(session).join()
        assertEquals(ref to "plain text waits", gateway.submitted.last())
    }

    // MARK: - Keyboard shortcuts' dispatcher (`HermesApp.swift:109-232`)

    @Test
    fun shortcutsDispatchToTheSameActionsAsTheMenus() = withModel { gateway, model ->
        val palette = model.palette
        eventually { model.stateFor("g1") == ConnectionState.Connected }
        palette.perform(HardwareShortcut.CommandPalette)
        assertTrue(model.chat.commandPalettePresented.value)
        palette.perform(HardwareShortcut.CloseCurrent)
        assertFalse("Ctrl+W closes the palette first", model.chat.commandPalettePresented.value)
        palette.perform(HardwareShortcut.GatewaySwitcher)
        assertTrue(model.chat.gatewaySwitcherPresented.value)
        palette.perform(HardwareShortcut.Settings)
        assertFalse(model.chat.gatewaySwitcherPresented.value)
        assertEquals(AppDestination.Settings, palette.navigationRequest.value)
        palette.clearNavigationRequest()

        palette.perform(HardwareShortcut.NewSession)
        eventually { model.chat.selected.value?.isLocalDraft == true }
        assertTrue(gateway.calls("createSession").isEmpty())
        assertEquals(AppDestination.Chats, palette.navigationRequest.value)
        palette.perform(HardwareShortcut.ToggleRail)
        assertTrue(model.chat.rail.railPreferences.value.inspectorVisible)
        palette.perform(HardwareShortcut.ToggleRail)
        assertFalse(model.chat.rail.railPreferences.value.inspectorVisible)

        val ref = open(model, "s1")
        gateway.emit(ref, tech.route.angelos.android.core.SessionEvent.MessageStart("turn"))
        eventually { model.chat.selected.value?.marks?.value?.isRunning == true }
        palette.perform(HardwareShortcut.Stop)
        eventually { "interrupt s1" in gateway.callLog }

        val sidebarReads = gateway.calls("sidebar").size
        palette.perform(HardwareShortcut.Refresh)
        eventually { gateway.calls("sidebar").size > sidebarReads }
        val connects = gateway.calls("connect").size
        palette.perform(HardwareShortcut.Reconnect)
        eventually { gateway.calls("connect").size > connects }

        palette.perform(HardwareShortcut.ToggleSplit)
        assertEquals("Split view isn't available in this app yet.", model.chat.lastNotice.value)
        palette.perform(HardwareShortcut.CloseCurrent)
        eventually { model.chat.selected.value == null }
        assertNull("Ctrl+W closes the chat on screen", model.chat.selected.value)
    }

    // MARK: - Harness

    private suspend fun open(model: AppModel, sessionId: String): SessionRef {
        eventually { model.stateFor("g1") == ConnectionState.Connected }
        model.chat.openSession("g1", sessionId, "default").join()
        val ref = SessionRef("g1", sessionId)
        eventually { model.chat.sessions.value[ref]?.transcript?.value?.loading == false }
        return ref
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

    private fun withModel(
        gatewayIds: List<String> = listOf("g1"),
        block: suspend (PaletteGateway, AppModel) -> Unit,
    ) {
        Executors.newSingleThreadExecutor().asCoroutineDispatcher().use { dispatcher ->
            runBlocking(dispatcher) {
                val manager = MultiGatewayManager(directory.root.absolutePath)
                for (id in gatewayIds) {
                    manager.addGateway(remoteGateway(id, "ws://127.0.0.1:1/api/ws").copy(name = id.uppercase()))
                }
                val core = HermesClient(manager)
                val gateway = PaletteGateway(core)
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
    class PaletteGateway(core: HermesClientInterface) : HermesClientInterface by core {
        private lateinit var listener: GatewayListener
        val callLog = mutableListOf<String>()
        val submitted = mutableListOf<Pair<SessionRef, String>>()
        val fail = mutableMapOf<String, Exception>()
        var slashOutcome = SlashOutcome("exec", "done", null, null, null, false)

        fun calls(prefix: String): List<String> = callLog.filter { it == prefix || it.startsWith("$prefix ") }

        private fun record(call: String) {
            fail[call.substringBefore(' ')]?.let { throw it }
            callLog += call
        }

        fun emit(ref: SessionRef, event: tech.route.angelos.android.core.SessionEvent) =
            listener.onSessionEvent(ref.gatewayId, ref.sessionId, event)

        override fun setListener(listener: GatewayListener) {
            this.listener = listener
        }

        override fun hasRestAccess(gatewayId: String): Boolean = true

        override suspend fun connect(gatewayId: String) = record("connect $gatewayId")

        override suspend fun closeSession(gatewayId: String, sessionId: String) = record("closeSession $sessionId")

        override suspend fun commandsCatalog(gatewayId: String, sessionId: String?, profile: String?): List<CommandEntry> {
            record("commandsCatalog $gatewayId")
            return listOf(
                CommandEntry("/usage", "Show usage", null, null, null, null, emptyList(), true),
                CommandEntry("/model", "Switch model", null, "hidden", null, null, emptyList(), true),
            )
        }

        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> {
            record("sidebar $gatewayId")
            return listOf(
                ProfileSessions(
                    ProfileSummary("default", null, true, null, null),
                    sessions = listOf(SessionSummary("s1", "default", "S1", 4u, null, 1u, false, null, null, "gui")),
                    error = null,
                ),
            )
        }

        override suspend fun createSession(gatewayId: String, profile: String?, options: CreateSessionOptions): SessionSnapshot {
            record("createSession $gatewayId")
            return snapshot("new", profile ?: "default")
        }

        override suspend fun resumeSession(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            includeMessages: Boolean,
        ): SessionSnapshot {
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
            return SubmitReceipt("admission", "started", "submission", 1)
        }

        override suspend fun interrupt(gatewayId: String, sessionId: String, profile: String?) = record("interrupt $sessionId")

        override suspend fun steer(gatewayId: String, sessionId: String, profile: String?, text: String): String {
            record("steer $sessionId $text")
            return "queued"
        }

        override suspend fun setApprovalMode(gatewayId: String, sessionId: String?, profile: String?, mode: String) =
            record("setApprovalMode $mode")

        override suspend fun setReasoning(gatewayId: String, sessionId: String, profile: String?, effort: String): MutationOutcome {
            record("setReasoning $effort")
            return MutationOutcome("applied", null, 2)
        }

        override suspend fun slashExec(gatewayId: String, sessionId: String, profile: String?, command: String): SlashOutcome {
            record("slashExec $command")
            return slashOutcome
        }

        override suspend fun promptBtw(gatewayId: String, sessionId: String, profile: String?, text: String): String {
            record("promptBtw $sessionId $text")
            return "t1"
        }

        override suspend fun undoTurns(gatewayId: String, sessionId: String, profile: String?, turns: UInt): RewindOutcome {
            record("undoTurns $sessionId $turns")
            return RewindOutcome("rewound", 1u, "the undone message", 7L)
        }

        override suspend fun compressSession(gatewayId: String, sessionId: String, profile: String?, focus: String?): CompressOutcome {
            record("compressSession $sessionId focus=${focus ?: "-"}")
            return CompressOutcome(sessionId, sessionId, "compressed", 4u, emptyList())
        }

        override suspend fun renameSession(gatewayId: String, sessionId: String, profile: String?, title: String): SessionEditOutcome {
            record("renameSession $sessionId $title")
            return SessionEditOutcome(sessionId, 1, title, null, emptyList(), false)
        }

        override suspend fun deleteSession(gatewayId: String, sessionId: String, profile: String?): SessionEditOutcome {
            record("deleteSession $sessionId")
            return SessionEditOutcome(sessionId, null, null, null, listOf(sessionId), false)
        }

        override suspend fun branchSession(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            throughMessageId: Long?,
            title: String?,
        ): tech.route.angelos.android.core.BranchOutcome {
            record("branchSession $sessionId")
            return tech.route.angelos.android.core.BranchOutcome(sessionId, "branch-1", "Branch", 2u)
        }

        override suspend fun processStopAll(gatewayId: String, sessionId: String, profile: String?): ProcessStopOutcome {
            record("processStopAll $sessionId")
            return ProcessStopOutcome(0u, 0u)
        }

        private fun snapshot(id: String, profile: String) =
            SessionSnapshot(id, id, profile, false, 1, 1, 0u, emptyList(), emptyList(), emptySessionInfo)
    }
}
