package tech.route.angelos.android.model

import tech.route.angelos.android.core.slashCommandOffered
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow

/** What a palette row looks like; the UI maps each to an icon. */
enum class PaletteIcon {
    NewSession, Gateway, SshGateway, Stop, Rename, Branch, Compress, Undo, Archive, Delete, NewProject,
    Reconnect, Pause, Resume, Session, Command, NewBot, Capabilities, CommandCenter, Settings,
    SessionImport,
}

/** One row of the Ctrl+K command palette (`ComposerModels.swift:95-145`). */
data class PaletteItem(
    val id: String,
    val title: String,
    val subtitle: String?,
    val icon: PaletteIcon,
    val action: Action,
) {
    sealed interface Action {
        data class NewSession(val gatewayId: String?) : Action
        data class FocusGateway(val gatewayId: String) : Action
        data object SwitchGateway : Action
        data object AddGateway : Action
        data class Reconnect(val gatewayId: String) : Action
        data class SetPaused(val gatewayId: String, val paused: Boolean) : Action
        data class OpenSession(val ref: SessionRef, val profile: String, val title: String?) : Action
        data class InsertCommand(val name: String) : Action
        data object Stop : Action
        data object OpenSettings : Action
        data object RenameSession : Action
        data object BranchSession : Action
        data object CompressSession : Action
        data object UndoTurn : Action
        data object ArchiveSession : Action
        data object DeleteSession : Action
        data class NewProject(val scope: ProfileScope) : Action
        data object NewBot : Action
        data object OpenCapabilities : Action
        data object OpenCommandCenter : Action
        data object OpenSessionImport : Action
    }

    companion object {
        /** Rows whose title or subtitle contain every word of [query] (case-insensitive), in order. */
        fun filter(items: List<PaletteItem>, query: String): List<PaletteItem> {
            val words = query.lowercase().split(Regex("\\s+")).filter { it.isNotEmpty() }
            if (words.isEmpty()) return items
            return items.filter { item ->
                val haystack = (item.title + " " + item.subtitle.orEmpty()).lowercase()
                words.all { haystack.contains(it) }
            }
        }
    }
}

/** The §4.6 hardware-keyboard shortcuts, as the macOS menus map them (`HermesApp.swift:109-232`). */
enum class HardwareShortcut {
    /** Ctrl+N. */
    NewSession,

    /** Ctrl+W: the palette or switcher if one is open, otherwise the chat on screen. */
    CloseCurrent,

    /** Ctrl+K. */
    CommandPalette,

    /** Ctrl+Shift+K. */
    GatewaySwitcher,

    /** Ctrl+. */
    Stop,

    /** Ctrl+R: refresh every connected gateway's sessions. */
    Refresh,

    /** Ctrl+Shift+R: reconnect the focused gateway. */
    Reconnect,

    /** Ctrl+, */
    Settings,

    /** Ctrl+\ */
    ToggleSplit,

    /** Ctrl+Alt+I: show or hide the workspace rail. */
    ToggleRail,
}

/**
 * The palette's rows and the dispatcher behind them and the keyboard shortcuts
 * (`HermesAppModel.swift:1418-1540`). It owns no action logic: each row calls what [AppModel] and
 * its [ChatController] already expose.
 */
class CommandPalette internal constructor(private val model: AppModel) {
    private val chat get() = model.chat

    /**
     * A destination the UI should show (Settings, Capabilities or Command Center under Settings,
     * or back to Chats for a dialog); the UI builds its back stack ([AppDestination.backStackTo]).
     */
    private val _navigationRequest = MutableStateFlow<AppDestination?>(null)
    val navigationRequest = _navigationRequest.asStateFlow()

    fun clearNavigationRequest() {
        _navigationRequest.value = null
    }

    /** The add-gateway screen was asked for: the UI shows it over whatever is on screen. */
    private val _addGatewayRequested = MutableStateFlow(false)
    val addGatewayRequested = _addGatewayRequested.asStateFlow()

    fun clearAddGatewayRequest() {
        _addGatewayRequested.value = false
    }

