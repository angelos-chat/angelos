package tech.route.angelos.android.model

import tech.route.angelos.android.core.CreateSessionOptions
import tech.route.angelos.android.core.HeldPick
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.ModelOptions
import tech.route.angelos.android.core.ModelProvider
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.SessionInfoUpdate
import tech.route.angelos.android.core.heldPicksHold
import tech.route.angelos.android.core.heldPicksNext
import tech.route.angelos.android.core.heldPicksSettle
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.update

// The composer's pills and Steer / queue controls (macOS `PromptInputBar.swift`, `QueuePanel` in
// `ChatView.swift`, `HermesAppModel.swift:1216-1251,1333-1415`).

/** The model picker of one chat (`ModelPill`'s popover). Its list is [ChatController.modelOptions]. */
data class ModelPickerState(
    val ref: SessionRef,
    val loading: Boolean = false,
    /** The model list could not be read. */
    val loadError: String? = null,
    /** A change the gateway refused. */
    val error: String? = null,
    /** A change is on its way. */
    val busy: Boolean = false,
)

/** A guarded model switch waiting for the user's yes (`ModelConfirmation`). */
data class ModelConfirmation(val ref: SessionRef, val model: String, val provider: String?, val message: String)

/** An approval mode change waiting for the user's yes: only "off" asks. */
data class ApprovalModeChange(val ref: SessionRef, val mode: String)

/** What a new chat's session is created with when its profile changes (macOS `tab.draft`). */
internal data class NewChatOptions(
    val model: String? = null,
    val provider: String? = null,
    val reasoning: String? = null,
    val fast: Boolean? = null,
)

/** The owner's `approvals.mode` values, in the pill's order (`ApprovalModePill.modes`). */
val APPROVAL_MODES = listOf("manual", "smart", "off")

/** The session's approval mode; `yolo` stands for "off" when the gateway names none (`ApprovalModePill.current`). */
fun approvalModeOf(info: SessionInfoUpdate): String = info.approvalMode ?: if (info.yolo == true) "off" else "manual"

/**
 * The slug `model.options` gives Nous Research's provider (`ModelOptionProvider.slug`). "Hide Nous
 * Research models" tells that provider apart by this alone: a model whose name says "nous" under
 * another provider, or another provider whose name does, stays listed.
 */
const val NOUS_PROVIDER_SLUG = "nous"

/** The providers a picker lists: every one, or all but Nous Research when the owner hides it on this device. */
private fun ModelOptions.shown(hideNous: Boolean): List<ModelProvider> =
    if (hideNous) providers.filter { it.slug != NOUS_PROVIDER_SLUG } else providers

/** Every model the gateway offers a picker that lists bare names, once each (the bot editor's suggestions). */
fun ModelOptions.modelNames(hideNous: Boolean): List<String> = shown(hideNous).flatMap { it.models }.distinct()

/** How many models Nous Research's provider offers: what hiding it leaves out, so a picker with nothing left can say why. */
fun ModelOptions.hiddenNousModelCount(): Int = providers.filter { it.slug == NOUS_PROVIDER_SLUG }.sumOf { it.models.size }

/**
 * The chat's own model is one the picker leaves out because it is Nous Research's. A chat that has
 * reported no provider yet falls back on the gateway's current one. Hiding never changes the model.
 */
fun ModelOptions?.hidesCurrent(info: SessionInfoUpdate, hideNous: Boolean): Boolean =
    hideNous && (info.provider ?: this?.provider) == NOUS_PROVIDER_SLUG

/** The providers with a model matching [query], each with those models (`ModelPickerView`'s search). */
fun ModelOptions.matching(query: String, hideNous: Boolean = false): List<Pair<ModelProvider, List<String>>> = shown(hideNous).mapNotNull { provider ->
    val models = provider.models.filter { query.isEmpty() || it.contains(query, ignoreCase = true) }
    if (models.isEmpty()) null else provider to models
}

// MARK: - Model, reasoning and fast (`ModelPill`, `ModelPickerView`)

/** Open the model picker for [session] and read the gateway's models for it (`ModelPill.open`). */
fun ChatController.openModelPicker(session: ChatSession): Job = onModel { showModelPicker(session) }

internal suspend fun ChatController.showModelPicker(session: ChatSession) {
    val ref = session.ref
    if (!isOpen(session)) return
    _modelPicker.value = ModelPickerState(ref, loading = true)
    val error = if (isConnected(ref.gatewayId)) {
        // A local draft and a bot's placeholder have no chat on the gateway yet: the profile's models.
        val sessionId = if (session.isLocalDraft || session.isBotPlaceholder) null else ref.sessionId
        readModelOptions(ref.gatewayId, sessionId, session.state.profile)
    } else {
        HermesException.NotConnected().chatMessage()
    }
    _modelPicker.update { if (it?.ref == ref) it.copy(loading = false, loadError = error) else it }
}

