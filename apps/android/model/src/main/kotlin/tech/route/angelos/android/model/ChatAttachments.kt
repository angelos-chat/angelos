package tech.route.angelos.android.model

import tech.route.angelos.android.core.AttachmentResult
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.PromptAttachment
import java.io.File
import java.util.UUID
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** A private local copy. A PDF bound for a messaging chat has [pdfPages], rendered one at a time when sending. */
class LocalChatAttachment(
    val name: String,
    val mime: String,
    val file: File,
    val pdfPages: Int = 0,
    /** Read once where the copy is made (on IO), so publishing a chip never touches the disk. */
    val bytes: Long = file.length(),
    /** Deferred error from inspecting a PDF with `PdfRenderer`; only blocks messaging chats that render pages. */
    val pdfError: String? = null,
    val renderPage: (index: Int, output: File) -> Unit = { _, _ -> error("Not a PDF") },
) {
    internal fun effectivePdfPages(asImages: Boolean): Int = if (asImages) pdfPages else 0
    internal fun effectiveUnits(asImages: Boolean): Int = effectivePdfPages(asImages).coerceAtLeast(1)
    internal fun effectiveImageUnits(asImages: Boolean): Int = if (mime.startsWith("image/")) 1 else effectivePdfPages(asImages)
}

class ChatAttachmentPick internal constructor(
    internal val session: ChatSession,
    internal val profile: String,
    internal val activeGateway: String?,
    internal val scopeEpoch: Long = session.outgoing.scopeEpoch,
) {
    val id: String = UUID.randomUUID().toString()
}

data class ChatAttachmentChip(
    val id: String,
    val name: String?,
    val stage: Stage,
    val uploaded: Int = 0,
    val total: Int = 0,
    val error: String? = null,
    val mime: String? = null,
    val bytes: Long = 0,
    val pages: Int = 0,
    /** The private local copy of an image, for its thumbnail; `null` for other files. */
    val preview: File? = null,
) {
    enum class Stage { Reading, Ready, Uploading, Uploaded, Failed, UploadUnconfirmed, Removing, RemovalFailed }
}

data class ChatAttachmentDraft(
    val items: List<ChatAttachmentChip> = emptyList(),
    val picking: Boolean = false,
    val preparingSend: Boolean = false,
    val cancelling: Boolean = false,
    val blocked: Boolean = false,
    val commandsAllowed: Boolean = true,
    val error: String? = null,
) {
    val canSend: Boolean get() = !blocked && !picking && !preparingSend && items.all {
        it.stage == ChatAttachmentChip.Stage.Ready || it.stage == ChatAttachmentChip.Stage.Uploaded ||
            (it.stage == ChatAttachmentChip.Stage.Failed && it.total > 0)
    }
}

internal enum class AttachmentModeUnknownReason {
    SidebarNotLoaded,
    SidebarFailed,
    MessagingListFailed,
    NotInLoadedSidebar,
}

internal sealed interface SessionAttachmentMode {
    data object Native : SessionAttachmentMode
    data class Messaging(val platform: String) : SessionAttachmentMode
    data class Unknown(val reason: AttachmentModeUnknownReason) : SessionAttachmentMode
}

internal class AttachmentEntry {
    val id = UUID.randomUUID().toString()
    var local: LocalChatAttachment? = null
    var read: Job? = null
    val staged = mutableListOf<AttachmentResult>()
    /** Whether [staged] rows were uploaded under messaging rules (`true`) or gateway-own rules (`false`). */
    var stagedAsMessaging: Boolean? = null
    var stage = ChatAttachmentChip.Stage.Reading
    var error: String? = null
}

