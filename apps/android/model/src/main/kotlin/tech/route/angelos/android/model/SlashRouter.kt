package tech.route.angelos.android.model

import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.SlashAction
import tech.route.angelos.android.core.SlashPicker
import tech.route.angelos.android.core.SlashRoute
import tech.route.angelos.android.core.SlashSurface
import tech.route.angelos.android.core.resolveSlashCommand
import tech.route.angelos.android.core.slashHelp
import kotlin.coroutines.cancellation.CancellationException

/** The reasoning efforts `/reasoning` accepts (the core's `REASONING_LEVELS`, `ReasoningEffort.levels`). */
val REASONING_LEVELS = listOf("none", "minimal", "low", "medium", "high", "xhigh", "max")

/**
 * Typed slash commands (`HermesAppModel+Slash.swift`). The core's registry (`resolveSlashCommand`)
 * says how each is fulfilled: an action of this app, a picker, a run on the gateway (`slash.exec`),
 * or why it has no surface here. Every chat here has its session on the gateway already (a new
 * chat's is created at New chat), so the macOS draft-tab branches do not arise.
 */
internal class SlashRouter(
    private val chat: ChatController,
    private val client: HermesClientInterface,
) {
    suspend fun run(command: String, session: ChatSession) {
        val route = resolveSlashCommand(command, chat.commands.value[session.ref.gatewayId].orEmpty())
        if (route == null) {
            note("Type a command name after the slash.", session)
            return
        }
        when (val surface = route.surface) {
            is SlashSurface.Unavailable -> note(surface.message, session)
            is SlashSurface.Picker -> when (surface.picker) {
                // The composer's model pill opens the same picker (`modelPickerRequest`).
                SlashPicker.MODEL -> chat.showModelPicker(session)
                SlashPicker.SESSION -> chat.presentCommandPalette()
            }
            is SlashSurface.Exec -> {
                val blocked = surface.blocked
                if (blocked != null) note(blocked, session) else runOnGateway(command, route, session)
            }
            is SlashSurface.Action -> run(surface.action, route, session)
        }
    }

    /** Desktop's action handlers, on what this app already has. Actions with no UI here say so. */
    private suspend fun run(action: SlashAction, route: SlashRoute, session: ChatSession) {
        val arg = route.arg
        val ref = session.ref
        val target = chat.target(ref, session.state.profile)
        when (action) {
            SlashAction.NEW -> chat.newSession(ref.gatewayId, profile = session.state.profile, select = true).join()
            SlashAction.HELP -> note(helpText(ref.gatewayId), session)
            SlashAction.PALETTE -> chat.presentCommandPalette()
            SlashAction.QUEUE -> if (arg.isEmpty()) {
                val count = session.state.queued.size
                note(if (count == 1) "1 prompt is queued." else "$count prompts are queued.", session)
            } else {
                // The owner runs it after the current turn, or now when none runs.
                chat.submitPrompt(session, arg)
            }
            // macOS points at the composer's profile menu, which a chat here has until its first message.
            SlashAction.PROFILE -> note(
                if (session.isNewChat) {
                    "Switch profiles from the profile menu in the composer."
                } else {
                    "This chat stays in the “${session.state.profile}” profile. Start a new chat to choose another."
                },
                session,
            )
            SlashAction.HISTORY -> note("This chat shows the conversation's history.", session)
            SlashAction.BTW, SlashAction.BACKGROUND -> runSideTask(action == SlashAction.BTW, route, session)
            SlashAction.BROWSER, SlashAction.CONFIG, SlashAction.EXPORT, SlashAction.HANDOFF, SlashAction.HATCH,
            SlashAction.IMPORT, SlashAction.JOURNEY, SlashAction.PET, SlashAction.SAVE, SlashAction.SKIN,
            SlashAction.TIMESTAMPS, SlashAction.WAKE,
            -> note("${route.name} isn't available in this app yet.", session)
            SlashAction.STOP -> {
                if (session.state.isRunning) chat.interrupt(ref)
                chat.rail.stopAllProcesses(target)
            }
            SlashAction.BRANCH -> chat.branch(target)
            SlashAction.COMPRESS -> chat.compress(target, focus = arg.ifEmpty { null })
            SlashAction.UNDO -> {
                val turns = if (arg.isEmpty()) 1u else arg.toUIntOrNull()
                if (turns == null || turns == 0u) {
                    note("Usage: /undo [N], where N is how many of your messages to remove.", session)
                } else {
                    chat.undo(target, turns)
                }
            }
            SlashAction.RETRY -> chat.retry(target)
            SlashAction.STEER -> when {
                arg.isEmpty() -> note("Usage: /steer <message>", session)
                session.state.isRunning -> chat.steer(session, arg)
                else -> {
                    // No turn to steer: desktop keeps the words as the next turn.
                    note("No turn is running, so this goes as your next message.", session)
                    chat.submitPrompt(session, arg)
                }
            }
            SlashAction.TITLE -> if (arg.isEmpty()) chat.requestRename(target) else chat.rename(target, arg)
            SlashAction.YOLO -> {
                val info = session.state.info
                val current = info.approvalMode ?: if (info.yolo == true) "off" else "manual"
                val next = if (current == "off") "manual" else "off"
                if (chat.setApprovalMode(session, next)) {
                    note(
                        if (next == "off") "YOLO is on: commands run without asking." else "YOLO is off: dangerous commands ask first.",
                        session,
                    )
                }
            }
            SlashAction.REASONING -> if (arg.isEmpty()) {
                note("Reasoning effort: ${session.state.info.reasoningEffort ?: "the gateway's default"}.", session)
            } else {
                reasoningLevel(arg, session)?.let { effort ->
                    if (chat.setReasoning(session, effort)) note("Reasoning effort: $effort.", session)
                }
            }
            SlashAction.AGENTS -> chat.rail.showRail(RailPane.Activity)
            SlashAction.ROLLBACK -> chat.rail.showRail(RailPane.Rollback)
        }
    }

    /**
     * `/btw <question>` (`prompt.btw`) and `/bg <prompt>` (`prompt.background`): the gateway answers
     * a task id at once and the answer arrives later as its own row (`SideTaskAnswer`). A gateway
     * without the method (`-32601`) gets the command through `slash.exec`, desktop's fallback.
     */
    private suspend fun runSideTask(btw: Boolean, route: SlashRoute, session: ChatSession) {
        val text = route.arg.trim()
        if (text.isEmpty()) {
            note(
                if (btw) {
                    "Usage: /btw <question> — answered from a snapshot of this conversation without interrupting it."
                } else {
                    "Usage: /background <prompt> — the task runs in a separate session and the result appears here when done."
                },
                session,
            )
            return
        }
        val ref = session.ref
        val profile = session.state.profile
        try {
            if (btw) {
                val task = client.promptBtw(ref.gatewayId, ref.sessionId, profile, text)
                chat.appendNotice(
                    session,
                    if (task.isEmpty()) "btw — answering from a conversation snapshot" else "btw $task — answering from a conversation snapshot",
                )
            } else {
                val task = client.promptBackground(ref.gatewayId, ref.sessionId, profile, text)
                chat.appendNotice(
                    session,
                    if (task.isEmpty()) {
                        "Background task started — you can continue chatting; the result will appear here when done."
                    } else {
                        "Background task $task started — you can continue chatting; the result will appear here when done."
                    },
                )
            }
        } catch (e: HermesException.Rpc) {
            if (e.code == -32601L) {
                runOnGateway("${route.name} $text", route, session)
            } else {
                chat.appendNotice(session, "error: ${e.chatMessage()}", Notice.Kind.Error)
            }
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            chat.appendNotice(session, "error: ${e.chatMessage()}", Notice.Kind.Error)
        }
    }

    /**
     * The effort `/reasoning <level>` names, or `null` when the argument is not a level (said in
     * the chat). `default` is a new chat's choice only on macOS; every chat here has a session.
     */
    private fun reasoningLevel(arg: String, session: ChatSession): String? {
        val words = arg.lowercase().split(Regex("\\s+")).filter { it.isNotEmpty() }
        val level = words.firstOrNull()
        val levels = REASONING_LEVELS.joinToString(", ")
        when {
            level == null -> note("Usage: /reasoning <level>: $levels.", session)
            "--global" in words ->
                note("/reasoning --global isn't available in this app yet; the model picker sets it for this chat.", session)
            level in listOf("show", "hide", "full", "clamp") ->
                note("Reasoning display options aren't available in this app yet.", session)
            level !in REASONING_LEVELS ->
                note("“$level” is not a reasoning level. Choose one of: $levels.", session)
            else -> return level
        }
        return null
    }

    /**
     * Run [command] on the gateway and act on its answer (desktop's `runExec`): `send` and `skill`
     * results are prompts this client sends, `prefill` goes to the composer, `alias` runs its target.
     */
    private suspend fun runOnGateway(command: String, route: SlashRoute, session: ChatSession, depth: Int = 0) {
        val ref = session.ref
        try {
            val outcome = client.slashExec(ref.gatewayId, ref.sessionId, session.state.profile, command)
            val kind = outcome.kind
            val notice = outcome.notice?.trim().orEmpty()
            if (notice.isNotEmpty() && kind in listOf("send", "skill", "prefill")) chat.appendNotice(session, notice)
            val message = outcome.message?.trim().orEmpty()
            when (kind) {
                "send", "skill" -> {
                    if (message.isEmpty()) {
                        val why = if (kind == "skill") "the skill gave nothing to run" else "nothing to send"
                        chat.appendNotice(session, "${route.name}: $why.")
                        return
                    }
                    // A skill's message is its expanded body, for the model; the chat shows the invocation.
                    val display = if (kind == "skill") outcome.display ?: command else null
                    chat.submitPrompt(session, message, display = display)
                }
                "prefill" -> if (message.isNotEmpty()) chat.setDraft(session, message)
                "alias" -> {
                    val aliasTarget = outcome.target?.trim { it == '/' || it == ' ' }.orEmpty()
                    if (aliasTarget.isEmpty() || depth >= 3) return
                    val next = if (route.arg.isEmpty()) "/$aliasTarget" else "/$aliasTarget ${route.arg}"
                    val aliased = resolveSlashCommand(next, chat.commands.value[ref.gatewayId].orEmpty()) ?: return
                    val surface = aliased.surface
                    if (surface is SlashSurface.Exec && surface.blocked == null) {
                        runOnGateway(next, aliased, session, depth + 1)
                    } else {
                        run(next, session)
                    }
                }
                else -> {
                    val body = listOfNotNull(outcome.output, if (kind == null) outcome.message else null)
                        .filter { it.isNotEmpty() }
                        .joinToString("\n")
                    val warning = outcome.warning?.let { "Warning: $it\n" }.orEmpty()
                    // `/usage` gets a report card on macOS (`UsageReport`); its parser is not on the
                    // FFI surface yet, so here the report is a plain notice like any other output.
                    chat.appendNotice(session, warning + body.ifEmpty { "${route.name}: no output." })
                    if (outcome.confirmRequired) {
                        chat.appendNotice(session, "Confirm the switch from the model picker.", Notice.Kind.Warning)
                    }
                }
            }
        } catch (e: HermesException.Refused) {
            val platform = chat.messagingPlatform(ref)
            when {
                e.reason == "permission_denied" && platform != null -> chat.appendNotice(
                    session,
                    "Commands can't run in a $platform chat from this app. Send them in $platform.",
                    Notice.Kind.Error,
                )
                e.reason == "unsupported_command" -> {
                    val hint = if (e.message == e.reason) "" else " ${e.message}"
                    chat.appendNotice(session, "${route.name} can't run from this app.$hint", Notice.Kind.Error)
                }
                else -> chat.appendNotice(session, e.chatMessage(), Notice.Kind.Error)
            }
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            chat.appendNotice(session, e.chatMessage(), Notice.Kind.Error)
        }
    }

    /** `/help`: this app's commands and the gateway's offered ones. */
    private fun helpText(gatewayId: String): String {
        val rows = slashHelp(chat.commands.value[gatewayId].orEmpty()).map { row ->
            val aliases = if (row.aliases.isEmpty()) "" else " (${row.aliases.joinToString(", ")})"
            "${row.name}$aliases: ${row.description}"
        }
        return (listOf("Commands:") + rows).joinToString("\n")
    }

    private fun note(text: String, session: ChatSession) = chat.appendNotice(session, text)
}
