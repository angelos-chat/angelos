package tech.route.angelos.android.model

import tech.route.angelos.android.core.BotCapabilityPicks
import tech.route.angelos.android.core.BotGatewayOption
import tech.route.angelos.android.core.BotGatewayRosterInput
import tech.route.angelos.android.core.BotMentionItem
import tech.route.angelos.android.core.BotMeta
import tech.route.angelos.android.core.BotMetaPatch
import tech.route.angelos.android.core.BotMetaSaveOutcome
import tech.route.angelos.android.core.CompletionItem
import tech.route.angelos.android.core.HeldPicks
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.McpCatalogEntry
import tech.route.angelos.android.core.McpServerDraft
import tech.route.angelos.android.core.ProfileConfigureRequest
import tech.route.angelos.android.core.ProfileCreateRequest
import tech.route.angelos.android.core.ProfileDetails
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.RosterBot
import tech.route.angelos.android.core.RoutineAction
import tech.route.angelos.android.core.RoutineJob
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SkillHubHit
import tech.route.angelos.android.core.botProfileSlug
import tech.route.angelos.android.core.duplicateProfileName
import tech.route.angelos.android.core.heldPicksCarry
import tech.route.angelos.android.core.heldPicksIsEmpty
import tech.route.angelos.android.core.routineJobsForBot
import tech.route.angelos.android.core.routineTitle
import tech.route.angelos.android.core.slashCommandOffered
import kotlin.coroutines.cancellation.CancellationException
import kotlin.coroutines.coroutineContext
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive

/**
 * Phase A8: Hermes Bots model wiring (`HermesAppModel+Bots.swift` and `BotCapabilities.swift`).
 */

internal const val BOT_CHAT_TITLE = "Bot Chat"
private const val COLD_ROSTER_RETRY_MS = 30_000L

// MARK: - Roster & Sidebar Mode (`HermesAppModel+Bots.swift:120-208`)

/**
 * The union of every gateway's roster, the focused gateway first; a gateway not connected now
 * keeps its last rows, unreachable (`HermesAppModel+Bots.swift:124-140`).
 */
val ChatController.botRoster: List<RosterBot>
    get() {
        val b = bots.value
        val gws = gateways()
        val ordered = gws.withIndex().sortedWith(
            compareBy(
                { (if (isConnected(it.value.id)) 0 else 2) + (if (it.value.isActive) 0 else 1) },
                { it.index },
            ),
        ).map { it.value }
        val seenInstalls = mutableSetOf<String>()
        val inputs = ordered.mapNotNull { gateway ->
            val profiles = b.rosters[gateway.id]?.value ?: return@mapNotNull null
            val install = b.installIds[gateway.id]
            if (install != null && !seenInstalls.add(install)) return@mapNotNull null
            BotGatewayRosterInput(
                gatewayId = gateway.id,
                gatewayName = gateway.name,
                profiles = profiles,
                reachable = isConnected(gateway.id),
            )
        }
        return BotRules.union(inputs)
    }

fun ChatController.bot(id: String?): RosterBot? =
    id?.let { target -> botRoster.firstOrNull { it.id == target } }

val ChatController.selectedBot: RosterBot?
    get() = bot(rail.railPreferences.value.selectedBot)

val ChatController.sidebarMode: SidebarMode
    get() = rail.railPreferences.value.sidebarMode

val ChatController.botRosterLoading: Boolean
    get() = listedGateways.any { isConnected(it.id) && bots.value.rosters[it.id]?.isLoading == true }

val ChatController.botRosterErrors: List<BotRosterFailure>
    get() = listedGateways.mapNotNull { gateway ->
        val message = bots.value.rosters[gateway.id]?.error ?: return@mapNotNull null
        BotRosterFailure(gatewayId = gateway.id, message = message)
    }

fun ChatController.botSections(): BotSections {
    // Scoped to the active gateway, like the Chats list, unless "All gateways" is chosen.
    val shown = listedGateways.mapTo(HashSet()) { it.id }
    val all = BotRules.ordered(BotRules.preferReachable(botRoster)).filter { it.gatewayId in shown }
    val filtered = BotRules.filter(all, query = bots.value.query, focusedGatewayId = activeGatewayId())
    val visible = filtered.filter { !it.isHidden }
    val hidden = filtered.filter { it.isHidden }
    val gwOptions = gateways().map { BotGatewayOption(id = it.id, name = it.name) }
    return BotSections(visible = BotRules.sections(visible, gwOptions), hidden = hidden)
}

fun ChatController.botDisplayName(bot: RosterBot): String =
    BotRules.displayName(bot, remote = bot.gatewayId != activeGatewayId())

fun ChatController.setBotQuery(query: String) {
    _bots.update { it.copy(query = query) }
}

fun ChatController.setShowHiddenBots(show: Boolean) {
    _bots.update { it.copy(showHidden = show) }
}

fun ChatController.setSidebarMode(mode: SidebarMode) {
    val currentPrefs = rail.railPreferences.value
    if (currentPrefs.sidebarMode == mode) return
    rail.updatePreferences { prefs ->
        var next = prefs.copy(sidebarMode = mode)
        if (mode == SidebarMode.Sessions && next.railPane == RailPane.Routines) {
            next = next.copy(railPane = RailPane.Details)
        }
        next
    }
    if (mode == SidebarMode.Bots) {
        onModel { refreshBotRosters() }
    }
}

// MARK: - Refreshing & Polling (`HermesAppModel+Bots.swift:186-331`)

suspend fun ChatController.refreshBotRosters() {
    for (gateway in gateways()) {
        if (isConnected(gateway.id)) {
            refreshBotRoster(gateway.id)
        }
    }
}

fun ChatController.launchRefreshBotRosters(): Job = onModel {
    refreshBotRosters()
}

suspend fun ChatController.refreshBotRoster(gatewayId: String) {
    if (!isConnected(gatewayId)) return
    if (_bots.value.rosters[gatewayId]?.value == null) {
        _bots.update { it.copy(rosters = it.rosters + (gatewayId to LoadState.Loading)) }
    }
    botTasks.lastRosterReadMs[gatewayId] = System.currentTimeMillis()
    try {
        val roster = client.botRoster(gatewayId)
        if (gateways().none { it.id == gatewayId }) return
        _bots.update { current ->
            val nextRosters = current.rosters + (gatewayId to LoadState.Loaded(roster.profiles))
            val nextInjected = current.protocolInjected + (gatewayId to roster.botModeProtocol)
            val nextInstalls = if (!roster.installId.isNullOrEmpty()) {
                current.installIds + (gatewayId to roster.installId!!)
            } else {
                current.installIds - gatewayId
            }
            current.copy(
                rosters = nextRosters,
                protocolInjected = nextInjected,
                installIds = nextInstalls,
            )
        }
        trackBotActivity(gatewayId)
        pullBotAvatars(gatewayId)
    } catch (e: Exception) {
        if (e is CancellationException) throw e
        if (gateways().none { it.id == gatewayId }) return
        if (_bots.value.rosters[gatewayId]?.value == null) {
            _bots.update { it.copy(rosters = it.rosters + (gatewayId to LoadState.Failed(e.chatMessage()))) }
        }
    }
}