internal class SessionAttachments(
    private val isMessaging: () -> Boolean = { false },
) {
    val items = mutableListOf<AttachmentEntry>()
    private val state = MutableStateFlow(ChatAttachmentDraft())
    val draft = state.asStateFlow()
    var scopeEpoch = 0L
    var pick: ChatAttachmentPick? = null
    var attempt: AttachmentAttempt? = null
    var blocked = false
    var error: String? = null

    /** Private copies of images already sent, kept for their bubbles until the chat closes. */
    val sentPreviews = mutableListOf<File>()

    private val hasQueuedImages get() = items.any { item -> item.staged.any { it.attachments.isNotEmpty() } }
    val promptBlocked get() = blocked || hasQueuedImages || attempt != null || items.any {
        it.stage == ChatAttachmentChip.Stage.Removing || it.stage == ChatAttachmentChip.Stage.RemovalFailed
    }

    fun publish() {
        val messaging = isMessaging()
        state.value = ChatAttachmentDraft(
            items.map {
                val local = it.local
                val uploadedCount = if (local?.mime == "application/pdf" && it.stagedAsMessaging != null && it.stagedAsMessaging != messaging) {
                    0
                } else {
                    it.staged.size
                }
                ChatAttachmentChip(
                    it.id, local?.name, it.stage, uploadedCount, local?.effectiveUnits(messaging) ?: 0, it.error,
                    mime = local?.mime, bytes = local?.bytes ?: 0, pages = local?.effectivePdfPages(messaging) ?: 0,
                    preview = local?.file?.takeIf { local.mime.startsWith("image/") },
                )
            },
            picking = pick != null,
            preparingSend = attempt?.isAdmitting == false,
            cancelling = attempt?.cancelled == true,
            blocked = blocked,
            commandsAllowed = !promptBlocked && pick == null,
            error = error,
        )
    }
}

internal class AttachmentAttempt(val owner: ChatAttachmentPick) {
    @Volatile var cancelled = false
    var isAdmitting = false
    var preparation: Job? = null
}

internal class PreparedChatAttachments(
    val attempt: AttachmentAttempt,
    val rows: List<PromptAttachment>,
    val sent: List<SentAttachment>,
    val draftRevision: Long,
) {
    val names: List<String> get() = sent.map { it.name }
}

private const val MAX_DRAFT_FILES = 20

/** Called on the model dispatcher (the app's main dispatcher), before launching the system UI. */
fun ChatController.beginAttachmentPick(session: ChatSession): ChatAttachmentPick? {
    val draft = session.outgoing
    if (selected.value !== session || (!session.isLocalDraft && !isConnected(session.ref.gatewayId)) || session.profile.isBlank() ||
        draft.pick != null || draft.attempt != null || draft.blocked || session.submitting ||
        draft.items.any { it.stage == ChatAttachmentChip.Stage.Removing }
    ) return null
    if (draft.items.size >= MAX_DRAFT_FILES) {
        draft.error = "A draft can hold up to $MAX_DRAFT_FILES attachments."
        draft.publish()
        return null
    }
    return ChatAttachmentPick(session, session.profile, activeGatewayId()).also {
        draft.pick = it
        draft.publish()
    }
}

/** Rebind a system result only to the original live pick after host recreation. */
fun ChatController.restoreAttachmentPick(session: ChatSession, id: String): ChatAttachmentPick? =
    session.outgoing.pick?.takeIf { it.id == id && isAttachmentOwnerCurrent(it) }

internal fun ChatController.isAttachmentOwnerCurrent(owner: ChatAttachmentPick): Boolean {
    val session = owner.session
    return selected.value === session && sessions.value[session.ref] === session &&
        session.profile == owner.profile && session.outgoing.scopeEpoch == owner.scopeEpoch && activeGatewayId() == owner.activeGateway &&
        (session.isLocalDraft || isConnected(session.ref.gatewayId))
}

fun ChatController.cancelAttachmentPick(pick: ChatAttachmentPick, unavailable: Boolean = false): Job = onModel {
    val draft = pick.session.outgoing
    if (draft.pick === pick) {
        draft.pick = null
        if (unavailable) draft.error = "No system picker is available."
        draft.publish()
    }
}