    /** Everything Ctrl+K offers: sessions on listed gateways, gateways, slash commands, app actions. */
    fun items(addGatewayTitle: String = "Add Gateway"): List<PaletteItem> {
        val gateways = model.gateways.value
        val active = model.activeGateway.value
        val selected = chat.selected.value
        val items = mutableListOf(
            PaletteItem("new", "New Session", active?.let { "on ${it.name}" }, PaletteIcon.NewSession, PaletteItem.Action.NewSession(null)),
            PaletteItem("switch", "Switch Gateway…", null, PaletteIcon.Gateway, PaletteItem.Action.SwitchGateway),
            PaletteItem("add-gateway", addGatewayTitle, "P2P invite, Direct or SSH", PaletteIcon.Gateway, PaletteItem.Action.AddGateway),
        )
        if (selected?.marks?.value?.isRunning == true) {
            items += PaletteItem("stop", "Stop Generating", null, PaletteIcon.Stop, PaletteItem.Action.Stop)
        }
        chat.focusedTarget?.let { target ->
            val on = "“${target.title}”"
            items += listOf(
                PaletteItem("rename", "Rename Session…", on, PaletteIcon.Rename, PaletteItem.Action.RenameSession),
                PaletteItem("branch", "Branch Session", on, PaletteIcon.Branch, PaletteItem.Action.BranchSession),
                PaletteItem("compress", "Compress Context…", on, PaletteIcon.Compress, PaletteItem.Action.CompressSession),
                PaletteItem("undo", "Undo Last Turn…", on, PaletteIcon.Undo, PaletteItem.Action.UndoTurn),
                PaletteItem("archive", "Archive Session", on, PaletteIcon.Archive, PaletteItem.Action.ArchiveSession),
                PaletteItem("delete", "Delete Session…", on, PaletteIcon.Delete, PaletteItem.Action.DeleteSession),
            )
        }
        val focusedGatewayId = selected?.ref?.gatewayId ?: active?.id
        if (focusedGatewayId != null && isConnected(focusedGatewayId)) {
            val profile = selected?.state?.profile
                ?: chat.recent.value[focusedGatewayId]?.profiles?.firstOrNull()?.profile?.name
                ?: "default"
            val name = gateways.firstOrNull { it.id == focusedGatewayId }?.name ?: focusedGatewayId
            items += PaletteItem(
                "new-project", "New Project…", "$name · $profile", PaletteIcon.NewProject,
                PaletteItem.Action.NewProject(ProfileScope(focusedGatewayId, profile)),
            )
        }
        val listedIds = chat.listedGateways.mapTo(HashSet()) { it.id }
        for (gateway in gateways) {
            if (!gateway.isActive) {
                val subtitle = if (gateway.paused) "Paused · ${gateway.addressSummary}" else gateway.addressSummary
                items += PaletteItem(
                    "focus-${gateway.id}", "Focus ${gateway.name}", subtitle,
                    if (gateway.isSsh) PaletteIcon.SshGateway else PaletteIcon.Gateway,
                    PaletteItem.Action.FocusGateway(gateway.id),
                )
            }
            if (gateway.paused) {
                items += PaletteItem(
                    "resume-${gateway.id}", "Resume ${gateway.name}", "Paused", PaletteIcon.Resume,
                    PaletteItem.Action.SetPaused(gateway.id, paused = false),
                )
            } else {
                items += PaletteItem(
                    "reconnect-${gateway.id}", "Reconnect ${gateway.name}", null, PaletteIcon.Reconnect,
                    PaletteItem.Action.Reconnect(gateway.id),
                )
                items += PaletteItem(
                    "pause-${gateway.id}", "Pause ${gateway.name}", null, PaletteIcon.Pause,
                    PaletteItem.Action.SetPaused(gateway.id, paused = true),
                )
            }
            if (gateway.id !in listedIds) continue
            for (group in chat.recent.value[gateway.id]?.rawGroups.orEmpty()) {
                for (row in group.sessions) {
                    val ref = SessionRef(gateway.id, row.sessionId)
                    items += PaletteItem(
                        "open-${gateway.id}-${row.sessionId}", chat.titleFor(ref, row.title),
                        "${gateway.name} · ${group.profile.name}", PaletteIcon.Session,
                        PaletteItem.Action.OpenSession(ref, group.profile.name, row.title),
                    )
                }
            }
        }
        if (focusedGatewayId != null) {
            val catalog = chat.commands.value[focusedGatewayId].orEmpty()
            for (command in catalog) {
                if (!slashCommandOffered(command.name, catalog)) continue
                items += PaletteItem(
                    "cmd-${command.name}", command.name, command.description, PaletteIcon.Command,
                    PaletteItem.Action.InsertCommand(command.name),
                )
            }
        }
        // Hermes Bots' palette item (`plugin.tsx:738-752`, `HermesAppModel.swift:1474-1475`).
        items += PaletteItem(
            "hermes-bots.new-agent", "New bot…", "Bot, agent, profile, teammate",
            PaletteIcon.NewBot, PaletteItem.Action.NewBot,
        )
        // `canShowCapabilities`: a connected gateway to read them from, and no prompt or sheet up.
        if (model.capabilities.canShow) {
            items += PaletteItem(
                "capabilities", "Capabilities…", "Skills, plugins, connectors, MCP, tools",
                PaletteIcon.Capabilities, PaletteItem.Action.OpenCapabilities,
            )
        }
        if (gateways.any { isConnected(it.id) }) {
            items += PaletteItem(
                "commandCenter", "Command Center…", "Gateway status, logs, system stats, usage",
                PaletteIcon.CommandCenter, PaletteItem.Action.OpenCommandCenter,
            )
            items += PaletteItem(
                "sessionImport", "Import External Sessions…", "Browse and import Claude Code or Codex sessions",
                PaletteIcon.SessionImport, PaletteItem.Action.OpenSessionImport,
            )
        }
        items += PaletteItem("settings", "Settings…", null, PaletteIcon.Settings, PaletteItem.Action.OpenSettings)
        return items
    }