fun ChatController.dismissModelPicker() {
    _modelPicker.value = null
}

/** Switch [session] to [model]; a guarded one asks first ([modelConfirmation]). During a load it is held (§3o.C). */
fun ChatController.chooseModel(session: ChatSession, model: String, provider: String?): Job = onModel {
    if (isOpen(session) && holdPick(session, HeldPick.Model(model, provider))) {
        // As an applied model does, the pick closes the picker.
        _modelPicker.update { if (it?.ref == session.ref) null else it }
        return@onModel
    }
    switchModel(session, model, provider, confirmed = false)
}

/** The alert's yes: the switch again, with the owner's confirmation. The alert passes [confirmation] in as it closes. */
fun ChatController.confirmModelSwitch(confirmation: ModelConfirmation): Job = onModel {
    if (_modelConfirmation.value == confirmation) _modelConfirmation.value = null
    val session = sessions.value[confirmation.ref] ?: return@onModel
    switchModel(session, confirmation.model, confirmation.provider, confirmed = true)
}

/** Cancel: nothing is sent. */
fun ChatController.dismissModelConfirmation() {
    _modelConfirmation.value = null
}

private suspend fun ChatController.switchModel(session: ChatSession, model: String, provider: String?, confirmed: Boolean) {
    val ref = session.ref
    if (sessions.value[ref] !== session) return
    if (session.isLocalDraft) {
        session.state.updateInfo { it.copy(model = model, provider = provider ?: it.provider) }
        session.newChatOptions = session.newChatOptions.copy(model = model, provider = provider)
        session.publish()
        saveDraftRecord(session)
        _modelPicker.update { if (it?.ref == ref) null else it }
        return
    }
    _modelPicker.update { if (it?.ref == ref) it.copy(busy = true, error = null) else it }
    try {
        val outcome = client.setModel(ref.gatewayId, ref.sessionId, session.state.profile, model, provider, confirmed)
        when (outcome.status) {
            "confirmation_required" -> {
                _modelPicker.update { if (it?.ref == ref) null else it }
                _modelConfirmation.value = ModelConfirmation(ref, model, provider, outcome.confirmMessage ?: "Switch to $model?")
                return
            }
            "deferred" -> appendNotice(session, "$model will be used from the next turn.")
            else -> {
                session.state.updateInfo { it.copy(model = model, provider = provider ?: it.provider) }
                session.publish()
            }
        }
        if (session.isNewChat) session.newChatOptions = session.newChatOptions.copy(model = model, provider = provider)
        _modelPicker.update { if (it?.ref == ref) null else it }
    } catch (e: Exception) {
        if (e is CancellationException) throw e
        // The failure shows on the picker; a confirmed switch, whose picker has closed, opens it again to say so.
        val shown = _modelPicker.value?.takeIf { it.ref == ref } ?: ModelPickerState(ref)
        _modelPicker.value = shown.copy(busy = false, error = e.chatMessage())
    }
}

/** Reasoning effort from the picker (`setReasoning`); `/reasoning` keeps its own answer in the chat. */
fun ChatController.chooseReasoning(session: ChatSession, effort: String): Job = onModel {
    if (session.isLocalDraft) {
        session.state.updateInfo { it.copy(reasoningEffort = effort) }
        session.newChatOptions = session.newChatOptions.copy(reasoning = effort)
        session.publish()
        saveDraftRecord(session)
        return@onModel
    }
    if (isOpen(session) && holdPick(session, HeldPick.Reasoning(effort))) return@onModel
    applyReasoning(session, effort)
}

private suspend fun ChatController.applyReasoning(session: ChatSession, effort: String) {
    changeFromPicker(session) {
        client.setReasoning(session.ref.gatewayId, session.ref.sessionId, session.state.profile, effort)
        session.state.updateInfo { it.copy(reasoningEffort = effort) }
        if (session.isNewChat) session.newChatOptions = session.newChatOptions.copy(reasoning = effort)
    }
}

/** Fast mode, the priority service tier where the provider offers one (`setFast`). */
fun ChatController.chooseFast(session: ChatSession, enabled: Boolean): Job = onModel {
    if (session.isLocalDraft) {
        session.state.updateInfo { it.copy(fast = enabled) }
        session.newChatOptions = session.newChatOptions.copy(fast = enabled)
        session.publish()
        saveDraftRecord(session)
        return@onModel
    }
    if (isOpen(session) && holdPick(session, HeldPick.Fast(enabled))) return@onModel
    applyFast(session, enabled)
}

private suspend fun ChatController.applyFast(session: ChatSession, enabled: Boolean) {
    changeFromPicker(session) {
        client.setFast(session.ref.gatewayId, session.ref.sessionId, session.state.profile, enabled)
        session.state.updateInfo { it.copy(fast = enabled) }
        if (session.isNewChat) session.newChatOptions = session.newChatOptions.copy(fast = enabled)
    }
}

