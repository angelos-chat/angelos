package tech.route.angelos.android.model

import tech.route.angelos.android.core.RosterBot
import tech.route.angelos.android.core.SharePayload
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.Job

/**
 * Lands a shared payload (attachments and/or text/links) into [session]'s composer draft without
 * ever sending. Focuses the composer and shows the quiet "Added from Share · not sent" notice.
 */
fun ChatController.landShareInCurrentSession(
    session: ChatSession,
    payload: SharePayload,
    stagedFiles: Map<String, LocalChatAttachment>,
) {
    val draft = session.outgoing
    val acceptedIds = payload.attachments.mapTo(mutableSetOf()) { it.id }
    for (attachment in payload.attachments) {
        val local = stagedFiles[attachment.id] ?: continue
        val entry = AttachmentEntry().apply {
            this.local = local
            this.stage = ChatAttachmentChip.Stage.Ready
        }
        draft.items += entry
    }
    // Clean up any staged files that were not accepted (e.g. skipped or oversized).
    for ((id, local) in stagedFiles) {
        if (id !in acceptedIds) {
            runCatching { local.file.delete() }
        }
    }
    draft.error = null
    draft.publish()

    if (payload.composerText.isNotEmpty()) {
        val existing = session.draft.value
        val next = when {
            existing.isBlank() -> payload.composerText
            existing.endsWith("\n") -> existing + payload.composerText
            else -> "$existing\n${payload.composerText}"
        }
        session.editDraft(next)
    }
    session.setShareLandedNotice(true)
    if (selected.value === session) requestComposerFocus(session.ref)
}

/** Opens an existing session on [gatewayId] and lands [share] in its composer (never sends). */
fun ChatController.landShareInSession(
    gatewayId: String,
    sessionId: String,
    profile: String,
    title: String?,
    share: PendingShare,
    projectLabel: String? = null,
): Job = onModel {
    openSessionInternal(gatewayId, sessionId, profile, title, knownMode = null)
    val session = sessions.value[SessionRef(gatewayId, sessionId)]
    if (session != null) {
        if (!projectLabel.isNullOrBlank()) {
            session.draftProjectLabel = projectLabel
        }
        landShareInCurrentSession(session, share.payload, share.stagedFiles)
    } else {
        share.discardFiles()
    }
}

/** Opens a local draft chat on [gatewayId] (optionally inside a project) and lands [share] in its composer. */
fun ChatController.landShareInNewChat(
    gatewayId: String,
    profile: String?,
    share: PendingShare,
    projectId: String? = null,
    projectLabel: String? = null,
    cwd: String? = null,
): Job = onModel {
    val session = openDraftInternal(
        gatewayId = gatewayId,
        profile = profile,
        projectId = projectId,
        projectLabel = projectLabel,
        cwd = cwd,
        select = true,
    )
    landShareInCurrentSession(session, share.payload, share.stagedFiles)
    saveDraftRecord(session)
}

/** Opens (or creates) [bot]'s canonical Bot Chat and lands [share] in its composer (never sends). */
fun ChatController.landShareInBotChat(
    bot: RosterBot,
    share: PendingShare,
    inbox: ShareInbox,
): Job = onModel {
    if (!inbox.beginBotOpen(share.id)) return@onModel
    var sendInFlight = false
    try {
        val canonicalId = bot.profile.canonicalSession?.let { it.resolvedId?.ifBlank { null } ?: it.id }
            ?.takeIf { it.isNotBlank() }
        val session = if (canonicalId != null) {
            val ref = SessionRef(bot.gatewayId, canonicalId)
            val existing = sessions.value[ref]
            if (existing != null && existing.profile != bot.name) return@onModel
            if (gateways().none { it.id == bot.gatewayId }) return@onModel
            if (existing?.outgoing?.attempt != null) { sendInFlight = true; return@onModel }
            botTasks.openGeneration += 1
            openSessionInternal(bot.gatewayId, canonicalId, bot.name, BOT_CHAT_TITLE, backgroundResume = true)
            sessions.value[ref]
        } else {
            openBotChat(bot, forShare = true)
        } ?: return@onModel
        val ref = session.ref
        if (ref.gatewayId != bot.gatewayId || session.profile != bot.name ||
            sessions.value[ref] !== session || gateways().none { it.id == ref.gatewayId }
        ) return@onModel
        if (session.outgoing.attempt != null) { sendInFlight = true; return@onModel }
        val pending = inbox.consume(share.id) ?: return@onModel
        if (selected.value === session) selectBot(bot)
        if (canonicalId != null) {
            _bots.update { it.copy(chats = it.chats + (ref to bot.id)) }
        }
        landShareInCurrentSession(session, pending.payload, pending.stagedFiles)
        if (canonicalId != null && isConnected(bot.gatewayId)) scheduleBotRosterRefresh(bot.gatewayId)
    } finally {
        // Only a still-pending share needs retry. A newer share owns its own files.
        if (sendInFlight) inbox.retryBotOpen(share.id, "Wait for the current upload to finish. Your share is saved. Select the bot to retry.")
        else inbox.retryBotOpen(share.id)
    }
}

/** Clears the "Added from Share" notice on [session] (e.g. when the user removes the last attachment). */
fun ChatController.clearShareLandedNoticeIfEmpty(session: ChatSession) {
    if (session.draft.value.isEmpty() && session.outgoing.items.isEmpty()) {
        session.setShareLandedNotice(false)
    }
}