fun ChatController.stageAttachment(pick: ChatAttachmentPick, load: suspend () -> LocalChatAttachment): Job = onModel {
    val draft = pick.session.outgoing
    if (draft.pick !== pick) return@onModel
    draft.pick = null
    if (!isAttachmentOwnerCurrent(pick)) {
        draft.publish()
        return@onModel
    }

    val entry = AttachmentEntry()
    draft.items += entry
    draft.error = null
    entry.read = currentCoroutineContext()[Job]
    draft.publish()
    var local: LocalChatAttachment? = null
    try {
        // Assign inside IO so cancellation at the dispatcher boundary still leaves the file to clean up.
        withContext(ioDispatcher) { local = load() }
        val loaded = requireNotNull(local)
        if (entry !in draft.items || !isAttachmentOwnerCurrent(pick)) return@onModel
        // Keep PDF page metadata & renderer intact until send time so opening a messaging chat before
        // `_recent` loads still renders pages instead of calling `file.attach`.
        val isMessaging = messagingPlatform(pick.session.ref) != null
        if (isMessaging && loaded.pdfError != null) {
            throw ChatAttachmentInputException(loaded.pdfError)
        }
        val images = draft.items.sumOf { it.local?.effectiveImageUnits(isMessaging) ?: 0 } +
            loaded.effectiveImageUnits(isMessaging)
        if (images > CHAT_ATTACHMENT_MAX_PAGES) {
            throw ChatAttachmentInputException("A message can carry up to $CHAT_ATTACHMENT_MAX_PAGES pictures or PDF pages.")
        }
        entry.local = loaded
        entry.stage = ChatAttachmentChip.Stage.Ready
        local = null
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        entry.stage = ChatAttachmentChip.Stage.Failed
        entry.error = if (e is ChatAttachmentInputException) e.message else "Could not read the attachment. Choose it again."
    } finally {
        entry.read = null
        if (entry.stage == ChatAttachmentChip.Stage.Reading) draft.items.remove(entry)
        draft.publish()
        if (pick.session.isLocalDraft) saveDraftRecord(pick.session)
        local?.file?.let { withContext(NonCancellable + ioDispatcher) { it.delete() } }
    }
}

fun ChatController.cancelComposerWork(session: ChatSession): Job = onModel { pauseComposerWork(session) }

internal fun ChatController.pauseComposerWork(session: ChatSession) {
    val draft = session.outgoing
    draft.scopeEpoch++
    draft.pick = null
    draft.items.removeAll { entry ->
        entry.read?.cancel()
        entry.stage == ChatAttachmentChip.Stage.Reading
    }
    // Let a dispatched upload finish so a confirmed row can be reused or detached. It cannot
    // dispatch another upload or a prompt once cancelled.
    draft.attempt?.takeUnless { it.isAdmitting }?.let {
        it.cancelled = true
        it.preparation?.cancel()
    }
    draft.publish()
}

internal fun ChatController.discardComposerFiles(session: ChatSession) {
    pauseComposerWork(session)
    val draft = session.outgoing
    val files = draft.items.mapNotNull { it.local?.file } + draft.sentPreviews
    draft.items.clear()
    draft.sentPreviews.clear()
    draft.publish()
    deleteComposerFiles(files)
}

internal fun ChatController.deleteComposerFiles(files: List<File>) {
    if (files.isEmpty()) return
    scope.launch(start = CoroutineStart.UNDISPATCHED) {
        withContext(NonCancellable + ioDispatcher) { files.forEach { it.delete() } }
    }
}