fun ChatController.launchRefreshBotRoster(gatewayId: String): Job = onModel {
    refreshBotRoster(gatewayId)
}

fun ChatController.botsPaneShown(shown: Boolean) {
    botTasks.panesShown = maxOf(0, botTasks.panesShown + if (shown) 1 else -1)
    if (botTasks.panesShown == 0) {
        botTasks.poller?.cancel()
        botTasks.poller = null
    } else if (botTasks.poller == null) {
        botTasks.poller = onModel {
            while (coroutineContext.isActive) {
                botPollTick()
                delay(5_000L)
            }
        }
    }
}

val ChatController.isPollingBotRosters: Boolean
    get() = botTasks.poller != null

suspend fun ChatController.botPollTick() {
    if (!botTasks.appActive || botTasks.panesShown <= 0) return
    refreshBotRosters()
    groups.listPollTick()
}

fun ChatController.botRosterChanged(gatewayId: String) {
    if (botTasks.poller != null || !botTasks.appActive) return
    val now = System.currentTimeMillis()
    val sinceMs = botTasks.lastRosterReadMs[gatewayId]?.let { now - it } ?: Long.MAX_VALUE
    val delayMs = maxOf(400L, botTasks.changeReadIntervalMs - sinceMs)
    botTasks.changeRefresh[gatewayId]?.cancel()
    botTasks.changeRefresh[gatewayId] = onModel {
        delay(delayMs)
        if (!coroutineContext.isActive || botTasks.poller != null || !botTasks.appActive) return@onModel
        refreshBotRoster(gatewayId)
    }
}

fun ChatController.scheduleBotRosterRefresh(gatewayId: String, delayMs: Long = 400L) {
    botTasks.rosterRefresh[gatewayId]?.cancel()
    botTasks.rosterRefresh[gatewayId] = onModel {
        if (delayMs > 0L) delay(delayMs)
        if (coroutineContext.isActive) refreshBotRoster(gatewayId)
    }
}

private fun ChatController.trackBotActivity(gatewayId: String) {
    val seeding = !botTasks.seeded.contains(gatewayId)
    botTasks.seeded.add(gatewayId)
    val selectedId = rail.railPreferences.value.selectedBot
    for (bot in botRoster) {
        if (bot.gatewayId != gatewayId) continue
        val ts = bot.activitySession?.lastActive ?: 0.0
        val previous = botTasks.watermarks[bot.id] ?: 0.0
        botTasks.watermarks[bot.id] = maxOf(previous, ts)
        if (seeding || ts <= previous) continue
        if (selectedId == bot.id) {
            refreshOnScreenBotChat(bot)
            continue
        }
        _bots.update { it.copy(unread = it.unread + bot.id) }
    }
}

private fun ChatController.refreshOnScreenBotChat(bot: RosterBot) {
    val session = _selected.value ?: return
    val ref = session.ref
    if (ref.gatewayId != bot.gatewayId) return
    if (ref.sessionId !in bot.canonicalIds && _bots.value.chats[ref] != bot.id) return
    val state = session.state
    if (!state.historyLoaded || state.isRunning || state.pendingRequestCount > 0) return
    onModel { resync(ref) }
}

private fun ChatController.pullBotAvatars(gatewayId: String) {
    for (bot in botRoster) {
        if (bot.gatewayId != gatewayId || !bot.profile.hasAvatar || !botTasks.avatarsAsked.add(bot.id)) continue
        val botId = bot.id
        val botName = bot.name
        val imageKind = bot.meta?.imageKind
        onModel {
            val asset = try {
                client.getProfileAvatar(gatewayId, botName)
            } catch (_: Exception) {
                null
            } ?: return@onModel
            val data = asset.data
            if (!asset.found || data.isNullOrEmpty()) return@onModel
            if (BotRules.isBackfilledFacePng(data) && imageKind != "photo") return@onModel
            _bots.update { it.copy(avatars = it.avatars + (botId to data)) }
        }
    }
}

internal fun ChatController.forgetBots(gatewayId: String) {
    val prefix = "$gatewayId::"
    botTasks.rosterRefresh.remove(gatewayId)?.cancel()
    botTasks.changeRefresh.remove(gatewayId)?.cancel()
    botTasks.lastRosterReadMs.remove(gatewayId)
    for ((id, flight) in botTasks.chatOpens.entries.toList()) {
        if (id.startsWith(prefix)) {
            flight.task.cancel()
            botTasks.chatOpens.remove(id)
        }
    }
    botTasks.seeded.remove(gatewayId)
    botTasks.avatarsAsked.removeAll { it.startsWith(prefix) }
    botTasks.watermarks.keys.removeAll { it.startsWith(prefix) }
    botTasks.introWanted.removeAll { it.startsWith(prefix) }
    _bots.update { current ->
        val editorGone = when (val ed = current.editor) {
            is BotEditorRequest.Create -> ed.gatewayId == gatewayId
            is BotEditorRequest.Edit -> ed.bot.gatewayId == gatewayId
            null -> false
        }
        current.copy(
            rosters = current.rosters - gatewayId,
            protocolInjected = current.protocolInjected - gatewayId,
            installIds = current.installIds - gatewayId,
            avatars = current.avatars.filterKeys { !it.startsWith(prefix) },
            unread = current.unread.filterNot { it.startsWith(prefix) }.toSet(),
            opening = current.opening.filterNot { it.startsWith(prefix) }.toSet(),
            busy = current.busy.filterNot { it.startsWith(prefix) }.toSet(),
            routines = current.routines.filterKeys { !it.startsWith(prefix) },
            routineTotals = current.routineTotals.filterKeys { !it.startsWith(prefix) },
            chats = current.chats.filterKeys { it.gatewayId != gatewayId },
            editor = if (editorGone) null else current.editor,
        )
    }
    if (rail.railPreferences.value.selectedBot?.startsWith(prefix) == true) {
        rail.updatePreferences { it.copy(selectedBot = null) }
    }
}

// MARK: - Selection and the Bot Chat (`HermesAppModel+Bots.swift:335-451`)

fun ChatController.selectBot(bot: RosterBot) {
    _bots.update { it.copy(unread = it.unread - bot.id) }
    rail.updatePreferences { it.copy(selectedBot = bot.id) }
}