private suspend fun ChatController.changeFromPicker(session: ChatSession, change: suspend () -> Unit) {
    val ref = session.ref
    if (sessions.value[ref] !== session) return
    _modelPicker.update { if (it?.ref == ref) it.copy(busy = true, error = null) else it }
    val error = try {
        change()
        session.publish()
        null
    } catch (e: Exception) {
        if (e is CancellationException) throw e
        e.chatMessage()
    }
    if (error != null && _modelPicker.value?.ref != ref) _lastError.value = error
    _modelPicker.update { if (it?.ref == ref) it.copy(busy = false, error = error) else it }
}

// MARK: - Approval mode (`ApprovalModePill`)

/** Set when Hermes asks before running commands. "off" (never ask) waits for a yes first. During a load it is held (§3o.C). */
fun ChatController.chooseApprovalMode(session: ChatSession, mode: String): Job = onModel {
    if (mode !in APPROVAL_MODES || !isOpen(session)) return@onModel
    if (mode == "off") {
        _approvalModeConfirmation.value = ApprovalModeChange(session.ref, mode)
    } else if (!holdPick(session, HeldPick.ApprovalMode(mode))) {
        setApprovalMode(session, mode)
    }
}

/** The dialog's yes; it passes [change] in as it closes. A "yes" given during a load is held (§3o.C). */
fun ChatController.confirmApprovalMode(change: ApprovalModeChange): Job = onModel {
    if (_approvalModeConfirmation.value == change) _approvalModeConfirmation.value = null
    val session = sessions.value[change.ref]
        ?: selected.value?.takeIf { it.isBotPlaceholder && it.ref == change.ref }
        ?: return@onModel
    if (!holdPick(session, HeldPick.ApprovalMode(change.mode))) setApprovalMode(session, change.mode)
}

// MARK: - Picks while the history loads (§3o.C, core `held_picks`)

/** An open chat, or a bot's placeholder (never in [ChatController.sessions]) while it is on screen. */
private fun ChatController.isOpen(session: ChatSession): Boolean =
    sessions.value[session.ref] === session || (session.isBotPlaceholder && selected.value === session)

/**
 * While [session]'s live history is not in, or earlier picks are still being applied, [pick] is
 * held on this device and shows at once; [applyHeldPicks] sends it once the history lands. Not a
 * single `config.set` goes before: the placeholder has no chat yet, and a chat not yet resumed
 * may refuse it. `false` when the pick goes now, as before.
 */
private fun ChatController.holdPick(session: ChatSession, pick: HeldPick): Boolean {
    if (!session.holdsPicks) return false
    session.heldPicks = heldPicksHold(session.heldPicks, pick)
    session.publish()
    return true
}

/**
 * [session]'s history is in: what was picked while it loaded goes now, one pick at a time in the
 * core's order (model, effort, fast, approvals), through the picker's own calls, and Send comes
 * back once nothing is held. A refusal says so as the picker does (a guarded model asks first),
 * and the pill shows the gateway's value again. A read that starts meanwhile keeps the rest for
 * when it lands; a closed chat takes its picks with it.
 */
internal suspend fun ChatController.applyHeldPicks(session: ChatSession) {
    if (session.applyingPicks) return
    session.applyingPicks = true
    try {
        while (sessions.value[session.ref] === session && session.historyIn) {
            val next = heldPicksNext(session.heldPicks) ?: break
            when (next) {
                is HeldPick.Model -> switchModel(session, next.model, next.provider, confirmed = false)
                is HeldPick.Reasoning -> applyReasoning(session, next.effort)
                is HeldPick.Fast -> applyFast(session, next.enabled)
                is HeldPick.ApprovalMode -> setApprovalMode(session, next.mode)
            }
            session.heldPicks = heldPicksSettle(session.heldPicks, next)
            session.publish()
        }
    } finally {
        session.applyingPicks = false
    }
}

fun ChatController.dismissApprovalModeConfirmation() {
    _approvalModeConfirmation.value = null
}

// MARK: - A new chat's profile (`profileMenu`, `setDraftProfile`)

/** The gateway's profiles a new chat can be created in, as its chat list names them. */
fun ChatController.newChatProfiles(gatewayId: String): List<ProfileSummary> =
    _recent.value[gatewayId]?.rawGroups?.map { it.profile }.orEmpty()

/**
 * Move a new chat to [profile] before its first message. Its session was created at New chat, so a
 * new one is created in [profile] with what was picked so far (macOS sends the draft's choices with
 * `session.create`), the draft moves over, and the empty session is closed. Staged attachments
 * belong to the old session's profile, so the menu waits until there are none.
 */