fun ChatController.removeAttachment(session: ChatSession, id: String): Job = onModel {
    val draft = session.outgoing
    val entry = draft.items.firstOrNull { it.id == id } ?: return@onModel
    if (draft.attempt != null || draft.blocked || entry.stage == ChatAttachmentChip.Stage.Removing) return@onModel
    val owner = ChatAttachmentPick(session, session.profile, activeGatewayId())
    if (selected.value !== session || sessions.value[session.ref] !== session) return@onModel

    // Images are queued gateway-side. Clear confirmed paths before letting a different prompt go.
    val ref = session.ref
    if (entry.staged.any { it.attachments.isNotEmpty() }) {
        entry.stage = ChatAttachmentChip.Stage.Removing
        draft.publish()
        try {
            while (entry.staged.isNotEmpty()) {
                if (!isAttachmentOwnerCurrent(owner)) throw ChatAttachmentInputException("Return to this connected chat to finish removing the attachment.")
                val row = entry.staged.last()
                for (part in row.attachments) {
                    val args = SettingsJson.write(mapOf("session_id" to ref.sessionId, "profile" to owner.profile, "path" to part.path))
                    val result = SettingsJson.parseOrNull(client.callRaw(ref.gatewayId, "image.detach", args)) as? Map<*, *>
                    if (result?.get("detached") !is Boolean) throw ChatAttachmentInputException("The gateway did not confirm removal.")
                }
                entry.staged.removeAt(entry.staged.lastIndex)
            }
            if (entry.staged.isEmpty()) entry.stagedAsMessaging = null
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            entry.stage = ChatAttachmentChip.Stage.RemovalFailed
            entry.error = "Could not remove the gateway image. " + e.chatMessage()
            draft.publish()
            return@onModel
        }
    }

    entry.read?.cancel()
    draft.items.remove(entry)
    draft.error = null
    draft.publish()
    clearShareLandedNoticeIfEmpty(session)
    if (session.isLocalDraft) saveDraftRecord(session)
    entry.local?.file?.let { withContext(NonCancellable + ioDispatcher) { it.delete() } }
}

/**
 * A messaging platform's chats take only images and PDFs, because the gateway refuses `file.attach`
 * in messaging chats (staging non-image files only in its own chats' folders). The refusal for the
 * first other file in [items], or `null` when all of them can go.
 */
internal fun messagingAttachmentRefusal(platform: String, items: List<LocalChatAttachment>): String? {
    val file = items.firstOrNull { !it.mime.startsWith("image/") && it.mime != "application/pdf" } ?: return null
    return "$platform chats take only images and PDFs, so ${file.name} cannot be sent here."
}