fun ChatController.botForChat(ref: SessionRef): RosterBot? {
    val chatBotId = _bots.value.chats[ref]
    if (chatBotId != null) {
        bot(chatBotId)?.let { return it }
    }
    return botRoster.firstOrNull { it.gatewayId == ref.gatewayId && ref.sessionId in it.canonicalIds }
}

fun ChatController.isBotChat(session: ChatSession): Boolean =
    botForChat(session.ref) != null

suspend fun ChatController.openBotChat(bot: RosterBot, kickoff: Boolean = false, forShare: Boolean = false): ChatSession? {
    if (!forShare) selectBot(bot)
    if (!bot.reachable || !isConnected(bot.gatewayId)) {
        // §3o.B round 2: the tap still switches to the bot's chat (its copy, else the skeleton),
        // where the failure is said with Retry, as a failed read is.
        if (!forShare) showBotUnreachable(bot)
        return null
    }
    botTasks.openGeneration += 1
    val flight = botTasks.chatOpens[bot.id] ?: BotChatFlight(forShare, selected.value).also { opening ->
        if (!forShare) showBotPreview(bot, opening)
        opening.task = scope.async(start = kotlinx.coroutines.CoroutineStart.LAZY) {
            try {
                performOpenBotChat(bot, kickoff, opening)
            } finally {
                if (botTasks.chatOpens[bot.id] === opening) botTasks.chatOpens.remove(bot.id)
            }
        }
        opening.task.invokeOnCompletion { opening.ready.complete(null) }
        botTasks.chatOpens[bot.id] = opening
        opening.task.start()
    }
    // A second tap while the bot's chat is still being confirmed shows it again.
    flight.preview?.takeIf {
        !forShare && it.confirmingBot && (sessions.value[it.ref] === it || it.isBotPlaceholder) && selected.value !== it
    }?.let { select(it) }
    // Once attached, a share only edits the draft. Leave an already scheduled text-only intro alone.
    if (forShare && !flight.ready.isCompleted) flight.hasShare = true
    val session = (if (forShare) flight.ready.await() else flight.task.await()) ?: return null
    if (session.ref.gatewayId != bot.gatewayId || session.profile != bot.name ||
        sessions.value[session.ref] !== session || gateways().none { it.id == bot.gatewayId }
    ) return null
    if (!forShare && flight.forShare && selected.value !== session) select(session)
    return session
}

fun ChatController.launchOpenBotChat(bot: RosterBot, kickoff: Boolean = false): Job = onModel {
    openBotChat(bot, kickoff = kickoff)
}

private suspend fun ChatController.performOpenBotChat(
    bot: RosterBot,
    kickoff: Boolean,
    flight: BotChatFlight,
): ChatSession? {
    _bots.update { it.copy(opening = it.opening + bot.id) }
    // The bot's known chat on screen from the device's copy (§3o.B), until the answer settles it.
    val preview = flight.preview
    var settled = preview == null
    var failure: String? = null
    try {
        val open = client.openBotChat(
            gatewayId = bot.gatewayId,
            profile = bot.name,
            canonicalSessionId = bot.profile.canonicalSession?.id,
            create = true,
        ) ?: return null
        val ref = SessionRef(bot.gatewayId, open.sessionId)
        val shown = preview?.takeIf { sessions.value[it.ref] === it || it.isBotPlaceholder }
        // With the copy on screen, the answer goes where the user still looks.
        val foreground = if (preview != null) shown != null && selected.value === shown
            else !flight.hasShare || selected.value === flight.previous
        val snapshot = open.snapshot
        if (ref.sessionId.isBlank() || gateways().none { it.id == ref.gatewayId }) return null
        val existing = sessions.value[ref]
        if (existing != null && existing.profile != bot.name) {
            // The profile guard: it is not shown as the bot's chat, and the chat on screen says why.
            failure = "${botDisplayName(bot)}’s chat is already open under a different profile."
            return null
        }
        if (snapshot != null && (snapshot.sessionId != ref.sessionId || snapshot.profile != bot.name)) return null
        settled = true
        // The copy was another chat (a newer tip, or a chat made now): it goes, unless it holds a draft.
        if (shown != null && shown !== existing && !shown.isBotPlaceholder) releaseBotPreview(shown, flight.previewCreated)
        // The placeholder only stood in: what was typed under it moves to the chat named below.
        val carried = shown?.takeIf { it.isBotPlaceholder }?.let { placeholder ->
            placeholder.confirmingBot = false
            placeholder.draft.value.also { placeholder.editDraft("") }
        }.orEmpty()
        // §3o.C: so do the picks made under the placeholder, or over the copy of another of the
        // bot's chats; the core carries them only to a chat of the same gateway and profile.
        val picked = shown?.takeIf { it !== existing }
        val carriedPicks = picked?.heldPicks?.also { picked.heldPicks = HeldPicks() } ?: HeldPicks()
        fun carry(to: ChatSession?) {
            if (carried.isNotEmpty() && to != null && to.draft.value.isEmpty()) to.editDraft(carried)
            if (picked != null && to != null && to !== picked && !heldPicksIsEmpty(carriedPicks)) {
                to.heldPicks = heldPicksCarry(
                    carriedPicks, to.heldPicks, picked.ref.gatewayId, picked.profile, to.ref.gatewayId, to.profile,
                )
                to.publish()
            }
        }
        _bots.update { it.copy(chats = it.chats + (ref to bot.id)) }
        if (snapshot != null && (shown == null || existing !== shown)) {
            val session = adoptAttachedSession(snapshot, bot.gatewayId, bot.name, BOT_CHAT_TITLE, foreground)
            carry(session)
            flight.ready.complete(session)
            // A chat made now has its history at once: the picks go before its intro.
            applyHeldPicks(session)
            val wanted = { !flight.hasShare && (kickoff || !open.titled || botTasks.introWanted.contains(bot.id)) }
            if (open.created && wanted()) {
                delay(400L)
                var send = wanted() && sessions.value[ref] === session
                if (send && !kickoff && open.titled) {
                    val problem = client.botRuntimeProblem(bot.gatewayId, bot.name)
                    send = problem == null && wanted() && sessions.value[ref] === session
                }
                if (send) {
                    botTasks.introWanted.remove(bot.id)
                    submit(BotRules.kickoffText, session, asCommand = false)
                }
            }
        } else if (existing != null) {
            if (foreground) select(existing)
            carry(existing)
            flight.ready.complete(existing)
            // The copy is the bot's chat: its history is read now, under the same indicator.
            if (existing === shown) existing.confirmingBot = false
            if (flight.hasShare) launchResync(ref) else resync(ref)
        } else {
            openSessionInternal(bot.gatewayId, open.sessionId, bot.name, BOT_CHAT_TITLE,
                foreground = foreground, backgroundResume = true)
            carry(sessions.value[ref])
            flight.ready.complete(sessions.value[ref])
        }
        scheduleBotRosterRefresh(bot.gatewayId)
        return sessions.value[ref]
    } catch (e: Exception) {
        if (e is CancellationException) throw e
        failure = "Could not open ${botDisplayName(bot)}’s chat. (${e.chatMessage()})"
        // Shares report a retry action in the picker without exposing the RPC error; a copy on
        // screen, or the placeholder, says it in the chat.
        val onScreen = !settled && preview != null &&
            (sessions.value[preview.ref] === preview || (preview.isBotPlaceholder && selected.value === preview))
        if (!flight.forShare && !onScreen) _lastError.value = "Could not open ${botDisplayName(bot)}’s chat. Try again. (${e.chatMessage()})"
        return null
    } finally {
        if (!settled && preview != null && (sessions.value[preview.ref] === preview || preview.isBotPlaceholder)) {
            // The copy stays on screen with what went wrong; Retry opens the bot again.
            preview.confirmingBot = false
            preview.retryBotId = bot.id
            preview.loadError = failure ?: "Could not open ${botDisplayName(bot)}’s chat."
            preview.publish()
        }
        _bots.update { it.copy(opening = it.opening - bot.id) }
    }
}