fun ChatController.chooseNewChatProfile(session: ChatSession, profile: String): Job = onModel {
    val old = session.ref
    if (session.isLocalDraft) {
        if (tech.route.angelos.android.core.draftIdentityLocked(session.draftPhase.value) ||
            profile == session.profile || sessions.value[old] !== session
        ) return@onModel
        session.state.profile = profile
        session.publish()
        saveDraftRecord(session)
        return@onModel
    }
    val outgoing = session.outgoing
    if (!session.isNewChat || session.changingProfile || profile == session.profile || sessions.value[old] !== session ||
        !isConnected(old.gatewayId) || outgoing.items.isNotEmpty() || outgoing.pick != null || outgoing.attempt != null
    ) return@onModel
    session.changingProfile = true
    session.publish()
    try {
        val picked = session.newChatOptions
        val snapshot = client.createSession(
            old.gatewayId, profile,
            CreateSessionOptions(
                model = picked.model, provider = picked.provider, reasoning = picked.reasoning, fast = picked.fast,
                cwd = session.createdCwd,
            ),
        )
        if (sessions.value[old] !== session || !isConnected(old.gatewayId)) return@onModel
        val moved = addNewChat(old.gatewayId, snapshot, session.createdCwd)
        moved.newChatOptions = picked
        moved.editDraft(session.draft.value)
        moved.publish()
        if (_selected.value === session) select(moved)
        closeSessionLocal(old)
        scheduleSidebarRefresh(old.gatewayId)
    } catch (e: Exception) {
        if (e is CancellationException) throw e
        _lastError.value = "Could not start the chat in “$profile”. ${e.chatMessage()}"
    } finally {
        session.changingProfile = false
        session.publish()
    }
}

// MARK: - Steer and the queue (`PromptInputBar.swift:144-153`, `QueuePanel`)

/**
 * Send the draft into the running turn instead of queueing it. The draft clears as it goes and
 * comes back when the turn does not take it.
 */
fun ChatController.steerDraft(session: ChatSession): Job = onModel {
    val draft = session.draft.value
    if (draft.isBlank() || !session.state.isRunning || session.steering || sessions.value[session.ref] !== session ||
        !isConnected(session.ref.gatewayId) || !hasCurrentHistory(session) || session.holdsPicks
    ) return@onModel
    session.steering = true
    session.editDraft("")
    session.publish()
    try {
        if (!steer(session, draft) && session.draft.value.isEmpty()) session.editDraft(draft)
    } finally {
        session.steering = false
        session.publish()
    }
}

/** Turn a queued prompt into a steer of the running turn (`prompt.steer_queued`). */
fun ChatController.steerQueued(session: ChatSession, admissionId: String): Job = onModel {
    val row = session.state.queued.firstOrNull { it.admissionId == admissionId } ?: return@onModel
    queueChange(session) {
        client.steerQueued(session.ref.gatewayId, session.ref.sessionId, session.state.profile, admissionId)
        session.state.forgetHeldMessage(admissionId)
        session.state.appendNotice("Steering: ${row.text}")
    }
}

/** Drop a queued prompt (`prompt.cancel`); it never runs. */
fun ChatController.removeQueued(session: ChatSession, admissionId: String): Job = onModel {
    queueChange(session) {
        client.cancelQueued(session.ref.gatewayId, session.ref.sessionId, session.state.profile, admissionId)
        session.state.removePending(admissionId)
    }
}

/** Edit a queued prompt's text (`prompt.replace_queued`). */
fun ChatController.editQueued(session: ChatSession, admissionId: String, text: String): Job = onModel {
    val trimmed = text.trim()
    if (trimmed.isEmpty()) return@onModel
    queueChange(session) {
        client.replaceQueued(session.ref.gatewayId, session.ref.sessionId, session.state.profile, admissionId, trimmed)
        session.state.replacePendingText(admissionId, trimmed)
    }
}

private suspend fun ChatController.queueChange(session: ChatSession, change: suspend () -> Unit) {
    if (sessions.value[session.ref] !== session) return
    try {
        change()
        session.publish()
    } catch (e: Exception) {
        if (e is CancellationException) throw e
        _lastError.value = e.chatMessage()
    }
}

// MARK: - Housekeeping

/** Leaving a chat closes its picker; a pending yes stays for its chat. */
internal fun ChatController.dismissComposerControls(except: SessionRef?) {
    _modelPicker.update { if (it != null && it.ref != except) null else it }
}

internal fun ChatController.forgetComposerControls(match: (SessionRef) -> Boolean) {
    _modelPicker.update { if (it != null && match(it.ref)) null else it }
    _modelConfirmation.update { if (it != null && match(it.ref)) null else it }
    _approvalModeConfirmation.update { if (it != null && match(it.ref)) null else it }
}