    /** Run a palette row; the palette closes first, as on macOS. */
    fun perform(action: PaletteItem.Action) {
        chat.presentCommandPalette(false)
        when (action) {
            is PaletteItem.Action.NewSession -> newSession(action.gatewayId)
            is PaletteItem.Action.FocusGateway -> model.selectGateway(action.gatewayId)
            PaletteItem.Action.SwitchGateway -> chat.presentGatewaySwitcher()
            PaletteItem.Action.AddGateway -> _addGatewayRequested.value = true
            is PaletteItem.Action.Reconnect -> model.connect(action.gatewayId, interactive = true)
            is PaletteItem.Action.SetPaused -> model.launchSetGatewayPaused(action.gatewayId, action.paused)
            is PaletteItem.Action.OpenSession -> {
                chat.openSession(action.ref.gatewayId, action.ref.sessionId, action.profile, action.title)
                navigate(AppDestination.Chats)
            }
            is PaletteItem.Action.InsertCommand -> chat.selected.value?.let { chat.setDraft(it, action.name + " ") }
            PaletteItem.Action.Stop -> chat.launchInterruptFocused()
            PaletteItem.Action.OpenSettings -> navigate(AppDestination.Settings)
            // Session actions and their dialogs show over the chat.
            PaletteItem.Action.RenameSession -> onFocused { chat.requestRename(it) }
            PaletteItem.Action.BranchSession -> onFocused { chat.launchBranch(it) }
            PaletteItem.Action.CompressSession -> onFocused { chat.requestConfirmation(PendingConfirmation.Action.Compress(it)) }
            PaletteItem.Action.UndoTurn -> onFocused { chat.requestConfirmation(PendingConfirmation.Action.Undo(it)) }
            PaletteItem.Action.ArchiveSession -> onFocused { chat.launchSetArchived(it, true) }
            PaletteItem.Action.DeleteSession -> onFocused { chat.requestConfirmation(PendingConfirmation.Action.DeleteSession(it)) }
            is PaletteItem.Action.NewProject -> {
                chat.requestProjectEditor(ProjectEditorRequest.Create(action.scope))
                navigate(AppDestination.Chats)
            }
            PaletteItem.Action.NewBot -> {
                chat.newBotFromPalette()
                navigate(AppDestination.Bots)
            }
            PaletteItem.Action.OpenCapabilities -> {
                model.capabilities.show()
                if (model.capabilities.state.value.shown) navigate(AppDestination.Capabilities)
            }
            PaletteItem.Action.OpenCommandCenter -> navigate(AppDestination.CommandCenter)
            PaletteItem.Action.OpenSessionImport -> model.commandCenter.showSessionImport()
        }
    }

    /** Run a hardware-keyboard shortcut (`HermesCommands`). */
    fun perform(shortcut: HardwareShortcut) {
        when (shortcut) {
            HardwareShortcut.NewSession -> if (model.gateways.value.isNotEmpty()) newSession(null)
            HardwareShortcut.CloseCurrent -> when {
                chat.commandPalettePresented.value -> chat.presentCommandPalette(false)
                chat.gatewaySwitcherPresented.value -> chat.presentGatewaySwitcher(false)
                chat.selected.value != null -> chat.showRecent()
            }
            HardwareShortcut.CommandPalette -> chat.presentCommandPalette()
            HardwareShortcut.GatewaySwitcher -> if (model.gateways.value.isNotEmpty()) chat.presentGatewaySwitcher()
            HardwareShortcut.Stop -> chat.launchInterruptFocused()
            HardwareShortcut.Refresh -> chat.refreshAll()
            HardwareShortcut.Reconnect -> model.activeGateway.value?.takeUnless { it.paused }?.let { model.connect(it.id, interactive = true) }
            HardwareShortcut.Settings -> {
                chat.presentCommandPalette(false)
                chat.presentGatewaySwitcher(false)
                navigate(AppDestination.Settings)
            }
            // The second chat pane (A3's split on Large windows) is not built yet.
            HardwareShortcut.ToggleSplit -> chat.postNotice("Split view isn't available in this app yet.")
            HardwareShortcut.ToggleRail -> if (chat.selected.value != null) chat.rail.toggleRail()
        }
    }

    /** Focus [gatewayId] from the switcher (`GatewaySwitcherView.switchTo`); new sessions go there. */
    fun focusGateway(gatewayId: String) {
        model.selectGateway(gatewayId)
        chat.presentGatewaySwitcher(false)
    }

    private fun newSession(gatewayId: String?) {
        if (gatewayId == null && model.gatewaySelectionPending.value) return
        val id = gatewayId ?: model.activeGateway.value?.id ?: return
        chat.newSession(id, select = true)
        navigate(AppDestination.Chats)
    }

    private fun onFocused(action: (SessionTarget) -> Unit) {
        val target = chat.focusedTarget ?: return
        action(target)
        navigate(AppDestination.Chats)
    }

    private fun navigate(destination: AppDestination) {
        // A plugin install in flight keeps the Capabilities destination on screen (§6.7).
        if (destination != AppDestination.Capabilities && !model.capabilities.mayLeave) return
        _navigationRequest.value = destination
    }

    private fun isConnected(gatewayId: String) = model.stateFor(gatewayId) == ConnectionState.Connected
}