/**
 * A tapped bot's chat is on screen at once (§3o.B): as it is already open, or from the device's
 * copy, or the skeleton when there is none. It stays read-only, under "Loading new messages…",
 * until `openBotChat` confirms it is still the bot's chat and its history is read. A bot with no
 * known chat yet, or whose chat is open under another profile (the profile guard: those rows are
 * not shown as the bot's), shows a placeholder under the skeleton until the gateway names the chat
 * (round 2).
 */
private fun ChatController.showBotPreview(bot: RosterBot, flight: BotChatFlight) {
    val (session, created) = botTapTarget(bot) ?: return
    session.confirmingBot = true
    session.loadError = null
    session.retryBotId = null
    flight.preview = session
    flight.previewCreated = created
    select(session)
    showBotCopy(session)
}

/**
 * The chat a bot's tap shows before the gateway answers, and whether the tap made it: its known
 * chat (open already, or made from the copy), else a [ChatSession.isBotPlaceholder]. `null` only
 * when the bot's gateway is gone.
 */
private fun ChatController.botTapTarget(bot: RosterBot): Pair<ChatSession, Boolean>? {
    if (gateways().none { it.id == bot.gatewayId }) return null
    val id = bot.profile.canonicalSession?.let { it.resolvedId?.ifBlank { null } ?: it.id }
        ?.takeIf { it.isNotBlank() }
    val ref = id?.let { SessionRef(bot.gatewayId, it) }
    val existing = ref?.let { sessions.value[it] }
    if (ref == null || (existing != null && existing.profile != bot.name)) {
        // Retry under the bot's placeholder keeps it, with what was typed and picked there (§3o.C).
        val shown = selected.value?.takeIf {
            it.isBotPlaceholder && it.ref.gatewayId == bot.gatewayId && it.profile == bot.name
        }
        val placeholder = shown ?: ChatSession(SessionState(SessionRef(bot.gatewayId, ""), bot.name, BOT_CHAT_TITLE))
        return placeholder to true
    }
    val session = existing ?: ChatSession(SessionState(ref, bot.name, BOT_CHAT_TITLE)) {
        messagingPlatform(ref) != null
    }.also { created -> _sessions.update { it + (ref to created) } }
    return session to (existing == null)
}

private fun ChatController.showBotCopy(session: ChatSession) {
    if (session.isBotPlaceholder) {
        session.publish()
        return
    }
    chatCache.noteOpened(session.ref, session.profile)
    if (!session.state.historyLoaded && session.state.entries.isEmpty()) showCachedTranscript(session)
}

/**
 * A tapped bot whose computer can't be reached (§3o.B round 2): its chat is on screen all the
 * same, from the copy or under the skeleton, with the reason and Retry, as a failed read is. Its
 * history is read when the gateway is back, as any open chat's.
 */
private fun ChatController.showBotUnreachable(bot: RosterBot) {
    val (session, _) = botTapTarget(bot) ?: run {
        _lastError.value = unreachableText(bot)
        return
    }
    // A chat still on its way keeps going; only one that waits for nothing says why.
    if (!session.confirmingBot) {
        session.loadError = unreachableText(bot)
        session.retryBotId = bot.id
        session.publish()
    }
    select(session)
    showBotCopy(session)
}

private fun ChatController.unreachableText(bot: RosterBot) =
    "Hermes couldn’t reach the computer ${botDisplayName(bot)} runs on. Reconnect ${bot.gatewayName}, then try again."

/** [showBotPreview]'s chat turned out not to be the bot's: closed if made for the tap and untouched. */
private fun ChatController.releaseBotPreview(preview: ChatSession, created: Boolean) {
    preview.confirmingBot = false
    val untouched = preview.draft.value.isEmpty() && preview.outgoing.items.isEmpty() &&
        preview.outgoing.pick == null && preview.outgoing.attempt == null
    if (created && untouched) {
        closeSessionLocal(preview.ref)
    } else {
        // Never move what the user put in it to another chat: it stays open and is read as any chat.
        preview.publish()
        launchResync(preview.ref)
    }
}

internal fun ChatController.adoptAttachedSession(
    snapshot: SessionSnapshot,
    gatewayId: String,
    profile: String,
    title: String?,
    foreground: Boolean = true,
): ChatSession {
    val ref = SessionRef(gatewayId, snapshot.sessionId)
    val existing = sessions.value[ref]
    if (existing != null) {
        if (foreground) select(existing)
        return existing
    }
    val state = SessionState(ref, profile, title)
    state.load(snapshot, includesMessages = true)
    if (title != null) state.title = title
    val session = ChatSession(state) { messagingPlatform(ref) != null }
    session.publish()
    _sessions.update { it + (ref to session) }
    if (foreground) select(session)
    if ((snapshot.messageCount ?: 0u) > 0u) {
        onModel { resync(ref) }
    }
    return session
}

internal fun ChatController.retargetSession(old: SessionRef, to: String, title: String?) {
    val newRef = SessionRef(old.gatewayId, to)
    if (newRef == old) return
    val oldSession = sessions.value[old] ?: return
    val profile = oldSession.profile
    val wasSelected = _selected.value?.ref == old
    _sessions.update { it - old }
    messagingSeen.remove(old)
    withdrawNotifications(old)
    rail.forget(old)
    onModel {
        try {
            client.closeSession(old.gatewayId, old.sessionId)
        } catch (_: Exception) {
        }
    }
    val newSession = sessions.value[newRef] ?: ChatSession(SessionState(newRef, profile, title)) {
        messagingPlatform(newRef) != null
    }.also {
        _sessions.update { current -> current + (newRef to it) }
    }
    if (wasSelected) {
        select(newSession)
    }
    onModel { resume(newSession) }
}