internal suspend fun ChatController.sendWithAttachments(session: ChatSession, raw: String) {
    val draft = session.outgoing
    if (draft.attempt != null || !draft.draft.value.canSend || session.state.isRunning || session.submitting || session.awaitingTurn ||
        session.profile.isBlank()
    ) return
    val attempt = AttachmentAttempt(ChatAttachmentPick(session, session.profile, activeGatewayId()))
    draft.attempt = attempt
    draft.error = null
    draft.publish()
    val owner = attempt.owner
    val ref = session.ref
    val entries = draft.items.toList()
    val draftRevision = session.draftRevision
    fun current() = !attempt.cancelled && isAttachmentOwnerCurrent(owner) && hasCurrentHistory(session) &&
        !session.state.isRunning && !session.submitting && !session.awaitingTurn
    var isMessaging = false
    try {
        // Non-image files (including PDFs) depend on whether this chat belongs to a messaging
        // platform. Never guess native when sidebar classification is still pending or failed.
        val needsClassification = entries.any { entry ->
            val mime = entry.local?.mime ?: return@any true
            !mime.startsWith("image/")
        }
        var mode = attachmentMode(session)
        if (needsClassification && mode is SessionAttachmentMode.Unknown) {
            if (sidebarRefreshJob(ref.gatewayId)?.isActive != true) {
                refreshRecent(ref.gatewayId)
            }
            val pendingRefresh = sidebarRefreshJob(ref.gatewayId)
            if (pendingRefresh != null) {
                coroutineScope {
                    attempt.preparation = currentCoroutineContext()[Job]
                    try {
                        pendingRefresh.join()
                    } finally {
                        attempt.preparation = null
                    }
                }
            }
            if (!current()) return
            closedOn(ref)?.let { platform ->
                _lastError.value = "This chat is closed in $platform; it takes no more messages."
                return
            }
            mode = attachmentMode(session)
            if (mode is SessionAttachmentMode.Unknown) {
                _lastError.value = when (mode.reason) {
                    AttachmentModeUnknownReason.SidebarNotLoaded ->
                        "Could not confirm whether this chat accepts files because the session list has not loaded yet. Try again once chats finish loading."
                    AttachmentModeUnknownReason.SidebarFailed ->
                        "Could not confirm whether this chat accepts files because loading the chat list failed. Retry once the gateway is reachable or remove the file."
                    AttachmentModeUnknownReason.MessagingListFailed ->
                        "Could not confirm whether this chat is a messaging chat because loading messaging chats failed. Retry once the gateway is reachable or remove the file."
                    AttachmentModeUnknownReason.NotInLoadedSidebar ->
                        "Could not confirm whether this older chat is a messaging chat because it is outside the loaded chat list. Open it from the chat list or remove the file."
                }
                return
            }
        }

        val platform = (mode as? SessionAttachmentMode.Messaging)?.platform
        isMessaging = platform != null
        if (platform != null) {
            val locals = entries.mapNotNull { it.local }
            messagingAttachmentRefusal(platform, locals)?.let { refusal ->
                _lastError.value = refusal
                return
            }
            locals.firstNotNullOfOrNull { it.pdfError }?.let { err ->
                _lastError.value = err
                return
            }
            if (locals.any { it.mime == "application/pdf" && it.pdfPages <= 0 }) {
                _lastError.value = "The PDF has no readable pages."
                return
            }
            if (locals.sumOf { it.effectiveImageUnits(asImages = true) } > CHAT_ATTACHMENT_MAX_PAGES) {
                _lastError.value = "A message can carry up to $CHAT_ATTACHMENT_MAX_PAGES pictures or PDF pages."
                return
            }
        }

        val text = raw.trim().let { if (it.isEmpty()) it else applyBotMiddleware(it, session) ?: it }
        for (entry in entries) {
            if (!current()) return
            val file = requireNotNull(entry.local)
            val units = file.effectiveUnits(isMessaging)
            val pages = file.effectivePdfPages(isMessaging)
            val image = file.effectiveImageUnits(isMessaging) > 0
            entry.error = null
            // If a PDF was previously staged under the opposite mode (e.g. file upload before chat
            // classification flipped to messaging), discard or detach the stale staged rows first
            // so retries never mix a file reference with page images.
            if (file.mime == "application/pdf" && entry.staged.isNotEmpty() && entry.stagedAsMessaging != isMessaging) {
                if (entry.staged.any { it.attachments.isNotEmpty() }) {
                    try {
                        while (entry.staged.isNotEmpty()) {
                            if (!current()) return
                            val row = entry.staged.last()
                            for (part in row.attachments) {
                                val args = SettingsJson.write(mapOf("session_id" to ref.sessionId, "profile" to owner.profile, "path" to part.path))
                                val result = SettingsJson.parseOrNull(client.callRaw(ref.gatewayId, "image.detach", args)) as? Map<*, *>
                                if (result?.get("detached") !is Boolean) throw ChatAttachmentInputException("The gateway did not confirm removal.")
                            }
                            entry.staged.removeAt(entry.staged.lastIndex)
                        }
                    } catch (e: CancellationException) {
                        throw e
                    } catch (e: Exception) {
                        entry.stage = ChatAttachmentChip.Stage.Failed
                        entry.error = e.chatMessage()
                        return
                    }
                } else {
                    entry.staged.clear()
                }
                entry.stagedAsMessaging = null
                entry.stage = ChatAttachmentChip.Stage.Ready
                draft.publish()
            }
            while (entry.staged.size < units) {
                val index = entry.staged.size
                entry.stage = ChatAttachmentChip.Stage.Uploading
                draft.publish()
                var uploadLocked = false
                try {
                    val name = if (pages == 0) file.name else
                        file.name.substringBeforeLast('.') + "-page" + (index + 1) + ".png"
                    val data = coroutineScope {
                        attempt.preparation = currentCoroutineContext()[Job]
                        try {
                            // Hold this permit from encoding through the FFI reply. Cancellation can
                            // stop waiting or encoding without interrupting a dispatched RPC.
                            attachmentUploadLock.lock()
                            uploadLocked = true
                            if (!current()) return@coroutineScope null
                            withContext(ioDispatcher) { encodeAttachmentPart(file, index, image, renderPdf = pages > 0) }
                        } finally {
                            attempt.preparation = null
                        }
                    } ?: return
                    if (!current()) return
                    val result = try {
                        withContext(ioDispatcher) {
                            if (attempt.cancelled) return@withContext null
                            if (image) client.attachImage(ref.gatewayId, ref.sessionId, owner.profile, data, name)
                            else client.attachFile(ref.gatewayId, ref.sessionId, owner.profile, name, data)
                        } ?: return
                    } catch (e: Exception) {
                        if (e is CancellationException) throw e
                        if (!e.definiteAttachmentRefusal()) {
                            if (image) draft.blocked = true
                            entry.stage = ChatAttachmentChip.Stage.UploadUnconfirmed
                        }
                        throw e
                    }
                    if ((image && (result.attachments.size != 1 ||
                                result.attachments.any { it.path.isBlank() || !it.mime.startsWith("image/") })) ||
                        (!image && result.refText.isNullOrBlank())
                    ) {
                        if (image) draft.blocked = true
                        entry.stage = ChatAttachmentChip.Stage.UploadUnconfirmed
                        throw ChatAttachmentInputException("The gateway returned an incomplete attachment reference.")
                    }
                    entry.staged += result
                    entry.stagedAsMessaging = isMessaging
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    if (entry.stage == ChatAttachmentChip.Stage.UploadUnconfirmed) {
                        entry.error = if (draft.blocked) "The gateway may have queued this image."
                            else "The gateway may have received this file. Remove it to continue."
                    } else {
                        entry.stage = ChatAttachmentChip.Stage.Failed
                        entry.error = e.chatMessage()
                    }
                    if (draft.blocked) draft.error = "Sending is paused in this chat because the gateway may have queued an image."
                    return
                } finally {
                    if (uploadLocked) attachmentUploadLock.unlock()
                }
            }
            entry.stage = ChatAttachmentChip.Stage.Uploaded
            draft.publish()
        }
        if (!current()) return
        val all = entries.flatMap { it.staged }
        val prompt = (all.mapNotNull { it.refText } + text).filter(String::isNotEmpty).joinToString("\n\n")
        attempt.isAdmitting = true
        draft.publish()
        submitPrompt(
            session, prompt, display = text, clearDraft = raw,
            prepared = PreparedChatAttachments(
                attempt, all.flatMap { it.attachments },
                entries.map { entry ->
                    val local = requireNotNull(entry.local)
                    SentAttachment(
                        local.name, local.mime, local.bytes, local.effectivePdfPages(isMessaging),
                        preview = local.file.takeIf { local.mime.startsWith("image/") },
                    )
                },
                draftRevision,
            ),
        )
    } finally {
        draft.attempt = null
        entries.filter { it.stage == ChatAttachmentChip.Stage.Uploading }.forEach {
            it.stage = if (it.staged.size == it.local?.effectiveUnits(isMessaging)) {
                ChatAttachmentChip.Stage.Uploaded
            } else {
                ChatAttachmentChip.Stage.Ready
            }
        }
        draft.publish()
    }
}

internal suspend fun encodeAttachmentPart(
    file: LocalChatAttachment,
    index: Int,
    image: Boolean,
    renderPdf: Boolean,
): String {
    if (!renderPdf) return encodeChatAttachment(file.file, if (image) "" else "data:" + file.mime + ";base64,")
    val page = File.createTempFile("chat-page-", ".tmp", file.file.parentFile)
    try {
        file.renderPage(index, page)
        return encodeChatAttachment(page, "")
    } finally {
        page.delete()
    }
}

/** Transport or unexpected failures may have happened after the gateway made a change. */
internal fun Exception.definiteAttachmentRefusal(): Boolean =
    this is HermesException.Unavailable || this is HermesException.Refused || this is HermesException.NotConnected ||
        (this is HermesException.Rpc && (code == -32601L || code == -32602L))