fun ChatController.botChatReclaimed(gatewayId: String, payloadJson: String) {
    val stored = Regex(""""stored_session_id"\s*:\s*"((?:\\.|[^"\\])*)"""")
        .find(payloadJson)
        ?.groupValues
        ?.get(1)
        ?.replace("\\\"", "\"")
        ?.replace("\\\\", "\\")
        ?.takeIf { it.isNotEmpty() }
        ?: return
    val ref = SessionRef(gatewayId, stored)
    if (!sessions.value.containsKey(ref)) return
    val id = _bots.value.chats[ref] ?: botForChat(ref)?.id ?: return
    val bot = bot(id) ?: return
    if (botTasks.chatOpens[bot.id] != null) return
    val generation = botTasks.openGeneration
    onModel {
        val open = try {
            client.openBotChat(
                gatewayId = gatewayId,
                profile = bot.name,
                canonicalSessionId = bot.profile.canonicalSession?.id,
                create = false,
            )
        } catch (_: Exception) {
            null
        } ?: return@onModel
        if (botTasks.openGeneration != generation || botTasks.chatOpens[bot.id] != null) return@onModel
        if (open.sessionId == ref.sessionId) {
            resync(ref)
        } else {
            val tip = SessionRef(gatewayId, open.sessionId)
            _bots.update { current ->
                current.copy(chats = (current.chats - ref) + (tip to bot.id))
            }
            retargetSession(ref, to = open.sessionId, title = BOT_CHAT_TITLE)
        }
    }
}

// MARK: - Composer `@bot` completions and middleware (`HermesAppModel+Bots.swift:453-478`)

fun ChatController.botMentionCompletions(word: String, session: ChatSession): List<BotMentionItem> =
    BotRules.mentionCompletions(
        query = word,
        roster = botRoster,
        live = ProfileScope(gatewayId = session.ref.gatewayId, profile = session.profile),
    )

suspend fun ChatController.completions(text: String, session: ChatSession): List<CompletionItem> {
    val gatewayId = session.ref.gatewayId
    if (!isConnected(gatewayId)) return emptyList()
    val trigger = CompletionTrigger.detect(text) ?: return emptyList()
    return try {
        when (trigger) {
            is CompletionTrigger.Slash -> {
                val items = client.completeSlash(gatewayId, session.ref.sessionId, session.profile, trigger.typed).items
                if (trigger.typed.contains(" ")) return items
                val catalog = commands.value[gatewayId].orEmpty()
                items.filter { slashCommandOffered(it.text, catalog) }
            }
            is CompletionTrigger.Path -> {
                val mentions = botMentionCompletions(trigger.word, session)
                val claimed = mentions.flatMap { it.handles }.map { it.lowercase() }.toSet()
                val paths = try {
                    client.completePath(gatewayId, session.ref.sessionId, session.profile, trigger.word).items
                } catch (_: Exception) {
                    emptyList()
                }
                val botItems = mentions.map {
                    CompletionItem(
                        text = it.insert.drop(1) + " ",
                        display = it.insert,
                        meta = it.meta,
                        kind = "bot",
                    )
                }
                botItems + paths.filter { item ->
                    val lower = item.text.lowercase()
                    lower !in claimed && "@$lower" !in claimed
                }
            }
        }
    } catch (e: Exception) {
        if (e is CancellationException) throw e
        emptyList()
    }
}

suspend fun ChatController.applyBotMiddleware(text: String, session: ChatSession): String? {
    val live = ProfileScope(gatewayId = session.ref.gatewayId, profile = session.profile)
    if (BotRules.hasMentionToken(text) && _bots.value.rosters.values.all { it.value == null }) {
        val now = System.currentTimeMillis()
        val last = botTasks.lastColdReadMs
        if (last == null || now - last >= COLD_ROSTER_RETRY_MS) {
            botTasks.lastColdReadMs = now
            refreshBotRosters()
        }
    }
    val out = BotRules.middleware(
        text = text,
        roster = botRoster,
        live = live,
        onCanonicalChat = isBotChat(session),
    ) ?: return null
    if (out.compacted) {
        _lastNotice.value = BotRules.neverResetsNotice
    }
    return out.text
}

// MARK: - Model Options (`HermesAppModel.swift:1335-1342`)

suspend fun ChatController.loadModelOptions(
    gatewayId: String,
    sessionId: String?,
    profile: String? = null,
) {
    if (!isConnected(gatewayId)) return
    readModelOptions(gatewayId, sessionId, profile)?.let { _lastError.value = it }
}

/**
 * Read the gateway's models into [ChatController.modelOptions] (the bot editor's choices and the
 * composer's picker share them, as macOS's `modelOptions[gatewayId]`); the failure's text, or `null`.
 */
internal suspend fun ChatController.readModelOptions(gatewayId: String, sessionId: String?, profile: String?): String? =
    try {
        val options = client.modelOptions(gatewayId, sessionId, profile)
        if (gateways().any { it.id == gatewayId }) {
            _modelOptions.update { it + (gatewayId to options) }
        }
        null
    } catch (e: Exception) {
        if (e is CancellationException) throw e
        e.chatMessage()
    }

fun ChatController.launchLoadModelOptions(
    gatewayId: String,
    sessionId: String?,
    profile: String? = null,
): Job = onModel {
    loadModelOptions(gatewayId, sessionId, profile)
}

// MARK: - Create, edit, duplicate, delete (`HermesAppModel+Bots.swift:486-705`)

fun ChatController.newBotFromPalette() {
    setSidebarMode(SidebarMode.Bots)
    _lastNotice.value = BotRules.createFirstHint
}

fun ChatController.requestBotEditor(request: BotEditorRequest) {
    if (!opensSheetsNow) return
    _bots.update { it.copy(editor = request) }
}

fun ChatController.dismissBotEditor() {
    _bots.update { it.copy(editor = null) }
}

fun ChatController.requestDeleteBot(bot: RosterBot) {
    requestConfirmation(
        PendingConfirmation.Action.DeleteBot(
            scope = bot.scope,
            title = botDisplayName(bot),
        ),
    )
}

suspend fun ChatController.botDetails(bot: RosterBot): ProfileDetails? = try {
    client.describeProfile(bot.gatewayId, bot.name)
} catch (_: Exception) {
    null
}

suspend fun ChatController.createBot(form: BotForm): BotSaveResult {
    val slug = botProfileSlug(form.name)
    if (slug.isEmpty()) return BotSaveResult.Failed("Give the bot a name.")
    if (!isConnected(form.gatewayId)) {
        return BotSaveResult.Failed(HermesException.NotConnected().chatMessage())
    }
    if (botRoster.any { it.gatewayId == form.gatewayId && it.name == slug }) {
        return BotSaveResult.Failed("An agent named “$slug” already exists.")
    }
    val roster = botRoster.filter { it.gatewayId == form.gatewayId }
    // Keep the user's typed display name verbatim while the profile id uses its lowercase slug.
    val typed = form.name.trim()
    val title = typed
    val soul = BotRules.composeSoul(
        name = slug,
        title = title,
        description = form.description,
        customSoul = form.soul,
        roster = roster,
        serverInjects = _bots.value.protocolInjected[form.gatewayId] ?: false,
    )
    val botId = "${form.gatewayId}::$slug"
    botTasks.introWanted.add(botId)
    try {
        try {
            client.createProfile(
                gatewayId = form.gatewayId,
                request = ProfileCreateRequest(
                    name = slug,
                    description = form.description.trim(),
                    cloneFrom = null,
                    soul = soul,
                    model = form.model.ifEmpty { null },
                    provider = form.provider.ifEmpty { null },
                ),
            )
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            return BotSaveResult.Failed(e.chatMessage())
        }
        form.capabilities?.let { picks ->
            saveBotCapabilityPicks(form.gatewayId, slug, picks)
        }
        val look = BotMetaPatch(
            title = title.ifEmpty { null },
            color = form.color,
            shape = form.shape,
            custom = true.takeIf { form.shape != null || form.color != null },
            imageKind = "shape",
            created = System.currentTimeMillis().toDouble(),
        )
        val lookWarning: String? = when (
            val outcome = try {
                client.saveBotMeta(form.gatewayId, slug, look)
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                null
            }
        ) {
            is BotMetaSaveOutcome.Persisted, BotMetaSaveOutcome.Unsupported -> null
            is BotMetaSaveOutcome.Unreachable -> "appearance (${outcome.message})"
            BotMetaSaveOutcome.Failed, null -> "appearance"
        }
        val problem = client.botRuntimeProblem(form.gatewayId, slug)
        if (problem != null) {
            botTasks.introWanted.remove(botId)
        }
        val baseProfile = BotRules.titled(slug, title)
        val made = RosterBot(
            gatewayId = form.gatewayId,
            gatewayName = gateways().firstOrNull { it.id == form.gatewayId }?.name ?: form.gatewayId,
            profile = baseProfile.copy(
                botMeta = (baseProfile.botMeta ?: BotMeta()).copy(
                    title = title.ifEmpty { null },
                    color = form.color,
                    shape = form.shape,
                    custom = form.shape != null || form.color != null,
                    imageKind = "shape",
                ),
            ),
        )
        val shown = title.ifEmpty { BotRules.displayName(made, remote = false) }
        val baseNotice = if (problem == null) {
            "Bot “$shown” created"
        } else {
            "Bot “$shown” created. No model provider is ready for it yet, so it skipped its introduction. Pick a provider and model in Edit Bot."
        }
        _lastNotice.value = if (lookWarning != null) {
            "$baseNotice Some details could not be saved: $lookWarning."
        } else {
            baseNotice
        }
        openBotChat(made, kickoff = problem == null)
        refreshBotRoster(form.gatewayId)
        return BotSaveResult.Done
    } finally {
        botTasks.introWanted.remove(botId)
    }
}

suspend fun ChatController.saveBot(
    bot: RosterBot,
    form: BotForm,
    original: BotForm,
    confirmModel: Boolean = false,
): BotSaveResult {
    val key = bot.id
    _bots.update { it.copy(busy = it.busy + key) }
    try {
        val problems = mutableListOf<String>()
        val titleChanged = !bot.isDefault && form.name.trim() != original.name.trim()
        val lookChanged = form.shape != original.shape || form.color != original.color
        if (titleChanged || lookChanged) {
            // Only what the editor changed is written; the merge keeps every other stored value.
            val patch = BotMetaPatch(
                title = if (titleChanged) form.name.trim() else null,
                shape = if (form.shape != original.shape) form.shape.orEmpty() else null,
                color = if (form.color != original.color) form.color.orEmpty() else null,
                custom = if (lookChanged) true.takeIf { form.shape != null || form.color != null } else null,
                imageKind = if (lookChanged) "shape" else null,
            )
            val outcome = try {
                client.saveBotMeta(bot.gatewayId, bot.name, patch)
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                null
            }
            when (outcome) {
                is BotMetaSaveOutcome.Persisted, BotMetaSaveOutcome.Unsupported -> Unit
                BotMetaSaveOutcome.Failed, null -> problems += "its look"
                is BotMetaSaveOutcome.Unreachable -> return BotSaveResult.Failed("${bot.gatewayName} did not answer: ${outcome.message}")
            }
        }
        val modelChanged = (form.model to form.provider) != (original.model to original.provider) &&
            form.model.isNotEmpty() && form.provider.isNotEmpty()
        val request = ProfileConfigureRequest(
            soul = if (form.soul != original.soul) form.soul else null,
            description = if (form.description != original.description) form.description.trim() else null,
            model = if (modelChanged) form.model else null,
            provider = if (modelChanged) form.provider else null,
            confirmExpensiveModel = confirmModel,
        )
        if (request.description != null || request.soul != null || request.model != null) {
            try {
                val outcome = client.configureProfile(bot.gatewayId, bot.name, request)
                if (outcome.confirmRequired) {
                    return BotSaveResult.ConfirmModel(outcome.confirmMessage ?: "Switch to ${form.model}?")
                }
                val failed = outcome.applied.filterValues { !it }.keys.sorted()
                if (failed.isNotEmpty()) {
                    problems += failed.joinToString(", ")
                }
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                problems += e.chatMessage()
            }
        }
        val picks = form.capabilities
        if (picks != null) {
            val problem = saveBotCapabilityPicks(bot.gatewayId, bot.name, picks)
            if (problem != null) {
                problems += "its tools, skills or MCP servers ($problem)"
            }
        }
        refreshBotRoster(bot.gatewayId)
        return if (problems.isEmpty()) {
            val shown = if (!bot.isDefault) form.name.trim().ifEmpty { botDisplayName(bot) } else botDisplayName(bot)
            _lastNotice.value = "$shown updated"
            BotSaveResult.Done
        } else {
            BotSaveResult.Failed("Some of it was not saved: ${problems.joinToString("; ")}.")
        }
    } finally {
        _bots.update { it.copy(busy = it.busy - key) }
    }
}

suspend fun ChatController.setBotHidden(bot: RosterBot, hidden: Boolean) {
    writeBotFlag(bot, BotMetaPatch(hidden = hidden)) { it.copy(hidden = hidden) }
    if (hidden && rail.railPreferences.value.selectedBot == bot.id) {
        val next = BotRules.ordered(botRoster).firstOrNull { !it.isHidden && it.id != bot.id }
        if (next != null) {
            rail.updatePreferences { it.copy(selectedBot = next.id) }
        }
    }
}

fun ChatController.launchSetBotHidden(bot: RosterBot, hidden: Boolean): Job = onModel {
    setBotHidden(bot, hidden)
}

suspend fun ChatController.setBotPinned(bot: RosterBot, pinned: Boolean) {
    writeBotFlag(bot, BotMetaPatch(pinned = pinned)) { it.copy(pinned = pinned) }
}

fun ChatController.launchSetBotPinned(bot: RosterBot, pinned: Boolean): Job = onModel {
    setBotPinned(bot, pinned)
}

private suspend fun ChatController.writeBotFlag(
    bot: RosterBot,
    patch: BotMetaPatch,
    change: (BotMeta) -> BotMeta,
) {
    val before = bot.profile.botMeta
    updateRosterMeta(bot, change)
    _bots.update { it.copy(busy = it.busy + bot.id) }
    try {
        val outcome = try {
            client.saveBotMeta(bot.gatewayId, bot.name, patch)
        } catch (_: Exception) {
            null
        }
        if (outcome !is BotMetaSaveOutcome.Persisted) {
            updateRosterMeta(bot) { before ?: BotMeta() }
            _lastError.value = "${botDisplayName(bot)} could not be updated on ${bot.gatewayName}."
            return
        }
        scheduleBotRosterRefresh(bot.gatewayId)
    } finally {
        _bots.update { it.copy(busy = it.busy - bot.id) }
    }
}

private fun ChatController.updateRosterMeta(bot: RosterBot, change: (BotMeta) -> BotMeta) {
    val profiles = _bots.value.rosters[bot.gatewayId]?.value ?: return
    val idx = profiles.indexOfFirst { it.name == bot.name }
    if (idx < 0) return
    val currentMeta = profiles[idx].botMeta ?: BotMeta()
    val updated = profiles.toMutableList()
    updated[idx] = profiles[idx].copy(botMeta = change(currentMeta))
    _bots.update { it.copy(rosters = it.rosters + (bot.gatewayId to LoadState.Loaded(updated))) }
}

suspend fun ChatController.duplicateBot(bot: RosterBot) {
    if (!isConnected(bot.gatewayId)) return
    _bots.update { it.copy(busy = it.busy + bot.id) }
    try {
        val taken = botRoster.filter { it.gatewayId == bot.gatewayId }.map { it.name }
        val name = duplicateProfileName(bot.name, taken)
        if (name == null) {
            _lastError.value = "No free name for the duplicate."
            return
        }
        val description = botDetails(bot)?.description ?: bot.profile.description.orEmpty()
        try {
            client.createProfile(
                gatewayId = bot.gatewayId,
                request = ProfileCreateRequest(
                    name = name,
                    description = description,
                    cloneFrom = bot.name,
                ),
            )
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            _lastError.value = "Could not duplicate ${botDisplayName(bot)}: ${e.chatMessage()}"
            return
        }
        bot.meta?.let { meta ->
            val title = meta.title?.let { if (it.isEmpty()) "" else "$it (copy)" }.orEmpty()
            val look = BotMetaPatch(
                title = title,
                description = meta.description,
                color = meta.color,
                shape = meta.shape,
                custom = meta.custom,
                hidden = meta.hidden,
                pinned = meta.pinned,
                imageKind = meta.imageKind,
            )
            try {
                client.saveBotMeta(bot.gatewayId, name, look)
            } catch (_: Exception) {
            }
        }
        _lastNotice.value = "Duplicated ${botDisplayName(bot)} as “$name”."
        refreshBotRoster(bot.gatewayId)
    } finally {
        _bots.update { it.copy(busy = it.busy - bot.id) }
    }
}

fun ChatController.launchDuplicateBot(bot: RosterBot): Job = onModel {
    duplicateBot(bot)
}

suspend fun ChatController.deleteBot(scope: ProfileScope, title: String) {
    val id = "${scope.gatewayId}::${scope.profile}"
    _bots.update { it.copy(busy = it.busy + id) }
    try {
        try {
            val outcome = client.deleteProfile(scope.gatewayId, scope.profile)
            _lastNotice.value = when {
                outcome.alreadyAbsent -> "“$title” was already deleted."
                outcome.settlementPending ->
                    "“$title” was deleted; finish it on the gateway host with: ${outcome.retryCommand ?: "hermes profile delete ${scope.profile} --yes"}"
                else -> "Deleted “$title”."
            }
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            _lastError.value = "Could not delete “$title”: ${e.chatMessage()}"
            return
        }
        forgetDeletedProfile(scope)
    } finally {
        _bots.update { it.copy(busy = it.busy - id) }
    }
}

/**
 * A profile deleted on the gateway (as a bot, or from Settings ▸ Profiles) leaves the workspace:
 * its bot's unread mark, avatar, routines and chats go, its open chats close, a selection of it
 * moves to the gateway's default, and the roster and the sidebar are read again.
 */
internal suspend fun ChatController.forgetDeletedProfile(scope: ProfileScope) {
    val id = "${scope.gatewayId}::${scope.profile}"
    _bots.update { current ->
        current.copy(
            unread = current.unread - id,
            avatars = current.avatars - id,
            routines = current.routines - id,
            chats = current.chats.filterValues { it != id },
        )
    }
    botTasks.watermarks.remove(id)
    botTasks.avatarsAsked.remove(id)
    closeProfileSessions(scope)
    if (rail.railPreferences.value.selectedBot == id) {
        rail.updatePreferences { it.copy(selectedBot = "${scope.gatewayId}::default") }
    }
    refreshBotRoster(scope.gatewayId)
    refresh(scope.gatewayId)
}

/**
 * A profile renamed from Settings ▸ Profiles (`followRenamedProfile`): its Bot Chats and the
 * selected bot follow the new name, and the roster and the sidebar are read again. Its open chats
 * close; they reopen under the new name from the sidebar.
 */
internal suspend fun ChatController.followRenamedProfile(gatewayId: String, from: String, to: String) {
    val (old, new) = "$gatewayId::$from" to "$gatewayId::$to"
    _bots.update { current -> current.copy(chats = current.chats.mapValues { if (it.value == old) new else it.value }) }
    closeProfileSessions(ProfileScope(gatewayId, from))
    if (rail.railPreferences.value.selectedBot == old) {
        rail.updatePreferences { it.copy(selectedBot = new) }
    }
    refreshBotRoster(gatewayId)
    refresh(gatewayId)
}

private fun ChatController.closeProfileSessions(scope: ProfileScope) {
    val toClose = sessions.value.values
        .filter { it.ref.gatewayId == scope.gatewayId && it.profile == scope.profile }
        .map { it.ref }
    for (ref in toClose) {
        closeSessionLocal(ref)
    }
}

// MARK: - Routines (`HermesAppModel+Bots.swift:706-744`)

val ChatController.routinesOwner: RosterBot?
    get() {
        if (rail.railPreferences.value.sidebarMode != SidebarMode.Bots) return null
        val selected = _selected.value
        if (selected != null) {
            bot("${selected.ref.gatewayId}::${selected.profile}")?.let { return it }
        }
        return selectedBot
    }

suspend fun ChatController.loadRoutines(bot: RosterBot) {
    if (!isConnected(bot.gatewayId)) return
    if (_bots.value.routines[bot.id]?.value == null) {
        _bots.update { it.copy(routines = it.routines + (bot.id to LoadState.Loading)) }
    }
    try {
        val list = client.botRoutines(bot.gatewayId, bot.name)
        val scoped = routineJobsForBot(list, bot.name)
        _bots.update { current ->
            current.copy(
                routines = current.routines + (bot.id to LoadState.Loaded(scoped)),
                routineTotals = current.routineTotals + (bot.id to list.jobs.size),
            )
        }
    } catch (e: Exception) {
        if (e is CancellationException) throw e
        if (_bots.value.routines[bot.id]?.value == null) {
            _bots.update { it.copy(routines = it.routines + (bot.id to LoadState.Failed(e.chatMessage()))) }
        }
    }
}

fun ChatController.launchLoadRoutines(bot: RosterBot): Job = onModel {
    loadRoutines(bot)
}

suspend fun ChatController.routineAction(scope: ProfileScope, jobId: String, action: RoutineAction) {
    _bots.update { it.copy(routinesBusy = it.routinesBusy + jobId) }
    try {
        client.botRoutineAction(
            gatewayId = scope.gatewayId,
            profile = scope.profile,
            jobId = jobId,
            action = action,
        )
    } catch (e: Exception) {
        if (e is CancellationException) throw e
        _lastError.value = "Could not update the routine: ${e.chatMessage()}"
    } finally {
        _bots.update { it.copy(routinesBusy = it.routinesBusy - jobId) }
    }
    bot("${scope.gatewayId}::${scope.profile}")?.let { loadRoutines(it) }
}

fun ChatController.launchRoutineAction(scope: ProfileScope, jobId: String, action: RoutineAction): Job = onModel {
    routineAction(scope, jobId, action)
}

fun ChatController.requestDeleteRoutine(bot: RosterBot, job: RoutineJob) {
    requestConfirmation(
        PendingConfirmation.Action.DeleteRoutine(
            scope = bot.scope,
            jobId = job.jobId,
            title = routineTitle(job),
        ),
    )
}

// MARK: - Bot Capability Picks, Skills Hub & MCP Setup (`BotCapabilities.swift:78-145`)

suspend fun ChatController.loadBotCapabilityPicks(gatewayId: String, profile: String): BotCapabilityPicks? {
    val details = try {
        client.describeProfile(gatewayId, profile)
    } catch (_: Exception) {
        null
    } ?: return null
    return botCapabilityPicksFrom(details)
}

suspend fun ChatController.saveBotCapabilityPicks(
    gatewayId: String,
    profile: String,
    picks: BotCapabilityPicks,
): String? {
    if (!picks.isDirty) return null
    return try {
        val outcome = client.configureProfile(gatewayId, profile, picks.applying(ProfileConfigureRequest()))
        val failed = outcome.applied.filterValues { !it }.keys.sorted()
        if (failed.isEmpty()) null else "Not saved: ${failed.joinToString(", ")}."
    } catch (e: Exception) {
        if (e is CancellationException) throw e
        e.chatMessage()
    }
}

suspend fun ChatController.botHubSearch(gatewayId: String, query: String): List<SkillHubHit> = try {
    client.skillsManageSearch(gatewayId, query)
} catch (_: Exception) {
    emptyList()
}

suspend fun ChatController.botHubInstall(bot: RosterBot, name: String): Result<String> {
    return try {
        val installed = client.skillsManageInstall(bot.gatewayId, bot.name, name)
        _lastNotice.value = "Installed $installed for ${botDisplayName(bot)}."
        Result.success(installed)
    } catch (e: Exception) {
        if (e is CancellationException) throw e
        Result.failure(e)
    }
}

suspend fun ChatController.botMcpCatalog(bot: RosterBot): List<McpCatalogEntry> = try {
    client.mcpCatalog(bot.gatewayId, bot.name)
} catch (_: Exception) {
    emptyList()
}

suspend fun ChatController.setUpBotMcp(
    bot: RosterBot,
    entry: McpCatalogEntry,
    keys: Map<String, String>,
): Pair<Boolean, String> = setUpMcpCatalogEntry(
    gatewayId = bot.gatewayId,
    profile = bot.name,
    entry = entry,
    keys = keys,
)

suspend fun ChatController.setUpMcpCatalogEntry(
    gatewayId: String,
    profile: String,
    entry: McpCatalogEntry,
    keys: Map<String, String>,
): Pair<Boolean, String> {
    return try {
        if (!entry.installed) {
            client.mcpAddServer(
                gatewayId = gatewayId,
                profile = profile,
                draft = McpServerDraft(
                    name = entry.name,
                    url = null,
                    command = null,
                    args = emptyList(),
                    preset = entry.name,
                ),
            )
        }
        for (key in entry.requires) {
            val value = keys[key]?.trim().orEmpty()
            if (value.isNotEmpty()) {
                client.mcpSetApiKey(
                    gatewayId = gatewayId,
                    profile = profile,
                    name = entry.name,
                    envVar = key,
                    value = value,
                )
            }
        }
        val test = client.mcpTestServer(gatewayId, profile, entry.name)
        if (test.ok) {
            val count = test.tools.size
            true to "Connected: $count tool${if (count == 1) "" else "s"}"
        } else {
            false to (test.error ?: "The server did not answer.")
        }
    } catch (e: Exception) {
        if (e is CancellationException) throw e
        false to e.chatMessage()
    }
}

fun ChatController.botGatewayOptions(): List<BotGatewayOption> =
    gateways().filter { isConnected(it.id) }.map { BotGatewayOption(id = it.id, name = it.name) }
